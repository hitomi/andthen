//! Short, non-activating feedback for commands that have no parent window.
use crate::platform::pin_panel::{self, Panel};
use andthen_application::{follow_up::Failure, pins::registry::managed::Monitor};
use andthen_core::Rect;
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Root};
use std::{cell::Cell, time::Duration};

pub(crate) fn window_error() -> &'static str {
    if crate::english() {
        "Couldn’t open the window. Try again."
    } else {
        "无法打开窗口，请重试。"
    }
}
pub(crate) fn failure(reason: Failure) -> Option<String> {
    let (zh, en) = match reason {
        Failure::Superseded => return None,
        Failure::Invalid(text) => return Some(text),
        Failure::Deleted | Failure::Stale => (
            "后续操作已更改，请重新选择。",
            "The action changed. Select it again.",
        ),
        Failure::Files => ("此操作不支持文件。", "This action doesn’t support files."),
        Failure::Text => ("请先选择文字。", "Select some text first."),
        Failure::Platform => (
            "无法完成此操作，请重试。",
            "Couldn’t complete the action. Try again.",
        ),
    };
    Some(if crate::english() { en } else { zh }.into())
}

thread_local! {
    static LATEST: Cell<u64> = const { Cell::new(0) };
    static CURRENT:Cell<Option<AnyWindowHandle>>=const{Cell::new(None)};
}

struct Notice {
    text: SharedString,
    rows: usize,
}

fn notice_bounds(area: Rect, width: f64, height: f64) -> (Rect, usize) {
    let width = (width.ceil() + 38.).clamp(112., 434.).min(area.width);
    let rows = (height / 18.).ceil().clamp(1., 8.);
    let height = (20. + 18. * rows).min(area.height);
    let top = (area.height - height).clamp(0., 18.);
    (
        Rect::new(
            (area.x + (area.width - width) / 2.).round(),
            (area.top() - height - top).round(),
            width,
            height,
        ),
        rows as usize,
    )
}
impl Render for Notice {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(18.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .font_family(cx.theme().font_family.clone())
            .text_size(px(13.))
            .line_height(px(18.))
            .px(px(16.))
            .child(
                div()
                    .text_center()
                    .line_clamp(self.rows)
                    .child(self.text.clone()),
            )
    }
}

pub(crate) fn measure(text: &SharedString, limit: Pixels, cx: &App) -> (f64, f64) {
    let style = TextStyle {
        font_family: cx.theme().font_family.clone(),
        ..Default::default()
    };
    WindowTextSystem::new(cx.text_system().clone())
        .shape_text(
            text.clone(),
            px(13.),
            &[style.to_run(text.len())],
            Some(limit),
            Some(8),
        )
        .map(|lines| {
            lines.iter().fold((0_f64, 0_f64), |(width, height), line| {
                let size = line.size(px(18.));
                (
                    width.max(f32::from(size.width) as f64),
                    height + f32::from(size.height) as f64,
                )
            })
        })
        .unwrap_or((396., 54.))
}

pub(crate) fn show(message: String, cx: &mut App) {
    if message.trim().is_empty() {
        return;
    }
    let p = pin_panel::mouse();
    let screens = pin_panel::screens();
    let Some(screen) = Monitor::best(Rect::new(p.x, p.y, 1., 1.), &screens) else {
        return;
    };
    let area = screen.area();
    // Measure the actual font and wrapping, including explicit line breaks
    // in grouped startup issues. Keep short reports compact on all displays.
    let text: SharedString = message.into();
    let limit = px((area.width - 38.).clamp(1., 396.) as f32);
    let (width, height) = measure(&text, limit, cx);
    let (bounds, rows) = notice_bounds(area, width, height);
    let duration = Duration::from_millis(2600 + (rows as u64 - 1) * 800);
    let generation = LATEST.get().wrapping_add(1);
    LATEST.set(generation);
    if let Some(old) = CURRENT.take() {
        let _ = old.update(cx, |_, w, _| w.remove_window());
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(bounds.width as f32), px(bounds.height as f32)),
            cx,
        ))),
        kind: WindowKind::PopUp,
        focus: false,
        show: false,
        is_movable: false,
        is_minimizable: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..crate::chrome::options("AndThen")
    };
    let opened = cx.open_window(options, move |w, cx| {
        #[cfg(target_os = "macos")]
        w.set_native_titlebar_visibility(false);
        let view = cx.new(|_| Notice { text, rows });
        cx.new(|cx| Root::new(view, w, cx).bg(transparent_black()))
    });
    cx.spawn(async move |cx| {
        let Ok(window) = opened.await else {
            return;
        };
        let panel = window.update(cx, |_, w, _| {
            if LATEST.get() == generation
                && let Some(panel) = Panel::attach(w, 99)
            {
                CURRENT.set(Some(w.window_handle()));
                return Some(panel);
            }
            w.remove_window();
            None
        });
        let Ok(Some(panel)) = panel else {
            return;
        };
        panel.place(bounds);
        if LATEST.get() != generation {
            return;
        }
        panel.show(true, 1., true, false);
        cx.background_executor().timer(duration).await;
        if LATEST.get() == generation
            && let Some(handle) = CURRENT.take()
        {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
    })
    .detach();
}

use crate::{
    chrome,
    library::{label, style},
};
use andthen_application::{recording::report::Warning, workspace::DesktopWorkspace};
use gpui_component::{
    Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Textarea, TextareaState},
};
use gpui_kit_assets::IconName;
use std::{cell::RefCell, sync::Arc};

struct Report {
    report: Arc<Warning>,
    detail: Entity<TextareaState>,
    focus: FocusHandle,
}
thread_local! {
    static OPEN:RefCell<Option<(std::sync::Weak<Warning>,AnyWindowHandle)>>=const{RefCell::new(None)};
}
pub(crate) fn sync_warning(cx: &mut AsyncApp) {
    let issue = DesktopWorkspace::application().and_then(|app| app.recorder.warning());
    let stale = OPEN.with_borrow_mut(|live| {
        if let Some((previous, _)) = live
            && issue
                .as_ref()
                .is_some_and(|new| previous.ptr_eq(&Arc::downgrade(new)))
        {
            return None;
        }
        live.take()
    });
    if let Some((_, handle)) = stale {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    }
}

pub(crate) fn recording_warning(cx: &mut AsyncApp) {
    sync_warning(cx);
    let Some(report) = DesktopWorkspace::application().and_then(|app| app.recorder.warning())
    else {
        return;
    };
    if let Some(window) = OPEN.with_borrow(|o| o.as_ref().map(|e| e.1))
        && window.update(cx, |_, w, _| w.activate_window()).is_ok()
    {
        return;
    }
    cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(480.), px(270.)),
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(200.))),
            kind: WindowKind::Floating,
            ..chrome::options("AndThen")
        };
        let opened = cx.open_window(options, move |w, cx| {
            chrome::install(w, cx);
            let app = DesktopWorkspace::application();
            if app
                .and_then(|app| app.recorder.warning())
                .is_none_or(|issue| !Arc::ptr_eq(&report, &issue))
            {
                w.remove_window();
            } else {
                OPEN.replace(Some((Arc::downgrade(&report), w.window_handle())));
            }
            let detail = cx.new(|cx| TextareaState::new(w, cx).rows(5).soft_wrap(true));
            detail.update(cx, |text, cx| text.set_value(report.detail.clone(), w, cx));
            let focus = cx.focus_handle();
            w.focus(&focus, cx);
            let view = cx.new(|_| Report {
                report,
                detail,
                focus,
            });
            cx.new(|cx| Root::new(view, w, cx))
        });
        cx.spawn(async move |cx| {
            if opened.await.is_err() {
                cx.update(|cx| show(window_error().into(), cx));
            }
        })
        .detach();
    });
}
impl Render for Report {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape"
                    || (e.keystroke.modifiers.platform && e.keystroke.key == "w")
                {
                    w.remove_window();
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .bg(style::canvas(cx))
            .text_color(cx.theme().foreground)
            .child(
                chrome::header(w, cx, false).child(
                    div()
                        .flex()
                        .items_center()
                        .ml(px(14.))
                        .gap(px(8.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .text_color(rgb(0xf49c19))
                                .size(px(17.)),
                        )
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.report.title.clone()),
                        ),
                ),
            )
            .child(
                div()
                    .px(px(18.))
                    .pb(px(15.))
                    .min_h_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        Textarea::new(&self.detail)
                            .readonly(true)
                            .w_full()
                            .flex_1()
                            .min_h_0(),
                    )
                    .child(
                        div().flex().justify_end().child(
                            Button::new("dismiss")
                                .small()
                                .primary()
                                .label(label("关闭录屏提示", "Dismiss notice"))
                                .on_click(cx.listener(|view, _, w, _| {
                                    if let Some(app) = DesktopWorkspace::application() {
                                        app.recorder.dismiss(&view.report);
                                    }
                                    w.remove_window();
                                })),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Rect, notice_bounds};
    #[test]
    fn multiline_notices_respect_work_area_and_keep_all_startup_issues() {
        let area = Rect::new(-1400., -100., 1370., 880.);
        let (short, rows) = notice_bounds(area, 30., 18.);
        assert_eq!(rows, 1);
        assert_eq!(short.width, 112.);
        let (grouped, rows) = notice_bounds(area, 395.8, 108.);
        assert_eq!(rows, 6);
        assert_eq!(grouped.height, 128.);
        assert_eq!(short.top(), grouped.top());
        assert!(area.encloses(grouped));
        let small = Rect::new(0., 10., 300., 120.);
        assert!(small.encloses(notice_bounds(small, 800., 288.).0));
    }
}
