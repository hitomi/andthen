//! Synchronous platform decisions during nested AppKit termination votes.
//! The editor rechecks its revision and the workspace rechecks all drafts
//! after the panel returns. No application borrow is held across runModal.
use super::DesktopWorkspace;
use crate::library::label;
use andthen_core::input::shortcuts::workspace::Exit;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSAlertSecondButtonReturn, NSAlertThirdButtonReturn,
};
use objc2_foundation::NSString;

fn save(name: &str, script: bool) -> i32 {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };
    let alert = NSAlert::new(mtm);
    let title = if name.is_empty() {
        if script {
            label("是否保存新脚本？", "Save new script?")
        } else {
            label("保存新后续操作？", "Save new follow-up action?")
        }
        .to_owned()
    } else {
        let name = name.chars().take(48).collect::<String>();
        if crate::english() {
            format!("Save changes to “{name}”?")
        } else {
            format!("保存对「{name}」的修改？")
        }
    };
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(label(
        "放弃修改后，未保存的内容将丢失。",
        "Unsaved changes will be lost if you discard them.",
    )));
    for text in [
        label("保存", "Save"),
        label("取消", "Cancel"),
        label("放弃修改", "Discard Changes"),
    ] {
        alert.addButtonWithTitle(&NSString::from_str(text));
    }
    let choice = alert.runModal();
    if choice == NSAlertFirstButtonReturn {
        1
    } else if choice == NSAlertThirdButtonReturn {
        2
    } else {
        0
    }
}
pub(crate) fn editor_choice(delete: bool, name: &str) -> i32 {
    if !delete {
        return save(name, false);
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };
    let alert = NSAlert::new(mtm);
    let title = if crate::english() {
        format!("Delete “{name}”?")
    } else {
        format!("删除「{name}」？")
    };
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(label("将同时移除相应的工具栏入口和快捷键。已有 AI 对话会保留。","Its toolbar item and shortcut will also be removed. Existing AI conversations will be kept.")));
    alert.addButtonWithTitle(&NSString::from_str(label("取消", "Cancel")));
    alert
        .addButtonWithTitle(&NSString::from_str(label("删除", "Delete")))
        .setHasDestructiveAction(true);
    i32::from(alert.runModal() == NSAlertSecondButtonReturn)
}
// GPUI 0.3 handles applicationWillTerminate: after AppKit has already
// accepted the quit. Install the missing *vote* before AppKit caches its
// delegate's selectors. Never replace the GPUI delegate or its handlers.
pub(super) fn install_termination_vote() {
    use objc2::{
        ffi,
        runtime::{AnyClass, AnyObject, Imp, Sel},
        sel,
    };
    use objc2_app_kit::NSApplicationTerminateReply as Reply;
    type Vote = extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> Reply;
    extern "C-unwind" fn vote(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> Reply {
        if MainThreadMarker::new().is_some() && DesktopWorkspace::should_terminate() {
            Reply::TerminateNow
        } else {
            Reply::TerminateCancel
        }
    }
    let delegate =
        AnyClass::get(c"GPUIApplicationDelegate").expect("GPUI app delegate not registered");
    // SAFETY: applicationShouldTerminate: returns NSUInteger on 64-bit
    // macOS, with self, selector and NSApplication* as its three arguments.
    // Objective-C IMPs erase the signature; the runtime copies the encoding.
    let installed = unsafe {
        ffi::class_addMethod(
            std::ptr::from_ref(delegate).cast_mut(),
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<Vote, Imp>(vote),
            c"Q@:@".as_ptr(),
        )
    };
    assert!(installed.as_bool(), "GPUI termination hook changed");
}

fn composing() -> bool {
    use objc2::{msg_send, sel};
    let Some(mtm) = MainThreadMarker::new() else {
        return true;
    };
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    app.windows().iter().any(|window| {
        let Some(responder) = window.firstResponder() else {
            return false;
        };
        // SAFETY: AppKit's NSTextInputClient selector takes no arguments
        // and returns BOOL; ordinary responders may not implement it.
        unsafe {
            let available: bool = msg_send![&*responder, respondsToSelector: sel!(hasMarkedText)];
            available && msg_send![&*responder, hasMarkedText]
        }
    })
}

pub(super) fn exit(stage: i32) -> bool {
    if let Some(result) = crate::lifecycle::exit(stage, Some(composing), save) {
        return result;
    }
    if stage == Exit::Queued as i32 {
        super::startup::quit();
        return true;
    }
    let reason = if stage == Exit::Restart as i32 {
        label(
            "未能重启，仍使用当前资料库。",
            "Could not relaunch. The current library remains open.",
        )
    } else {
        return false;
    };
    super::send(super::Request::Feedback(reason.to_owned()));
    false
}
