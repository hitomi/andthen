//! One popup owns the redacted observation, its secondary menu and its
//! source guard. Revoke the old token before notifying native readers.
use super::tr;
#[cfg(windows)]
use crate::platform::scan as menu;
#[cfg(target_os = "macos")]
use crate::quick::active as menu;
use crate::{
    overlay,
    platform::{self, pin_panel::Panel},
};
use andthen_application::{
    capture::recognition, capture::recognition::Delivery, content::ContentRef,
    delivery::Outcome as CopyOutcome, images::vision, workspace::tasks::Error,
};
use andthen_core::{
    Rect,
    input::placement::{Metrics, andthen_input_panel},
};
use gpui::{App, Window};
use std::{cell::RefCell, rc::Rc, sync::Arc};
mod live;
pub(crate) use live::Scanner;

impl Source {
    fn is_capture(&self) -> bool {
        match self {
            Self::Library(_) | Self::Still(_) => false,
            Self::Canvas(_, _) => true,
        }
    }
}
enum Source {
    Still(recognition::Still),
    Library(Rc<recognition::LibraryImage>),
    Canvas(
        Rc<live::Scanner>,
        andthen_application::capture::edit::ReadIntent,
    ),
}
use andthen_application::input::output::{CopyIntent, Write};
struct Session {
    automatic: Option<CopyIntent>,
    token: u64,
    anchor: Rect,
    source: Source,
    cancel: RefCell<Option<vision::Cancel>>,
    limit: f64,
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Source::Canvas(scanner, _) = &self.source {
            scanner.closed(self.token)
        }
        if let Some(cancel) = self.cancel.get_mut().take() {
            cancel()
        }
    }
}
thread_local! {
    static SESSION:RefCell<Option<Rc<Session>>>=const{RefCell::new(None)};
    static WINDOW:RefCell<Option<(u64,Panel)>>=const{RefCell::new(None)};
}
fn get(token: u64) -> Option<Rc<Session>> {
    SESSION.with_borrow(|s| s.as_ref().filter(|s| s.token == token).cloned())
}
pub(super) fn current(token: u64) -> bool {
    get(token).is_some_and(|s| s.valid())
}
fn current_target(token: u64, key: &str) -> bool {
    current(token)
        && recognition::frame(token).is_some_and(|frame| frame.selected_input(key).is_some())
}
pub(crate) fn owns(token: u64) -> bool {
    get(token).is_some()
}
#[cfg(target_os = "macos")]
pub(crate) fn anchor(token: u64) -> Option<[f64; 4]> {
    let r = get(token)?.anchor;
    Some([r.x, r.y, r.width, r.height])
}
impl Session {
    fn valid(&self) -> bool {
        match &self.source {
            Source::Still(image) => image.current(),
            Source::Library(target) => target.current(),
            Source::Canvas(_, origin) => origin.current(),
        }
    }
    fn copied(&self) {
        if let Source::Canvas(device, origin) = &self.source {
            origin.copied();
            device.copied();
        }
        self.refresh();
    }
    fn refresh(&self) {
        if owns(self.token) {
            overlay::update(
                self.token,
                overlay::Frame::Readout(super::Update::Show(self.limit as f32)),
            )
        }
    }
}
fn start(anchor: Rect, source: Source, qr: bool) -> Option<(u64, u64)> {
    let area = menu::area(anchor)?;
    let limit = (area.height - 12.).clamp(46., 480.);
    let token = overlay::reserve();
    let capture = source.is_capture();
    let still = match &source {
        Source::Still(image) => Some(image),
        _ => None,
    };
    let ticket = recognition::begin(token, qr, capture, still, close);
    if ticket == 0 {
        return None;
    }
    let current = Rc::new(Session {
        automatic: (capture && !qr).then(platform::copy_intent),
        token,
        anchor,
        source,
        cancel: RefCell::default(),
        limit,
    });
    let previous = SESSION.replace(Some(current.clone()));
    if let Some(previous) = previous {
        recognition::close(previous.token);
        menu::close_for(previous.token);
        overlay::close(previous.token);
        drop(previous);
    }
    if !owns(token) || !overlay::readout(token, current.limit as f32) {
        closed(token);
        return None;
    }
    Some((token, ticket))
}
pub(crate) fn closed(token: u64) {
    recognition::close(token);
    menu::close_for(token);
    WINDOW.with_borrow_mut(|s| s.take_if(|s| s.0 == token));
    let retired = SESSION.with_borrow_mut(|s| s.take_if(|s| s.token == token));
    drop(retired);
}
fn close(token: u64) {
    closed(token);
    overlay::close(token);
}
pub(crate) fn ready(token: u64, w: &Window) -> bool {
    if !owns(token) {
        return false;
    }
    let Some(panel) = Panel::attach(w, 98) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    panel.input_panel(false);
    WINDOW.set(Some((token, panel)));
    #[cfg(target_os = "macos")]
    platform::watch_outside(token, w);
    overlay::defer_readout(Action::Show(token));
    true
}

pub(crate) enum Action {
    Show(u64),
    Probe(std::rc::Weak<live::Scanner>, u64, u32),
    ClipboardFailure,
    ClipboardUnknown,
    Command(u64, String, String, String, Option<CopyIntent>),
}
pub(crate) fn command(token: u64, op: &str, id: &str, value: &str) {
    overlay::defer_readout(Action::Command(
        token,
        op.into(),
        id.into(),
        value.into(),
        (op == "copy").then(platform::copy_intent),
    ))
}
impl Action {
    pub(crate) fn apply(self, cx: &mut App) {
        match self {
            Self::Show(token) => place(token, None),
            Self::Probe(owner, ticket, delay) => live::probe(owner, ticket, delay, cx),
            Self::ClipboardUnknown => crate::feedback::show(
                tr(
                    "复制结果未知，请先检查剪贴板。",
                    "Copy outcome unknown. Check the clipboard.",
                )
                .into(),
                cx,
            ),
            Self::ClipboardFailure => crate::feedback::show(
                tr("无法写入剪贴板。", "Could not write to the clipboard.").into(),
                cx,
            ),
            Self::Command(token, op, id, value, copy) => execute(token, &op, &id, &value, copy, cx),
        }
    }
}
fn place(token: u64, height: Option<usize>) {
    let Some(source) = get(token) else {
        return;
    };
    let Some(panel) =
        WINDOW.with_borrow(|w| w.as_ref().filter(|w| w.0 == token).map(|w| w.1.clone()))
    else {
        return;
    };
    let Some(area) = menu::area(source.anchor) else {
        return close(token);
    };
    let height = height.map_or_else(|| panel.frame().height, |h| h as f64);
    let rect = andthen_input_panel(
        350.,
        height,
        source.anchor,
        area,
        Metrics {
            chrome: 60.,
            row_height: 34.,
        },
        true,
        true,
    );
    panel.place(rect);
    panel.show(true, 1., false, cfg!(windows));
}
fn save_receipt(token: u64, key: &str, result: Result<ContentRef, Error>, cx: &mut App) {
    if !current_target(token, key) {
        return;
    }
    if let Err(error) = result {
        crate::feedback::show(error.message(crate::english()), cx);
    } else {
        close(token);
        crate::feedback::show(tr("已存入笔记", "Saved to Notes").into(), cx)
    }
}

fn execute(token: u64, op: &str, id: &str, value: &str, copy: Option<CopyIntent>, cx: &mut App) {
    let Some(active) = get(token) else {
        return;
    };
    if op == "close" {
        if !menu::close_for(token) {
            close(token);
        }
        return;
    }
    if op != "height" && !active.valid() {
        return close(token);
    }
    if op == "menu" {
        return menu::open_menu(token, id, value);
    }
    #[cfg(windows)]
    if op != "height" {
        menu::close_for(token);
    }
    let action = recognition::perform(
        token,
        op,
        id,
        value,
        active.anchor,
        crate::english(),
        |text| {
            copy.map_or(Write::Failed, |ticket| {
                platform::publish_readout(text, ticket)
            })
        },
    );
    let key = id.to_owned();
    let toast = |zh, en, cx: &mut App| crate::feedback::show(tr(zh, en).into(), cx);
    match action {
        Delivery::Ignore => (),
        // AppKit resizes synchronously. Inside App::update GPUI's resize
        // callback cannot borrow the app to update the 46-point viewport.
        // Place on the foreground executor after the borrow is released.
        Delivery::Height(height) => cx.spawn(async move |_| place(token, Some(height))).detach(),
        Delivery::CopyStored(input) => {
            let Some(app) = andthen_application::workspace::DesktopWorkspace::application() else {
                return;
            };
            cx.spawn(async move |cx| {
                let result = app
                    .copy_selected_text(&input, |text| {
                        copy.filter(|_| current(token))
                            .map_or(Write::Failed, |ticket| {
                                platform::publish_readout(text, ticket)
                            })
                    })
                    .await;
                cx.update(|cx| match result.outcome() {
                    CopyOutcome::Confirmed => {
                        if let Some(frame) = recognition::frame(token) {
                            frame.copied.set(true);
                        }
                        active.refresh();
                        toast("已复制", "Copied", cx)
                    }
                    CopyOutcome::Unknown => Action::ClipboardUnknown.apply(cx),
                    _ => Action::ClipboardFailure.apply(cx),
                });
            })
            .detach();
        }
        Delivery::Copy(CopyOutcome::Confirmed) => {
            active.copied();
            if active.source.is_capture() {
                toast(
                    "已复制原文，点 ✓ 仅保存截图。",
                    "Copied. ✓ will only save the screenshot.",
                    cx,
                )
            } else {
                toast("已复制", "Copied", cx)
            }
        }
        Delivery::Copy(CopyOutcome::Unknown) => Action::ClipboardUnknown.apply(cx),
        Delivery::Copy(_) => toast("无法写入剪贴板。", "Could not write to the clipboard.", cx),
        Delivery::Select => {
            if let Ok(index) = value.parse() {
                overlay::update(
                    token,
                    overlay::Frame::Readout(super::Update::Select {
                        id: id.into(),
                        index,
                    }),
                );
            }
        }
        Delivery::Process(input) => {
            let target_is_current = move || current_target(token, &key);
            let accepted = target_is_current.clone();
            crate::operations::open_selection(
                input,
                target_is_current,
                move || {
                    if accepted() {
                        close(token);
                    }
                },
                cx,
            );
        }
        Delivery::Pinning(receipt) => {
            cx.spawn(async move |cx| {
                let mounted = receipt.recv().await == Ok(true);
                cx.update(|cx| {
                    if !current_target(token, &key) {
                        return;
                    }
                    if mounted {
                        close(token);
                    } else {
                        toast(
                            "未能贴出文字，请重试。",
                            "Couldn’t pin the text. Try again.",
                            cx,
                        )
                    }
                });
            })
            .detach();
        }
        Delivery::Saving(save) => {
            cx.spawn(async move |cx| {
                let saved = save.receipt().await;
                cx.update(|cx| save_receipt(token, &key, saved, cx));
            })
            .detach();
        }
        Delivery::Open(url) => cx.open_url(&url),
        Delivery::Opening(receipt) => {
            cx.spawn(async move |cx| {
                let opened = receipt.recv().await.is_ok();
                cx.update(|cx| {
                    if current_target(token, &key) {
                        if opened {
                            close(token)
                        } else {
                            toast(
                                "无法打开操作窗口，请重试。",
                                "Could not open the action. Try again.",
                                cx,
                            )
                        }
                    }
                });
            })
            .detach();
        }
        Delivery::Manage => {
            close(token);
            platform::manage_follow_ups();
        }
        Delivery::Failed(issue) => {
            if let Some(message) = crate::feedback::failure(issue) {
                crate::feedback::show(message, cx)
            }
        }
        Delivery::Retry(ticket, n) => {
            active.refresh();
            match &active.source {
                Source::Still(_) => read_still(token, ticket, true, n),
                Source::Canvas(device, _) => device.read(token, ticket, true, n),
                Source::Library(_) => (),
            }
        }
    }
}

pub(crate) fn pin(
    owner: &str,
    image: andthen_application::pins::registry::managed::ImageSource,
    qr: bool,
) -> bool {
    launch(recognition::Still::pin(owner, image), qr)
}
pub(crate) fn pin_changed(owner: &str) {
    let token = SESSION.with_borrow(|slot| {
        slot.as_ref()
            .filter(|s| matches!(&s.source,Source::Still(image) if image.pinned_to(owner)))
            .map(|s| s.token)
    });
    if let Some(token) = token {
        close(token)
    }
}
pub(crate) fn clipboard(image: recognition::Still, qr: bool) -> bool {
    launch(image, qr)
}
pub(crate) fn library_codes(output: andthen_application::pages::delivery::media::Output) -> bool {
    recognition::Still::library(output).is_some_and(|image| launch(image, true))
}
fn launch(image: recognition::Still, qr: bool) -> bool {
    if !image.current() {
        return false;
    }
    let p = platform::pin_panel::mouse();
    let anchor = Rect::new(p.x - 6., p.y - 15., 12., 30.);
    let Some((token, ticket)) = start(anchor, Source::Still(image), qr) else {
        return false;
    };
    read_still(token, ticket, qr, 0);
    true
}
pub(crate) struct Codes {
    pub codes: Vec<(String, Rect)>,
    pub image: Option<image::RgbaImage>,
    pub warning: String,
}
pub(crate) type Detection = Box<dyn FnOnce(Result<Codes, vision::Failure>)>;
fn read_still(token: u64, ticket: u64, qr: bool, n: u32) {
    let Some(active) = get(token) else { return };
    let Source::Still(image) = &active.source else {
        return;
    };
    let Some(cancel) = image.recognize(|pixels, markup| {
        if qr {
            platform::read_codes(
                pixels,
                markup,
                n,
                Box::new(move |answer| scanned(token, ticket, answer)),
            )
        } else {
            platform::read_image(
                pixels.to_vec(),
                markup,
                Box::new(move |answer| text_complete(token, ticket, answer)),
            )
        }
    }) else {
        return close(token);
    };
    if let Some(previous) = active.cancel.replace(Some(cancel)) {
        previous()
    }
}
pub(crate) fn library(id: uuid::Uuid, retry: bool, read: vision::Reader) {
    let Some(subject) = recognition::LibraryImage::selected(id).map(Rc::new) else {
        return;
    };
    let p = platform::pin_panel::mouse();
    let anchor = Rect::new(p.x - 6., p.y - 15., 12., 30.);
    let Some((token, ticket)) = start(anchor, Source::Library(subject.clone()), false) else {
        return;
    };
    subject.recognize(retry, read, crate::english(), move |answer| match answer {
        Ok(Some(input)) => {
            let Some(active) = get(token) else { return };
            if active.valid() && recognition::finish_library(token, ticket, input) {
                active.refresh();
            } else {
                close(token);
            }
        }
        Ok(None) => text_complete(token, ticket, Ok("".into())),
        Err(error) => text_complete(token, ticket, Err(error)),
    });
}
fn text_complete(token: u64, ticket: u64, answer: vision::Outcome) {
    let Some(active) = get(token) else {
        return;
    };
    if !active.valid() {
        return close(token);
    }
    let accepted = match answer {
        Ok(text) => recognition::finish_ocr(
            token,
            ticket,
            &text,
            if text.is_empty() {
                tr("没有识别到文字", "No text recognized")
            } else {
                ""
            },
        ),
        Err(vision::Failure::Cancelled | vision::Failure::Changed) => return close(token),
        Err(issue) => recognition::finish_ocr(token, ticket, "", &issue.message(crate::english())),
    };
    if accepted {
        active.refresh();
    }
}

fn capture_complete(active: &Session, token: u64, ticket: u64) {
    // The native completion arrives on the foreground queue. Mark the
    // delivery intent before a following Return key can submit the edit.
    if active.source.is_capture() {
        match recognition::perform(
            token,
            "capture",
            &ticket.to_string(),
            "",
            active.anchor,
            crate::english(),
            |text| {
                active.automatic.map_or(Write::Failed, |ticket| {
                    platform::publish_readout(text, ticket)
                })
            },
        ) {
            Delivery::Copy(CopyOutcome::Confirmed) => return active.copied(),
            Delivery::Copy(CopyOutcome::Unknown) => {
                overlay::defer_readout(Action::ClipboardUnknown)
            }
            Delivery::Copy(_) => overlay::defer_readout(Action::ClipboardFailure),
            _ => (),
        }
    }
    active.refresh();
}

fn scanned(token: u64, ticket: u64, result: Result<Codes, vision::Failure>) {
    let Some(active) = get(token) else { return };
    if !active.valid() {
        return close(token);
    }
    let en = crate::english();
    let accepted = match result {
        Ok(result) => {
            for (text, bounds) in result.codes {
                let link = andthen_application::pins::registry::managed::web_link(&text);
                recognition::add(token, ticket, &text, bounds, link);
            }
            let (width, height) = result
                .image
                .as_ref()
                .map_or((0, 0), image::RgbaImage::dimensions);
            if !recognition::finish_native(token, ticket, width, height, &result.warning, en) {
                return;
            }
            if let Some(image) = result.image {
                crate::raster::put(
                    token,
                    0,
                    Arc::new(gpui::RenderImage::new([image::Frame::new(image)])),
                );
            }
            true
        }
        Err(vision::Failure::Changed | vision::Failure::Cancelled) => return close(token),
        Err(vision::Failure::Unavailable) => recognition::finish_native(
            token,
            ticket,
            0,
            0,
            tr("二维码识别不可用。", "QR scanning is unavailable."),
            en,
        ),
        Err(issue) => recognition::finish_native(token, ticket, 0, 0, &issue.message(en), en),
    };
    if accepted {
        if active.source.is_capture() {
            return capture_complete(&active, token, ticket);
        }
        active.refresh()
    }
}

#[cfg(feature = "editor-probe")]
pub(crate) async fn exercise_readout(cx: &gpui::AsyncApp, image: Arc<[u8]>) {
    use crate::capture::host::interaction::until;
    // Exercise both completion orders without reading or writing the clipboard.
    for (delayed, text) in [(true, "文字 OCR"), (false, "输入文字\n第二行\n第三行")] {
        let input = andthen_application::workspace::DesktopWorkspace::application()
            .unwrap()
            .tasks
            .reader()
            .unwrap()
            .temporary_image(
                image.clone(),
                None,
                andthen_application::content::Origin::Clipboard,
            )
            .unwrap();
        let grant = input.single().unwrap().use_grant().unwrap().clone();
        let source = Source::Still(recognition::Still::clipboard(
            image.clone(),
            None,
            None,
            grant,
        ));
        let (token, ticket) = start(Rect::new(120., 200., 20., 20.), source, false).unwrap();
        if delayed {
            until(cx, "recognition spinner", || {
                cx.update(|cx| {
                    overlay::probe_viewport(token, cx).is_some_and(|v| v.height == gpui::px(46.))
                })
            })
            .await;
        }
        scanned(
            token,
            ticket,
            Ok(Codes {
                codes: vec![(text.into(), Rect::default())],
                image: None,
                warning: String::new(),
            }),
        );
        until(cx, "visible recognition text and actions", || {
            cx.update(|cx| {
                let Some(viewport) = overlay::probe_viewport(token, cx) else {
                    return false;
                };
                let Some(view) = overlay::probe_view::<super::Recognition>(token, cx) else {
                    return false;
                };
                let popup = view.read(cx);
                let field = popup.reading.read(cx);
                viewport.height == gpui::px(popup.height as f32)
                    && field.value().as_str() == text
                    && field.visible_row_range() == Some(0..text.lines().count())
                    && field.input_bounds().top()
                        + gpui::px(20. * text.lines().count() as f32 + 43.)
                        <= viewport.height
            })
        })
        .await;
        if delayed {
            // The old action must stop owning this popup immediately, even
            // if its receipt arrives before the new range is painted.
            let popup =
                cx.update(|cx| overlay::probe_view::<super::Recognition>(token, cx).unwrap());
            let field = cx.update(|cx| popup.read(cx).reading.clone());
            let select = |range| {
                cx.update(|cx| {
                    field.update(cx, |state, cx| {
                        state.set_selections(vec![(range, false)], cx)
                    });
                })
            };
            select(0..3);
            let key = cx.update(|cx| popup.read(cx).target(cx).unwrap());
            assert!(current_target(token, &key));
            let Delivery::Saving(save) = recognition::perform(
                token,
                "note",
                &key,
                "",
                Rect::default(),
                true,
                |_| unreachable!(),
            ) else {
                panic!("OCR note was not accepted")
            };
            select(3..6);
            assert!(!current_target(token, &key));
            let saved = save.receipt().await.unwrap();
            cx.update(|cx| save_receipt(token, &key, Ok(saved), cx));
            assert!(owns(token));
            let key = cx.update(|cx| popup.read(cx).target(cx).unwrap());
            assert!(current_target(token, &key));
        }
        close(token);
    }
}
