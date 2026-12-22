//! Desktop lifecycle policy. Platform callbacks supply only native prompts,
//! input composition and the system shutdown/relaunch mechanism.
use crate::{library::label, platform, shell};
use andthen_application::workspace::{ClipboardDrain, DesktopWorkspace, Probe};
use andthen_core::input::shortcuts::workspace::{Exit, lifecycle::Service};
use gpui::{App, AsyncApp, Entity};
use std::rc::Rc;

// A termination vote can run inside a modal loop without access to App.
// GPUI notifies observers even for marked edits and cancellation, neither
// of which necessarily emits InputEvent::Change. Each marked editor owns
// one lease; releasing the field also drops its observer and the lease.
thread_local! {
    static LIBRARY_INPUT: Rc<()> = Rc::new(());
}

#[derive(Default)]
struct Composition(Option<Rc<()>>);

impl Composition {
    fn update(&mut self, marked: bool) {
        if marked != self.0.is_some() {
            self.0 = marked.then(|| LIBRARY_INPUT.with(Rc::clone));
        }
    }
}

pub(crate) fn watch_library_input<T: 'static>(
    field: &Entity<T>,
    marked: fn(&T) -> bool,
    cx: &mut App,
) {
    let mut composition = Composition::default();
    cx.observe(field, move |field, cx| {
        composition.update(marked(field.read(cx)));
    })
    .detach();
}

fn composing() -> bool {
    LIBRARY_INPUT.with(|input| Rc::strong_count(input) > 1)
}

pub(crate) fn finished_input() -> bool {
    if !composing() {
        return true;
    }
    platform::notify(label(
        "请先完成或取消正在输入的文字。",
        "Finish or cancel text composition first.",
    ));
    false
}

pub(crate) fn service(stage: Service, denied: bool) -> bool {
    match stage {
        Service::RestorePins => {
            if !andthen_application::pins::registry::managed::restore_workspace() {
                platform::notify(label(
                    "部分贴窗未能恢复，请检查资料库。",
                    "Couldn’t restore all pins. Check the library.",
                ));
            }
        }
        Service::ReportStartup => {
            if let Some(app) = DesktopWorkspace::application() {
                let issues = app.startup_issues(denied, crate::english());
                if !issues.is_empty() {
                    platform::notify(&issues.join("\n"));
                }
            }
        }
        _ => return false,
    }
    true
}
fn capturing() -> bool {
    andthen_application::capture::scene::capturing() || crate::capture::host::has_editors()
}
pub(crate) fn exit(
    stage: i32,
    native_composing: Option<fn() -> bool>,
    save: impl Fn(&str, bool) -> i32,
) -> Option<bool> {
    let marked = || composing() || native_composing.is_some_and(|probe| probe());
    if stage == Probe::Composing as i32 {
        return Some(marked());
    }
    if stage == Probe::Busy as i32 {
        return Some(capturing() || platform::recording::busy());
    }
    if stage == Exit::Confirm as i32 {
        return Some(
            andthen_application::editor::pad::confirm_exit(
                |name| save(name, true) as u8,
                || {
                    DesktopWorkspace::editor()
                        .is_none_or(|editor| editor.leave_local(|name| save(name, false)))
                },
            ) && !marked(),
        );
    }
    if stage == Exit::Busy as i32 {
        platform::notify(label(
            "请先完成当前操作或文字输入，再退出。",
            "Finish the current operation or text input before quitting.",
        ));
        return Some(false);
    }
    if stage == ClipboardDrain::Interrupted as i32 {
        platform::notify(label(
            "剪贴板记录写入中断，部分内容可能未保存。请检查历史后重试。",
            "Clipboard history was interrupted. Some items may not have been saved. Check your history and try again.",
        ));
        return Some(false);
    }
    if stage == ClipboardDrain::Pending as i32 {
        platform::notify(label(
            "剪贴板记录仍在写入，请稍后重试。",
            "Clipboard history is still being saved. Please try again.",
        ));
        return Some(false);
    }
    if stage == Exit::FlushHistory as i32 {
        platform::notify(label(
            "AI 对话未能保存，请检查资料库后重试。",
            "Could not save the conversation. Check the library and try again.",
        ));
        return Some(false);
    }
    if stage == Exit::FlushPins as i32 {
        let ok = andthen_application::pins::registry::managed::checkpoint_workspace();
        if !ok {
            platform::notify(label(
                "贴窗未能保存，退出已取消。",
                "Could not save the pins. Quit cancelled.",
            ));
        }
        return Some(ok);
    }
    None
}

pub(crate) fn can_switch(cx: &AsyncApp) -> bool {
    if !finished_input() {
        return false;
    }
    let message = if capturing() {
        label(
            "请先完成截图或图片编辑。",
            "Finish capturing or editing images first.",
        )
    } else if platform::recording::busy() {
        label("请先完成录屏。", "Finish recording first.")
    } else if cx.update(|cx| shell::services_editing(cx)) {
        label(
            "请先完成 AI 服务编辑。",
            "Finish editing the AI provider first.",
        )
    } else if DesktopWorkspace::conversations().is_some_and(|d| d.blocks_switch()) {
        label(
            "请等待 AI 对话完成并保存后再切换资料库。",
            "Wait for AI conversations to finish and save before switching libraries.",
        )
    } else if crate::pin::managed::has_windows() {
        label(
            "请先关闭贴窗再切换资料库。",
            "Close pins before switching libraries.",
        )
    } else if andthen_application::editor::pad::has_windows() || crate::conversation::has_windows()
    {
        label(
            "请先关闭脚本和 AI 对话窗口再切换资料库。",
            "Close script and conversation windows before switching libraries.",
        )
    } else {
        return true;
    };
    platform::notify(message);
    false
}

pub(crate) fn leave_library() -> bool {
    if !finished_input() {
        return false;
    }
    if DesktopWorkspace::application().is_some_and(|app| !app.batch.can_close()) {
        platform::notify(label(
            "正在执行批量任务，请稍后再试。",
            "A batch action is running. Please try again later.",
        ));
        return false;
    }
    if DesktopWorkspace::library().is_some_and(|library| !library.flush_notes()) {
        platform::notify(label(
            "请先处理未保存的笔记。",
            "Resolve unsaved notes first.",
        ));
        return false;
    }
    true
}

#[cfg(windows)]
fn remaining(exclude: Option<gpui::WindowId>) -> bool {
    shell::remaining(exclude) || crate::overlay::remaining(exclude)
}

#[cfg(windows)]
pub(crate) fn before_close(id: gpui::WindowId, cx: &mut gpui::App) -> bool {
    if platform::tray::active() || DesktopWorkspace::generation().is_none() || remaining(Some(id)) {
        return true;
    }
    if !DesktopWorkspace::should_terminate() {
        return false;
    }
    cx.defer(|cx| cx.quit());
    true
}

// Programmatic dismissal (e.g. completing a pin editor) does not call
// on_window_should_close. Keep a usable surface if the vote is denied.
#[cfg(windows)]
pub(crate) fn watch_windows(cx: &mut gpui::App) {
    cx.on_window_closed(|cx, _| {
        cx.defer(|cx| {
            if !platform::tray::active()
                && DesktopWorkspace::generation().is_some()
                && !remaining(None)
            {
                if DesktopWorkspace::should_terminate() {
                    cx.quit();
                } else {
                    shell::show("library", true, cx);
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_library_text_blocks_exit_until_commit_cancel_or_editor_release() {
        let probe = |native| exit(Probe::Composing as i32, native, |_, _| unreachable!()).unwrap();
        assert!(!probe(None));
        let mut note = Composition::default();
        let mut comment = Composition::default();
        note.update(true);
        note.update(true);
        assert!(probe(None));
        note.update(false);
        assert!(!probe(None));
        note.update(true);
        comment.update(true);
        note.update(false);
        assert!(probe(None));
        drop(comment);
        assert!(!probe(None));
        assert!(probe(Some(|| true)));
    }
}
