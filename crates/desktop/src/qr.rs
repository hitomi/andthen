//! Standalone QR composer. Only Save As needs the native PNG picker.

use crate::platform;
use andthen_application::{
    content::Selection,
    delivery::{Outcome, Receipt},
    operations::Delivery,
    qr::{BYTE_LIMIT, Generated, Generation, SIZES},
    workspace::DesktopWorkspace,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Root, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    input::{self, Textarea, TextareaState},
    notification::Notification,
    spinner::Spinner,
};
use gpui_kit_assets::IconName;
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

gpui::actions!(andthen, [PastePlainText]);

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

fn token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // The C ABI reserves zero for a closed composer or an unavailable field.
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

// Opening a platform window is asynchronous. Retain only the newest request
// while it is being built, and never let this registry keep the window alive.
struct Input {
    mount: Option<andthen_application::qr::Mount>,
    text: String,
    source: Option<Selection>,
}
enum Composer {
    Opening(Option<Input>),
    Live(AnyWindowHandle, WeakEntity<Generator>),
}
impl Global for Composer {}

/// A draft and its paste target belong to the library that opened them.
pub(crate) fn retire(cx: &mut App) {
    match cx.try_global::<Composer>() {
        Some(Composer::Opening(_)) => cx.set_global(Composer::Opening(None)),
        Some(Composer::Live(handle, _)) => {
            let handle = *handle;
            cx.remove_global::<Composer>();
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        None => return,
    }
    platform::qr_state(None, 0);
}

fn with_composer<T>(
    cx: &mut App,
    f: impl FnOnce(&mut Generator, &mut Window, &mut Context<Generator>) -> T,
) -> Option<T> {
    let Composer::Live(handle, state) = cx.try_global::<Composer>()? else {
        return None;
    };
    let state = state.upgrade()?;
    handle
        .update(cx, |_, w, cx| state.update(cx, |view, cx| f(view, w, cx)))
        .ok()
}

pub fn open(cx: &mut App) {
    open_input(
        Input {
            text: String::new(),
            source: None,
            mount: None,
        },
        cx,
    );
}

pub fn open_selection(input: Selection, cx: &mut App) -> bool {
    present(input, None, cx)
}

pub fn receive(input: Selection, cx: &mut App) -> Option<andthen_application::qr::Opening> {
    let (mount, opening) = DesktopWorkspace::application()?.qr_target.reserve();
    present(input, Some(mount), cx).then_some(opening)
}

fn present(input: Selection, mount: Option<andthen_application::qr::Mount>, cx: &mut App) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    if !app.tasks.owns(&input) {
        return false;
    }
    let Some(text) = input.single().and_then(|item| item.text()) else {
        return false;
    };
    open_input(
        Input {
            text: text.to_owned(),
            source: Some(input),
            mount,
        },
        cx,
    );
    true
}

fn open_input(text: Input, cx: &mut App) {
    if text.mount.is_none()
        && let Some(app) = DesktopWorkspace::application()
    {
        app.qr_target.replace();
    }
    if let Some(Composer::Opening(_)) = cx.try_global::<Composer>() {
        cx.set_global(Composer::Opening(Some(text)));
        return;
    }
    let mut request = Some(text);
    if with_composer(cx, |view, w, cx| {
        view.reset(request.take().unwrap(), w, cx);
        w.activate_window();
    })
    .is_some()
    {
        return;
    }
    cx.set_global(Composer::Opening(request));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(430.), px(624.)),
            cx,
        ))),
        window_min_size: Some(size(px(378.), px(584.))),
        ..crate::chrome::options(label("生成二维码", "Generate QR Code"))
    };
    let opening = cx.open_window(options, |w, cx| {
        crate::chrome::install(w, cx);
        let Composer::Opening(Some(text)) = cx.remove_global::<Composer>() else {
            w.remove_window();
            let empty = cx.new(|_| Empty);
            return cx.new(|cx| Root::new(empty, w, cx));
        };
        platform::qr_window(w);
        let state = cx.new(|cx| Generator::new(text, w, cx));
        cx.set_global(Composer::Live(w.window_handle(), state.downgrade()));
        cx.new(|cx| Root::new(state, w, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            cx.update(|cx| {
                if matches!(cx.try_global::<Composer>(), Some(Composer::Opening(_))) {
                    cx.remove_global::<Composer>();
                    platform::qr_state(None, 0);
                }
            });
            eprintln!("AndThen: QR window could not open ({error})");
        }
    })
    .detach();
}

pub fn paste_token(cx: &mut App) -> Option<u64> {
    with_composer(cx, |view, w, cx| {
        view.sync_input(w, cx);
        view.paste_id
    })
    .flatten()
}

#[cfg(target_os = "macos")]
pub fn complete_paste(
    expected: u64,
    result: Result<Selection, platform::input::ReadError>,
    cx: &mut App,
) {
    use platform::input::ReadError;
    if paste_token(cx) != Some(expected) {
        return;
    }
    let msg = match result {
        Ok(input) => {
            paste_selection(expected, &input, cx);
            return;
        }
        Err(ReadError::Unavailable) => return, // The host owns permission guidance.
        Err(ReadError::Sensitive) => {
            label("已跳过受保护的内容。", "Skipped private clipboard content.")
        }
        Err(ReadError::TooLarge) => label("剪贴板文字过长。", "Clipboard text is too long."),
        Err(ReadError::Unsupported) => {
            label("剪贴板中没有可用的文字。", "No text on the clipboard.")
        }
        Err(ReadError::Changed) => label("剪贴板内容已变更。", "Clipboard content changed."),
    };
    with_composer(cx, |_, w, cx| {
        w.push_notification(Notification::warning(msg), cx)
    });
}

pub fn paste_selection(expected: u64, input: &Selection, cx: &mut App) -> bool {
    with_composer(cx, |view, w, cx| {
        view.sync_input(w, cx);
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        if view.paste_id != Some(expected) || !app.tasks.owns(input) {
            return false;
        }
        let Some(text) = input
            .single()
            .and_then(|s| s.text())
            .filter(|text| !text.is_empty())
        else {
            return false;
        };
        // A paste edits the draft, including a full replacement by identical text.
        view.source = None;
        view.editor
            .update(cx, |edit, cx| edit.replace(text.to_owned(), w, cx));
        view.input = InputSnapshot::read(&view.editor, w, cx);
        view.refresh(w, cx);
        true
    })
    .unwrap_or(false)
}

#[derive(PartialEq)]
struct InputSnapshot {
    text: SharedString,
    selections: Vec<(Range<usize>, bool)>,
    composing: bool,
    focused: bool,
}

impl InputSnapshot {
    fn can_paste(&self) -> bool {
        self.focused
            && !self.composing
            && matches!(self.selections.as_slice(), [(range, _)] if self.text.get(range.clone()).is_some())
    }

    fn read(editor: &Entity<TextareaState>, w: &Window, cx: &App) -> Self {
        let state = editor.read(cx);
        Self {
            text: state.value(),
            selections: state.selections(),
            composing: state.is_composing(),
            focused: editor.focus_handle(cx).is_focused(w),
        }
    }
}

struct Generator {
    mount: Option<andthen_application::qr::Mount>,
    editor: Entity<TextareaState>,
    input: InputSnapshot,
    source: Option<Selection>,
    edit: std::rc::Rc<()>,
    paste_id: Option<u64>,
    revision: u64,
    side: usize,
    render_job: Option<Task<()>>,
    artwork: Option<Generated>,
    pinning: bool,
    copying: bool,
    failed: bool,
    preview: Option<(usize, Arc<RenderImage>)>,
}

impl Generator {
    fn new(text: Input, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(3)
                .soft_wrap(true)
                .placeholder(label("输入文字或网址", "Enter text or a URL"))
                .default_value(text.text)
        });
        // Even an edit that restores the same bytes ends the direct selection.
        // Resetting the editor for a new opening does not emit Change.
        cx.subscribe_in(&editor, w, |view, _, event: &input::InputEvent, w, cx| {
            if matches!(event, input::InputEvent::Change) && view.source.take().is_some() {
                view.input = InputSnapshot::read(&view.editor, w, cx);
                view.refresh(w, cx);
            }
        })
        .detach();
        // Marked text changes during Chinese input don't emit an edit event.
        cx.observe_in(&editor, w, |view, _, w, cx| view.sync_input(w, cx))
            .detach();
        let focus = editor.focus_handle(cx);
        cx.on_focus(&focus, w, Self::sync_input).detach();
        cx.on_blur(&focus, w, Self::sync_input).detach();
        let id = w.window_handle().window_id();
        cx.on_release(move |view, cx| {
            if let Some((_, image)) = view.preview.take() {
                cx.drop_image(image, None);
            }
            if matches!(cx.try_global::<Composer>(), Some(Composer::Live(handle, _)) if handle.window_id() == id) {
                cx.remove_global::<Composer>();
                platform::qr_state(None, 0);
            }
        })
        .detach();
        w.focus(&focus, cx);
        let input = InputSnapshot::read(&editor, w, cx);
        let mut view = Self {
            editor,
            source: text.source,
            mount: text.mount,
            input,
            edit: std::rc::Rc::default(),
            paste_id: None,
            revision: 0,
            side: 512,
            render_job: None,
            artwork: None,
            pinning: false,
            copying: false,
            failed: false,
            preview: None,
        };
        view.refresh(w, cx);
        view
    }

    fn reset(&mut self, text: Input, w: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |edit, cx| {
            edit.set_value(text.text, w, cx);
            edit.focus(w, cx);
        });
        self.input = InputSnapshot::read(&self.editor, w, cx);
        self.source = text.source;
        self.mount = text.mount;
        self.side = 512;
        self.refresh(w, cx);
    }

    fn sync_input(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let next = InputSnapshot::read(&self.editor, w, cx);
        if next == self.input {
            return;
        }
        let changed = next.text != self.input.text;
        let redraw = changed || next.composing != self.input.composing;
        // A cancelled IME preedit is not a committed edit. Silent replacements
        // outside composition (for example a cut) still detach the source.
        if changed && !next.composing && !self.input.composing {
            self.source = None;
        }
        self.input = next;
        if redraw {
            self.refresh(w, cx);
        } else {
            self.publish_paste();
            cx.notify();
        }
    }

    fn material(&self, tasks: &andthen_application::workspace::tasks::Tasks) -> Selection {
        self.source.clone().unwrap_or_else(|| {
            tasks.temporary(
                self.input.text.as_ref(),
                andthen_application::content::Origin::Authored,
            )
        })
    }

    fn copy_input(&mut self, cut: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.editor.focus_handle(cx).is_focused(w) {
            return;
        }
        cx.stop_propagation();
        self.sync_input(w, cx);
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        let input = self.material(&app.tasks);
        let edit = std::rc::Rc::downgrade(&self.edit);
        platform::copy_field_fragment(&self.editor, cut, w, cx, move |text, range| {
            edit.upgrade()?;
            let item = input.single()?;
            if !input.valid() || item.text()? != text {
                return None;
            }
            Some(item.clone().fragment(range).ok()?.into())
        });
    }

    fn publish_paste(&mut self) {
        // Textarea.replace duplicates a string at every active caret. History
        // is a single-target operation, even in a multi-line editor.
        self.paste_id = self.input.can_paste().then(token);
        // Cursor changes invalidate a paste but not an open PNG save dialog.
        platform::qr_state(self.paste_id, self.revision);
    }

    fn refresh(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.edit = std::rc::Rc::default();
        self.revision = token();
        self.publish_paste();
        self.render_job = None;
        self.artwork = None;
        self.pinning = false;
        self.copying = false;
        self.failed = false;
        if let Some((_, image)) = self.preview.take() {
            cx.drop_image(image, Some(w));
        }
        cx.notify();
        if self.input.composing
            || self.input.text.len() > BYTE_LIMIT
            || self.input.text.trim().is_empty()
        {
            return;
        }
        let Some(app) = DesktopWorkspace::application() else {
            self.failed = true;
            return;
        };
        let input = self.material(&app.tasks);
        let tasks = app.tasks.clone();
        let side = self.side;
        let revision = self.revision;
        self.render_job = Some(cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            let result = match Generation::start(tasks, input, side) {
                Ok(job) => job.render().await,
                Err(_) => None,
            };
            let _ = cx.update(|w, cx| {
                this.update(cx, |view, cx| {
                    if view.revision != revision {
                        return;
                    }
                    view.sync_input(w, cx);
                    if view.revision == revision {
                        view.failed = result.is_none();
                        view.artwork = result;
                        cx.notify();
                    }
                })
            });
        }));
    }

    fn continue_with(&mut self, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_input(w, cx);
        if self.revision != revision || self.input.composing {
            return;
        }
        let (Some(art), Some(app)) = (&self.artwork, DesktopWorkspace::application()) else {
            return;
        };
        let input = match art.selection(&app.tasks) {
            Ok(input) => input,
            Err(error) => {
                w.push_notification(Notification::error(error.message(crate::english())), cx);
                return;
            }
        };
        // refresh() replaces this lease on every text, composition or size
        // revision. Keep the composer open when the next surface accepts it.
        let edit = std::rc::Rc::downgrade(&self.edit);
        cx.defer(move |cx| {
            crate::operations::open_selection(input, move || edit.upgrade().is_some(), || {}, cx)
        });
    }

    fn deliver(&mut self, action: Delivery, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_input(w, cx);
        if self.revision != revision || self.input.composing {
            return;
        }
        let busy = match action {
            Delivery::Pin => &mut self.pinning,
            Delivery::Copy => &mut self.copying,
            _ => return,
        };
        if *busy {
            return;
        }
        let (Some(art), Some(app)) = (&self.artwork, DesktopWorkspace::application()) else {
            return;
        };
        let receipt = match art.invoke(&app.tasks, action) {
            Ok(receipt) => receipt,
            Err(error) => {
                w.push_notification(Notification::error(error.message(crate::english())), cx);
                return;
            }
        };
        *busy = true;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = receipt.await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |view, cx| {
                    view.sync_input(w, cx);
                    if view.revision != revision {
                        return;
                    }
                    match action {
                        Delivery::Pin => view.pinning = false,
                        Delivery::Copy => view.copying = false,
                        _ => return,
                    }
                    cx.notify();
                    let notice = match result {
                        Ok(receipt) => delivery_notice(receipt),
                        Err(error) => Notification::error(error.message(crate::english())),
                    };
                    w.push_notification(notice, cx);
                })
            });
        })
        .detach();
    }

    fn save(&mut self, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_input(w, cx);
        if self.revision != revision || self.input.composing {
            return;
        }
        let (Some(art), Some(app)) = (&self.artwork, DesktopWorkspace::application()) else {
            return;
        };
        if let Err(error) = art.save(&app.tasks, &platform::System, crate::english()) {
            w.push_notification(Notification::error(error), cx);
        }
    }

    fn preview(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let stage = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .text_color(muted)
            .text_size(px(13.));
        let Some(art) = &self.artwork else {
            let (icon, caption) = if self.input.composing {
                (IconName::QrCode, label("等待确认输入", "Waiting for input"))
            } else if self.input.text.len() > BYTE_LIMIT {
                (
                    IconName::TriangleAlert,
                    label("请缩短内容", "Shorten your text"),
                )
            } else if self.failed {
                (
                    IconName::TriangleAlert,
                    label("无法生成二维码", "Couldn’t create QR code"),
                )
            } else if self.input.text.trim().is_empty() {
                (
                    IconName::QrCode,
                    label("输入文字或网址", "Enter text or a URL"),
                )
            } else {
                return stage.child(Spinner::new());
            };
            return stage
                .child(Icon::new(icon).with_size(px(46.)))
                .child(caption);
        };

        let size = w.viewport_size();
        let area = (f32::from(size.height) - 258.).min(f32::from(size.width));
        let density = w.scale_factor();
        let card = (area * 0.82).clamp(200., 410.);
        let cells = art.artwork.cells();
        let module = (((card - 12.) * density) as usize / cells).max(1);
        if self.preview.as_ref().map(|(scale, _)| *scale) != Some(module) {
            let pixels = art.artwork.preview(module);
            let image = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
            if let Some((_, old)) = self.preview.replace((module, image)) {
                cx.drop_image(old, Some(w));
            }
        }
        let edge = px((cells * module) as f32 / density);
        let image = self.preview.as_ref().unwrap().1.clone();
        stage.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(card))
                .bg(white())
                .rounded(px(14.))
                .shadow_sm()
                .child(img(image).size(edge)),
        )
    }

    fn field(&self, cx: &mut Context<Self>) -> Div {
        let editable = !self.input.composing && !self.input.text.is_empty();
        let prefix =
            if self.input.text.starts_with("https://") || self.input.text.starts_with("http://") {
                IconName::Link
            } else {
                IconName::Type
            };
        div()
            .flex()
            .items_start()
            .gap(px(8.))
            .w_full()
            .p(px(9.))
            .rounded(px(11.))
            .bg(cx.theme().background)
            .border_1()
            .border_color(if self.input.focused {
                cx.theme().ring
            } else {
                cx.theme().border
            })
            .child(
                div().pt(px(3.)).child(
                    Icon::new(prefix)
                        .with_size(px(16.))
                        .text_color(cx.theme().muted_foreground),
                ),
            )
            .child(
                div().min_w(px(0.)).flex_1().child(
                    Textarea::new(&self.editor)
                        .aria_label(label("二维码内容", "QR code content"))
                        .appearance(false)
                        .bordered(false)
                        .h(px(64.))
                        .w_full(),
                ),
            )
            .child(div().size(px(22.)).when(editable, |slot| {
                let clear = label("清空内容", "Clear text");
                slot.child(
                    Button::new("clear")
                        .ghost()
                        .with_size(px(22.))
                        .rounded(px(11.))
                        .accessibility_label(clear)
                        .tooltip(clear)
                        .icon(Icon::new(IconName::CircleX))
                        .on_click(cx.listener(|view, _, w, cx| {
                            if view.editor.read(cx).is_composing() {
                                return;
                            }
                            view.editor.update(cx, |edit, cx| {
                                edit.replace_all("", w, cx);
                                edit.focus(w, cx);
                            });
                            view.sync_input(w, cx);
                        })),
                )
            }))
    }

    fn sizes(&self, cx: &mut Context<Self>) -> Div {
        let too_long = self.input.text.len() > BYTE_LIMIT;
        let caption = if too_long {
            label("最多 2331 字节", "2,331 bytes max")
        } else if self.failed {
            label("请修改内容或尺寸", "Change text or size")
        } else {
            label("输出尺寸", "Output size")
        };
        let mut sizes = div()
            .flex()
            .gap(px(2.))
            .p(px(3.))
            .bg(cx.theme().muted)
            .rounded(px(10.));
        for side in SIZES {
            let selected = side == self.side;
            sizes = sizes.child(
                Button::new(("side", side))
                    .ghost()
                    .small()
                    .h(px(26.))
                    .px(px(4.))
                    .rounded(px(7.))
                    .w(px(50.))
                    .label(side.to_string())
                    .aria_selected(selected)
                    .accessibility_label(format!("{side} px"))
                    .when(selected, |b| b.bg(cx.theme().background).shadow_sm())
                    .on_click(cx.listener(move |view, _, w, cx| {
                        if view.side != side {
                            view.side = side;
                            view.refresh(w, cx);
                        }
                    })),
            );
        }
        div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(if too_long || self.failed {
                        cx.theme().danger
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(caption),
            )
            .child(
                div().flex().items_center().gap(px(7.)).child(sizes).child(
                    div()
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child("px"),
                ),
            )
    }

    fn edit(&mut self, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_input(w, cx);
        if self.revision != revision || self.input.composing {
            return;
        }
        let Some(image) = self.artwork.as_ref().and_then(|generated| {
            generated
                .selection(&DesktopWorkspace::application()?.tasks)
                .ok()
        }) else {
            return;
        };
        let Some(frame) = image
            .single()
            .and_then(|item| item.session_image())
            .cloned()
        else {
            return;
        };
        cx.spawn_in(w, async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    crate::capture::host::Decoded::read(&frame.pixels, frame.markup.as_deref())
                })
                .await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |view, cx| {
                    if view.revision != revision {
                        return;
                    }
                    if decoded
                        .zip(andthen_application::capture::edit::Edit::derived(image))
                        .is_none_or(|(decoded, edit)| !decoded.open(edit))
                    {
                        w.push_notification(
                            Notification::error(label(
                                "无法打开图片，请重试。",
                                "Could not open this image. Try again.",
                            )),
                            cx,
                        );
                    }
                })
            });
        })
        .detach();
    }

    fn actions(&self, cx: &mut Context<Self>) -> Div {
        let revision = self.revision;
        let button = |id: &'static str| {
            Button::new(id)
                .small()
                .h(px(32.))
                .px(px(7.))
                .rounded(px(16.))
                .disabled(self.artwork.is_none())
        };
        div()
            .flex()
            .w_full()
            .items_center()
            .gap(px(5.))
            .child(
                button("pin")
                    .disabled(self.artwork.is_none() || self.pinning)
                    .on_click(cx.listener(move |view, _, w, cx| {
                        view.deliver(Delivery::Pin, revision, w, cx)
                    }))
                    .ghost()
                    .icon(Icon::new(IconName::Pin))
                    .label(label("贴屏", "Pin"))
                    .tooltip(label(
                        "把二维码贴在屏幕上",
                        "Pin the QR code to your screen",
                    )),
            )
            .child(
                button("edit")
                    .ghost()
                    .label(label("标注", "Edit"))
                    .on_click(cx.listener(move |view, _, w, cx| view.edit(revision, w, cx))),
            )
            .child(
                button("operations")
                    .ghost()
                    .label(label("继续处理", "Continue"))
                    .on_click(
                        cx.listener(move |view, _, w, cx| view.continue_with(revision, w, cx)),
                    ),
            )
            .child(div().flex_1())
            .child(
                button("save")
                    .on_click(cx.listener(move |view, _, w, cx| view.save(revision, w, cx)))
                    .outline()
                    .label(label("另存…", "Save As…"))
                    .tooltip(if cfg!(target_os = "macos") {
                        "⌘S"
                    } else {
                        "Ctrl+S"
                    }),
            )
            .child(
                button("copy")
                    .disabled(self.artwork.is_none() || self.copying)
                    .on_click(cx.listener(move |view, _, w, cx| {
                        view.deliver(Delivery::Copy, revision, w, cx)
                    }))
                    .primary()
                    .icon(Icon::new(IconName::Copy))
                    .label(label("复制图片", "Copy Image"))
                    .tooltip(if cfg!(target_os = "macos") {
                        "⌘↩"
                    } else {
                        "Ctrl+Enter"
                    }),
            )
    }
}

fn delivery_notice(receipt: Receipt) -> Notification {
    let pin = receipt.operation == Delivery::Pin;
    match receipt.outcome {
        Outcome::Confirmed if receipt.pending_record => Notification::warning(label(
            "交付已完成，记录待补写。",
            "Delivered. The receipt is pending.",
        )),
        Outcome::Confirmed => Notification::success(if pin {
            label("二维码已贴出。", "QR code pinned.")
        } else {
            label("二维码已复制。", "QR code copied.")
        }),
        Outcome::Sent => Notification::info(label("已发送。", "Sent.")),
        Outcome::Failed => Notification::error(if pin {
            label(
                "二维码贴出失败，请重试。",
                "Could not pin the QR code. Try again.",
            )
        } else {
            label(
                "二维码复制失败，请重试。",
                "Could not copy the QR code. Try again.",
            )
        }),
        Outcome::Unknown => Notification::warning(if pin {
            label(
                "未能确认贴出结果，请先检查贴窗。",
                "Could not confirm the pin. Check your screen first.",
            )
        } else {
            label(
                "未能确认复制结果，请先检查剪贴板。",
                "Could not confirm the copy. Check your clipboard first.",
            )
        }),
    }
}

impl Render for Generator {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let revision = self.revision;
        if let Some(mount) = self.mount.take() {
            let weak = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                if weak
                    .upgrade()
                    .is_some_and(|view| view.read(cx).revision == revision)
                {
                    mount.first_frame();
                }
            });
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().foreground)
            .capture_action(
                cx.listener(|view, _: &input::Copy, w, cx| view.copy_input(false, w, cx)),
            )
            .capture_action(cx.listener(|view, _: &input::Cut, w, cx| view.copy_input(true, w, cx)))
            .capture_action(cx.listener(|view, _: &input::Paste, w, cx| {
                if view.editor.focus_handle(cx).is_focused(w) {
                    cx.stop_propagation();
                    w.dispatch_action(Box::new(PastePlainText), cx);
                }
            }))
            .capture_action(cx.listener(move |view, enter: &input::Enter, w, cx| {
                if enter.secondary {
                    cx.stop_propagation();
                    view.deliver(Delivery::Copy, revision, w, cx);
                }
            }))
            .capture_action(cx.listener(|view, _: &input::Escape, w, cx| {
                if !view.editor.read(cx).is_composing() {
                    cx.stop_propagation();
                    w.remove_window();
                }
            }))
            .capture_key_down(cx.listener(move |view, event: &KeyDownEvent, w, cx| {
                let key = &event.keystroke;
                let command = key.modifiers == Modifiers::secondary_key(cx);
                if event.is_held || view.editor.read(cx).is_composing() {
                    return;
                }
                match (key.key.as_str(), command) {
                    ("s", true) => view.save(revision, w, cx),
                    ("enter", true) => view.deliver(Delivery::Copy, revision, w, cx),
                    ("w", true) => w.remove_window(),
                    ("escape", false) if !key.modifiers.modified() => w.remove_window(),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(crate::chrome::title(
                label("生成二维码", "Generate QR Code"),
                w,
                cx,
            ))
            .child(self.preview(w, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(648.))
                    .flex_shrink_0()
                    .px(px(18.))
                    .pb(px(17.))
                    .gap(px(12.))
                    .child(self.field(cx))
                    .child(self.sizes(cx))
                    .child(div().h(px(1.)).bg(cx.theme().border))
                    .child(self.actions(cx)),
            )
    }
}

#[cfg(feature = "operation-probe")]
pub(crate) async fn probe(cx: &AsyncApp) {
    use crate::operations::probe::wait;
    use andthen_application::content::{Origin, Retention};

    let app = DesktopWorkspace::application().unwrap();
    let original = app.tasks.temporary("测试", Origin::Clipboard);
    let pasted = app.tasks.temporary("second", Origin::Clipboard);
    let opening = cx.update(|cx| receive(original.clone(), cx).unwrap());
    let rendered = |expected: &str| {
        cx.update(|cx| {
            with_composer(cx, |view, w, cx| {
                view.sync_input(w, cx);
                view.artwork.as_ref()?;
                (view.input.text.as_ref() == expected && view.paste_id.is_some())
                    .then(|| view.material(&app.tasks))
            })
            .flatten()
        })
    };
    let direct = wait(cx, "QR first render", || rendered("测试")).await;
    assert!(opening.accepted().await);
    assert!(direct.same_instance(&original));
    let select_all = |cx: &mut App| {
        with_composer(cx, |view, w, cx| {
            view.editor
                .update(cx, |editor, cx| editor.select_all(w, cx));
        })
        .unwrap();
        paste_token(cx).unwrap()
    };
    cx.update(|cx| {
        let stale = paste_token(cx).unwrap();
        let current = select_all(cx);
        assert_ne!(stale, current);
        assert!(!paste_selection(stale, &pasted, cx));
        assert!(paste_selection(current, &pasted, cx));
        assert!(!paste_selection(current, &pasted, cx));
    });
    let edited = wait(cx, "QR pasted draft", || rendered("second")).await;
    assert!(!edited.same_instance(&pasted));
    assert_eq!(edited.retention(), Retention::Session);
    assert_eq!(edited.single().unwrap().origin(), Origin::Authored);
    cx.update(|cx| {
        with_composer(cx, |_, w, cx| w.dispatch_action(Box::new(input::Undo), cx)).unwrap()
    });
    let undone = wait(cx, "QR undo", || rendered("测试")).await;
    assert!(!undone.same_instance(&original));
    assert_eq!(undone.single().unwrap().origin(), Origin::Authored);
    cx.update(|cx| {
        with_composer(cx, |_, w, cx| w.dispatch_action(Box::new(input::Redo), cx)).unwrap()
    });
    let redone = wait(cx, "QR redo", || rendered("second")).await;
    assert!(!redone.same_instance(&pasted));
    assert_eq!(redone.single().unwrap().origin(), Origin::Authored);
    let reopened = cx.update(|cx| receive(original.clone(), cx).unwrap());
    let direct = wait(cx, "QR restored selection", || rendered("测试")).await;
    assert!(reopened.accepted().await);
    assert!(direct.same_instance(&original));
    cx.update(|cx| {
        let current = select_all(cx);
        assert!(paste_selection(current, &original, cx));
        assert!(!paste_selection(current, &original, cx));
    });
    let same = wait(cx, "QR same-text paste", || rendered("测试")).await;
    assert!(!same.same_instance(&original));
    assert_eq!(same.single().unwrap().origin(), Origin::Authored);
    cx.update(|cx| {
        with_composer(cx, |_, w, _| w.remove_window()).unwrap();
    });
    wait(cx, "QR closed", || {
        cx.update(|cx| cx.try_global::<Composer>().is_none().then_some(()))
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::InputSnapshot;

    #[test]
    fn only_one_focused_utf8_range_accepts_a_paste_outside_composition() {
        let mut input = InputSnapshot {
            text: "甲乙".into(),
            selections: vec![(3..6, true)],
            composing: false,
            focused: true,
        };
        assert!(input.can_paste());
        input.focused = false;
        assert!(!input.can_paste());
        input.focused = true;
        input.composing = true;
        assert!(!input.can_paste());
        input.composing = false;
        input.selections.push((0..0, false));
        assert!(!input.can_paste());
        input.selections = vec![(1..3, false)];
        assert!(!input.can_paste());
    }
}
