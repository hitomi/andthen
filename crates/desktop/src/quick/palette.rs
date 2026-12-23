//! Interactive palettes use Rust-owned GPUI surfaces. Native code temporarily
//! borrows a window number to track the original field editor during focus
//! handoff. A queued callback for a replaced lease cannot target a new panel.
use super::active::{self, Content, LIVE};
use super::{State, Update, tr};
use crate::overlay::{self, Frame};
use andthen_application::input::bubbles::surface::{self, Projection, Screens};
use andthen_core::{
    Rect,
    input::placement::{Metrics, andthen_input_panel},
};

pub(crate) struct Windows {
    pub observe: fn(i32, bool, bool),
    pub feedback: fn(String),
}

fn message(code: i32) -> String {
    match code {
        0 => "",
        1 => tr("请选择需要处理的文字。", "Select some text first."),
        2 => tr(
            "复制期间剪贴板再次变化，或来源与当前应用不符。请重试。",
            "The clipboard or its owner changed during copy. Try again.",
        ),
        3 | -611 => tr(
            "原输入位置已关闭或失去焦点。可从剪贴板历史仅复制。",
            "The original field closed or lost focus. Use Copy in clipboard history.",
        ),
        4 => tr(
            "没有检测到新的复制内容，请确认原应用允许复制。",
            "Nothing new was copied. Check whether the app allows copying.",
        ),
        5 => tr(
            "剪贴板已更新，但未收到可读内容。请稍后重试。",
            "The clipboard changed but no readable content arrived. Try again.",
        ),
        6 => tr(
            "没有可用的文字、图片或文件引用。",
            "No text, image or file reference available.",
        ),
        7 => tr("已跳过受保护的内容。", "Protected content was skipped."),
        -14 => tr(
            "记录已删除或版本发生变化。",
            "This item changed or was removed.",
        ),
        -601 => tr(
            "无法读取原件。请接回对应卷或检查文件权限。",
            "Reconnect the volume or check file access.",
        ),
        -602 => tr(
            "原始格式缺失或损坏，请切换到纯文本。",
            "Original format is missing or damaged. Switch to plain text.",
        ),
        -603 => tr(
            "剪贴板历史已变化，请重新确认删除范围。",
            "Clipboard history changed. Review the selection again.",
        ),
        -604 => tr(
            "无法保留关联贴窗，已取消删除。",
            "Could not preserve linked pins. Nothing was deleted.",
        ),
        -605 => tr(
            "剪贴板写入失败，请重试。",
            "Could not write to the clipboard. Try again.",
        ),
        -610 => tr(
            "尚未取得目标应用的控制权限。",
            "Permission to control this app is required.",
        ),
        -612 => tr(
            "没有可用的粘贴目标。可从菜单栏打开剪贴板历史。",
            "No paste destination. Open clipboard history from the menu bar.",
        ),
        -613 => tr(
            "请先完成或取消当前粘贴队列。",
            "Finish or cancel the current paste queue first.",
        ),
        -614 => tr("暂无剪贴板历史", "No clipboard history yet"),
        -615 => tr(
            "复制成功，剪贴板状态已变，未发送粘贴。",
            "Copied. The clipboard changed before paste could be sent.",
        ),
        -616 => tr(
            "复制成功，未发送粘贴。请手动粘贴。",
            "Copied. Paste was not sent. Paste manually.",
        ),
        -617 => tr(
            "操作结果未知，请先检查目标内容。",
            "Outcome unknown. Check the destination first.",
        ),
        -618 => tr(
            "复制成功，粘贴结果未知。请先检查目标内容。",
            "Copied. Paste outcome unknown. Check the destination first.",
        ),
        -619 => tr(
            "复制成功，记录已变更或删除，未发送粘贴。",
            "Copied. The item changed or was removed before paste could be sent.",
        ),
        -620 => tr(
            "复制成功，原件已无法读取，未发送粘贴。",
            "Copied. The original became unavailable before paste could be sent.",
        ),
        _ => tr(
            "无法读取剪贴板历史，请重试。",
            "Could not read clipboard history. Try again.",
        ),
    }
    .into()
}

fn project(p: Projection) -> State {
    if p.review.is_some() {
        active::close_menu();
    }
    let mode = match p.mode {
        1 => "quick",
        2 => "history",
        3 => "cycle",
        4 => "peek",
        _ => "none",
    };
    let paste = p.target.is_some() && !p.blocked;
    let target = if p.mode != 2 {
        String::new()
    } else if p.blocked {
        tr("请先结束当前队列", "Finish the current queue first").into()
    } else {
        p.target
            .unwrap_or_else(|| tr("没有可用的粘贴目标", "No paste destination").into())
    };
    State {
        mode: mode.into(),
        review: p.review,
        target,
        paste,
        access: p.permission,
        error: message(p.failure),
        retry_plain: p.retry,
        ..Default::default()
    }
}

fn current(token: u64) -> bool {
    LIVE.with_borrow(|m| m.palette.as_ref().is_some_and(|s| s.id == token))
}
fn bounds(mode: i32, anchor: Rect, count: usize) -> Option<Rect> {
    let area = active::area(anchor)?;
    let metrics = Metrics {
        chrome: 60.,
        row_height: 34.,
    };
    let bounds = match mode {
        1 | 3 => andthen_input_panel(
            320.,
            60. + 34. * count.clamp(2, 5) as f64,
            anchor,
            area,
            metrics,
            false,
            false,
        ),
        2 => {
            let width = (area.width - 16.).min(920.);
            let height = (area.height - 16.).min(600.);
            Rect::new(
                area.x + (area.width - width) * 0.5,
                area.y + (area.height - height) * 0.5,
                width,
                height,
            )
        }
        4 => andthen_input_panel(
            (area.width - 16.).min(380.),
            198.,
            anchor,
            area,
            metrics,
            true,
            false,
        ),
        _ => return None,
    };
    if bounds.width <= 0. || bounds.height <= 0. {
        return None;
    }

    Some(bounds)
}

impl Screens for Windows {
    fn processing_focus(&self) -> Option<u64> {
        #[cfg(windows)]
        let foreground = crate::platform::pin_panel::foreground();
        #[cfg(target_os = "macos")]
        let foreground = crate::platform::input_foreground()?;
        active::processing_focus(foreground)
    }
    fn observe(&self, mode: i32, queued: bool, reset: bool) {
        (self.observe)(mode, queued, reset)
    }
    fn feedback(&self, code: i32) {
        (self.feedback)(message(code))
    }
    fn present(&self, anchor: Rect, count: usize, state: Projection) -> u64 {
        let Some(rect) = bounds(state.mode, anchor, count) else {
            return 0;
        };
        active::close_menu();
        active::mount(Content::Palette(state.mode), rect, project(state)).unwrap_or(0)
    }
    fn refresh(&self, id: u64, state: Projection) {
        if current(id) {
            overlay::update(id, Frame::Input(Update::state(project(state))));
        }
    }
    fn close(&self, id: u64) {
        let old = LIVE.with_borrow_mut(|m| m.palette.take_if(|s| s.id == id));
        if old.is_some() {
            active::close_menu();
            active::hide(old);
        }
    }
    fn focus(&self, id: u64, visible: bool) {
        if !visible {
            active::close_preview(id);
        }
        if let Some(panel) =
            LIVE.with_borrow(|m| m.palette.as_ref().filter(|s| s.id == id)?.panel.clone())
        {
            panel.show(visible, 1., false, visible)
        }
    }
    fn move_window(&self, id: u64, anchor: Rect, count: usize) {
        if let Some(rect) = bounds(1, anchor, count)
            && let Some(panel) = LIVE.with_borrow_mut(|m| {
                let s = m.palette.as_mut().filter(|s| s.id == id)?;
                s.bounds = rect;
                s.panel.clone()
            })
        {
            panel.place(rect);
            super::preview::reposition(id, &panel);
        }
    }
    fn progress(&self, anchor: Rect, blocked: bool, permission: bool, error: i32) -> u64 {
        use andthen_application::input::paste::{Caption, Progress};
        let Some(progress) = Progress::current() else {
            return 0;
        };
        let Some(area) = active::area(anchor) else {
            return 0;
        };
        let width = (area.width - 16.).min(510.);
        let (position, count) = progress.position();
        let failure = message(error);
        let (caption, text, status, next) = match progress.caption() {
            Caption::Frame(token) => (
                Some(token),
                "",
                if !failure.is_empty() {
                    failure.as_str()
                } else if blocked {
                    tr("原目标不可用", "Original destination unavailable")
                } else {
                    ""
                },
                if blocked { "copy" } else { "advance" },
            ),
            Caption::Removed => (
                None,
                tr(
                    "此项已删除或变更，已暂停",
                    "This item changed or was deleted. Queue paused.",
                ),
                "",
                "skip",
            ),
            Caption::Unavailable => (
                None,
                tr("暂时无法读取当前项", "Could not read this item."),
                tr("请检查资料库后重试。", "Check your library and try again."),
                if blocked { "copy" } else { "advance" },
            ),
        };
        let height = if width < 440. {
            112.
        } else if status.is_empty() {
            48.
        } else {
            76.
        };
        let Some(bounds) = active::floating((width, height), anchor) else {
            return 0;
        };
        let state = State {
            mode: "progress".into(),
            caption,
            next: next.into(),
            text: text.into(),
            count: format!("{position} / {count}"),
            status: status.into(),
            access: blocked && permission,
            retry_progress: !failure.is_empty() || progress.caption() == Caption::Unavailable,
            ..Default::default()
        };
        let Some(id) = active::mount(Content::Progress, bounds, state) else {
            return 0;
        };
        LIVE.with_borrow_mut(|m| {
            if let Some(item) = &mut m.progress {
                item.progress = Some(progress);
            }
        });
        id
    }
    fn end_progress(&self, token: u64) {
        active::hide(LIVE.with_borrow_mut(|m| m.progress.take_if(|s| s.id == token)))
    }
}
pub(super) fn progress_command(token: u64, op: &str) {
    let op = match op {
        "skip" => "skip",
        "advance" => "advance",
        "cancel" | "close" => "close",
        "access" => "access",
        "copy" => "copy",
        _ => return,
    };
    andthen_application::workspace::jobs::task(async move {
        if LIVE.with_borrow(|m| {
            m.progress
                .as_ref()
                .filter(|s| s.id == token)
                .and_then(|s| s.progress.as_ref())
                .is_some_and(|p| p.live())
        }) {
            surface::progress_event(token, op);
        }
        Ok(())
    });
}

pub(crate) fn history_changed() {
    if let Some(id) = LIVE.with_borrow(|m| m.palette.as_ref().map(|s| s.id)) {
        surface::panel_event(id, "sync", "");
    }
}

#[cfg(any(windows, test))]
pub(crate) fn search_bindings() -> impl IntoIterator<Item = gpui::KeyBinding> {
    // Input actions run before raw key listeners. Only yield the menu's
    // navigation keys, leaving normal editing (including Ctrl+V) intact.
    ["enter", "escape", "up", "down", "ctrl-f"].map(|stroke| {
        gpui::KeyBinding::new(stroke, gpui::NoAction, Some("ClipboardPalette > Input"))
    })
}

#[cfg(windows)]
pub(crate) fn keyboard(
    root: gpui::Div,
    view: gpui::Entity<super::Quick>,
    cx: &gpui::App,
) -> gpui::Div {
    use gpui::InteractiveElement;
    let s = view.read(cx);
    if s.processing.is_some() || s.field.read(cx).is_composing() {
        return root;
    }
    let mode = match s.data.mode.as_str() {
        "quick" => 1,
        "history" => 2,
        "cycle" => 3,
        "peek" => 4,
        _ => return root,
    };
    // Focus initially belongs to the overlay, then to its search field.
    // Both dispatch through this root, even before activation is reported.
    root.key_context("ClipboardPalette")
        .capture_key_down(move |down, _, cx| {
            let s = view.read(cx);
            let event = windows_key(down, mode, s.field.read(cx).is_composing());
            if key(s.token, event, windows_shortcut(&down.keystroke)) {
                cx.stop_propagation();
            }
        })
}

#[cfg(any(windows, test))]
fn windows_key(down: &gpui::KeyDownEvent, mode: i32, marked: bool) -> andthen_core::input::Event {
    use andthen_core::input::{self, Event};
    let stroke = &down.keystroke;
    let key = match stroke.key.as_str() {
        "escape" => input::ESCAPE,
        "enter" => input::ENTER,
        "up" => input::UP,
        "down" => input::DOWN,
        "left" => input::LEFT,
        "right" => input::RIGHT,
        "f" => input::FIND,
        "v" => input::PASTE,
        _ => 0,
    };
    Event {
        mode,
        key,
        marked,
        repeating: down.is_held,
        modified: stroke.modifiers.modified(),
        command_only: stroke.modifiers == gpui::Modifiers::control(),
        ..Event::default()
    }
}

#[cfg(windows)]
fn windows_shortcut(stroke: &gpui::Keystroke) -> andthen_application::preferences::tools::Shortcut {
    use andthen_application::preferences::{
        hotkeys::windows::{ALT, CTRL, SHIFT},
        tools::Shortcut,
    };
    let m = stroke.modifiers;
    let modifiers =
        (u32::from(m.control) * CTRL) | (u32::from(m.alt) * ALT) | (u32::from(m.shift) * SHIFT);
    let code = if stroke.key.len() == 1 {
        u32::from(stroke.key.as_bytes()[0].to_ascii_uppercase())
    } else {
        0
    };
    Shortcut { code, modifiers }
}

pub(crate) fn key(
    token: u64,
    event: andthen_core::input::Event,
    binding: andthen_application::preferences::tools::Shortcut,
) -> bool {
    use andthen_core::input::{ESCAPE, Route};
    // macOS observes events before the focused GPUI field. The embedded
    // processing panel owns its own text editing, navigation and Escape.
    if !LIVE.with_borrow(|m| {
        m.palette
            .as_ref()
            .is_some_and(|s| s.id == token && s.processing.is_none())
    }) {
        return false;
    }
    if event.key == ESCAPE && !event.marked && (event.repeating || active::close_menu()) {
        return true;
    }
    match andthen_application::input::bubbles::palette_key(token, event, binding) {
        Route::Pass => return false,
        Route::Consume => return true,
        Route::Confirm => command(token, "enter", "", ""),
        Route::PasteThrough => command(token, "pasteThrough", "", ""),
        // Cancel before a queued paste or a modifier-release callback can run.
        Route::Close => surface::panel_event(token, "close", ""),
        Route::CancelRemoval => surface::panel_event(token, "escapeReview", ""),
        _ => surface::panel_event(token, "sync", ""),
    }
    true
}

pub(super) fn ready(token: u64, number: i64, mode: i32) {
    if !current(token) {
        return;
    }
    #[cfg(windows)]
    let _ = mode;
    #[cfg(target_os = "macos")]
    {
        let keys = crate::platform::PaletteKeys::listen(number, mode, move |event, binding| {
            key(token, event, binding)
        });
        let Some(keys) = keys else {
            surface::panel_event(token, "close", "");
            return;
        };
        LIVE.with_borrow_mut(|m| {
            if let Some(s) = m.palette.as_mut().filter(|s| s.id == token) {
                s.keys = Some(keys);
            }
        });
    }
    surface::ready(token, number);
}
pub(super) fn command(token: u64, op: &str, id: &str, value: &str) {
    let Some((_paste, deliver)) = surface::command(token, op, id, value) else {
        return;
    };
    andthen_application::workspace::jobs::task(async move {
        #[cfg(windows)]
        if _paste {
            for _ in 0..24 {
                if !current(token) || crate::platform::pin_panel::modifiers() == 0 {
                    break;
                }
                crate::platform::input_delay(std::time::Duration::from_millis(12)).await;
            }
        }
        if current(token) {
            deliver();
        }
        Ok(())
    });
}

pub(crate) fn peek() {
    if let Some(id) = LIVE.with_borrow(|m| m.palette.as_ref().map(|s| s.id)) {
        overlay::update(
            id,
            Frame::Input(Update::state(State {
                mode: "peek".into(),
                ..Default::default()
            })),
        );
    }
}
pub(super) fn attach_peek(state: &mut super::State) {
    use super::{Preview, tr};
    use andthen_application::input::{ClipboardFrame, bubbles};
    let Some(v) = bubbles::peek_view() else {
        return;
    };
    let total = if v.ready {
        v.count.to_string()
    } else {
        "…".into()
    };
    state.previous = v.index > 0;
    state.more = v.index + 1 < v.count;
    state.count = format!("{} / {}", v.index + 1, total);
    state.target = if v.index == 0 {
        tr("当前剪贴板", "Clipboard")
    } else {
        tr("剪贴板历史", "Clipboard History")
    }
    .into();
    state.error = match v.error {
        0 => "",
        -601 => tr(
            "图片原件不可用，请接回所在图片卷。",
            "Reconnect the volume containing this image.",
        ),
        -602 => tr("原始格式不可用。", "The original format is unavailable."),
        -14 => tr("此项已删除或变更。", "This item was removed or changed."),
        _ => tr("未能读取剪贴板历史。", "Couldn’t read clipboard history."),
    }
    .into();
    state.preview = ClipboardFrame::get(v.frame).map(|frame| {
        let kind = if frame.image.is_some() {
            "image"
        } else if frame.files.is_empty() {
            "text"
        } else {
            "files"
        };
        Preview {
            id: v.frame.to_string(),
            frame: Some(v.frame),
            kind: kind.into(),
            format: if v.original {
                "original".into()
            } else {
                String::new()
            },
            video: crate::platform::clipboard::movie(&frame.files),
            ..Default::default()
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_palette_search_yields_navigation_and_keeps_text_paste() {
        use gpui::{KeyBinding, KeyContext, Keymap, Keystroke};
        use gpui_component::input;
        let mut map = Keymap::new(vec![
            KeyBinding::new(
                "enter",
                input::Enter {
                    secondary: false,
                    shift: false,
                },
                Some("Input"),
            ),
            KeyBinding::new("escape", input::Escape, Some("Input")),
            KeyBinding::new("down", input::MoveDown, Some("Input")),
            KeyBinding::new("ctrl-v", input::Paste, Some("Input")),
        ]);
        map.add_bindings(search_bindings());
        let bound = |parent, key| {
            let contexts = [parent, "Input"].map(|s| KeyContext::parse(s).unwrap());
            !map.bindings_for_input(&[Keystroke::parse(key).unwrap()], &contexts)
                .0
                .is_empty()
        };
        for key in ["enter", "escape", "down"] {
            assert!(!bound("ClipboardPalette", key));
            assert!(bound("Settings", key));
        }
        assert!(bound("ClipboardPalette", "ctrl-v"));
    }

    #[test]
    fn windows_preserves_repeat_and_composition_before_routing_menu_keys() {
        use andthen_core::input::{Route, andthen_input_route};
        let route = |key: &'static str, is_held, marked| {
            let down = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
                is_held,
                prefer_character_input: false,
            };
            andthen_input_route(windows_key(&down, 1, marked))
        };
        assert_eq!(route("enter", false, false), Route::Confirm);
        assert_eq!(route("ctrl-v", false, false), Route::PasteThrough);
        for key in ["enter", "escape", "ctrl-f", "ctrl-v"] {
            assert_eq!(route(key, true, false), Route::Consume);
            assert_eq!(route(key, false, true), Route::Pass);
        }
        assert_eq!(route("down", true, false), Route::Next);
        assert_eq!(route("ctrl-shift-v", false, false), Route::Pass);
    }

    #[test]
    fn history_keeps_the_retry_identity_without_authorizing_a_blocked_paste() {
        let id = uuid::Uuid::from_u128(42);
        let projection = |blocked| {
            project(Projection {
                mode: 2,
                blocked,
                permission: blocked,
                target: Some("Editor".into()),
                failure: 0,
                retry: Some(id),
                review: None,
            })
        };
        let blocked = projection(true);
        assert!(!blocked.paste);
        assert!(blocked.access);
        assert_eq!(blocked.retry_plain, Some(id));
        assert!(!blocked.retry_progress);
        let available = projection(false);
        assert!(available.paste);
        assert_eq!(available.target, "Editor");
        assert!(!available.access);
    }
}
