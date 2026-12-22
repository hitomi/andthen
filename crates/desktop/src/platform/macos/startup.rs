//! Native locations, directory selection, and startup alerts. The application
//! controls recovery, launch, consent and whether the monitor may resume.
use super::{Choice, DesktopWorkspace, OpenResult, Preferences, Request, send};
use crate::library::label;
use andthen_application::{
    startup::{Failure, Recovery},
    workspace::events::{Event, Native},
};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSModalResponseOK, NSOpenPanel, NSPasteboard,
    NSPasteboardAccessBehavior,
};
use objc2_foundation::{NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString};
use std::rc::Rc;

pub(super) fn preferences() -> Preferences {
    let files = NSFileManager::defaultManager();
    let mut prefs = Preferences::default();
    prefs.folders.support = files
        .URLsForDirectory_inDomains(
            NSSearchPathDirectory::ApplicationSupportDirectory,
            NSSearchPathDomainMask::UserDomainMask,
        )
        .firstObject()
        .and_then(|url| url.to_file_path())
        .unwrap_or_default();
    prefs.folders.temporary = files
        .temporaryDirectory()
        .to_file_path()
        .unwrap_or_default();
    prefs
}

/// Must run before AppKit loads localized resources. Only the argument
/// domain for this process is changed. The durable preference lives in Rust.
pub fn prepare_language() -> bool {
    use andthen_application::preferences::{Language, Profile};
    use objc2_foundation::{
        NSArgumentDomain, NSArray, NSBundle, NSDictionary, NSMutableDictionary, NSUserDefaults,
        ns_string,
    };
    let language = Profile::launch_language(&preferences().folders.settings());
    let defaults = NSUserDefaults::standardUserDefaults();
    // SAFETY: NSString keys and values are valid property-list entries.
    unsafe {
        let scrollbars = NSDictionary::<NSString, objc2::runtime::AnyObject>::from_slices(
            &[ns_string!("AppleShowScrollBars")],
            &[ns_string!("WhenScrolling")],
        );
        defaults.registerDefaults(&scrollbars);
    }
    if language != Language::System {
        // SAFETY: the domain contains only property-list values. Keep
        // every incoming argument and replace one array of NSString.
        unsafe {
            let args = NSMutableDictionary::dictionaryWithDictionary(
                &defaults.volatileDomainForName(NSArgumentDomain),
            );
            let languages = NSArray::from_slice(&[&*NSString::from_str(language.tag())]);
            args.insert(ns_string!("AppleLanguages"), &*languages);
            defaults.removeVolatileDomainForName(NSArgumentDomain);
            defaults.setVolatileDomain_forName(&args, NSArgumentDomain);
        }
    }
    language.english(
        NSBundle::mainBundle()
            .preferredLocalizations()
            .firstObject()
            .is_some_and(|locale| locale.to_string().starts_with("en")),
    )
}
pub(super) fn pick_folder() -> Option<std::path::PathBuf> {
    let panel = NSOpenPanel::openPanel(MainThreadMarker::new()?);
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setCanCreateDirectories(true);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    panel.URL()?.to_file_path()
}

pub(super) fn alert(failure: Failure<'_>) -> OpenResult {
    let Some(mtm) = MainThreadMarker::new() else {
        return OpenResult::Cancel;
    };
    let panel = NSAlert::new(mtm);
    panel.setMessageText(&NSString::from_str(label(
        "无法打开资料库",
        "Could not open library",
    )));
    let mut detail = format!(
        "{}\n{}",
        failure.path.display(),
        failure.detail(crate::english())
    );
    NSApplication::sharedApplication(mtm).activate();
    let Recovery::Retry { previous } = failure.recovery else {
        panel.setInformativeText(&NSString::from_str(&detail));
        panel.runModal();
        return OpenResult::Cancel;
    };
    detail.push_str(label("\n原有文件将保留。可重试、选择已有资料库或选择空文件夹新建。",
        "\nYour files will be preserved. Retry, choose an existing library, or select an empty folder to create one."));
    panel.setInformativeText(&NSString::from_str(&detail));
    for text in [
        label("重试", "Retry"),
        label("选择文件夹…", "Choose Folder…"),
        label("退出", "Quit"),
    ] {
        panel.addButtonWithTitle(&NSString::from_str(text));
    }
    if previous {
        panel.addButtonWithTitle(&NSString::from_str(label(
            "返回上次可用资料库",
            "Use Previous Library",
        )));
    }
    match panel.runModal() - NSAlertFirstButtonReturn {
        0 => OpenResult::Retry,
        1 => OpenResult::ChooseFolder,
        3 if previous => OpenResult::Previous,
        _ => OpenResult::Cancel,
    }
}

pub(super) fn quit() {
    if let Some(mtm) = MainThreadMarker::new() {
        NSApplication::sharedApplication(mtm).terminate(None);
    }
}

pub(super) fn enable(event: Event) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let board = NSPasteboard::generalPasteboard();
    app.receive(event, |effect, _| {
        match effect {
            Native::CheckPaste => {
                return board.accessBehavior() != NSPasteboardAccessBehavior::AlwaysDeny;
            }
            Native::GuidePaste => super::permissions::paste(),
            Native::DeniedNotice => {
                return send(Request::Feedback(
                    label(
                        "剪贴板访问受限。请允许读取后再试。",
                        "Clipboard access is restricted. Allow access and try again.",
                    )
                    .into(),
                ));
            }
            Native::Consent => return send(Request::AskHistory(false)),
            Native::ResumeHistory => {
                let count = board.changeCount() as i64;
                app.clipboard(count).resume(count);
            }
            Native::SettingsFailure => return send(Request::HistoryError),
            _ => return false,
        }
        true
    });
}

pub(super) fn failed() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(label(
        "无法保存剪贴板设置。",
        "Could not save clipboard settings.",
    )));
    alert.runModal();
}

pub(super) fn ask(first: bool, cx: &mut gpui::App) {
    let owner = DesktopWorkspace::application().map(|app| Rc::downgrade(&app));
    crate::onboarding::open(
        first,
        !first && DesktopWorkspace::is_trial(),
        cx,
        move |choice| {
            if first {
                send(Request::History(choice));
            } else if choice == Choice::Enable
                && let Some(expected) = owner.and_then(|weak| weak.upgrade())
                && DesktopWorkspace::application().is_some_and(|live| Rc::ptr_eq(&live, &expected))
            {
                enable(Event::AcceptHistory);
            }
        },
    );
}

/// Only the remaining native stream, codec and event lifetimes need the host.
pub(super) fn service(
    stage: andthen_core::input::shortcuts::workspace::lifecycle::Service,
    denied: bool,
) -> bool {
    use super::{applications, hotkey, permissions};
    use andthen_core::input::shortcuts::workspace::lifecycle::Service::*;
    match stage {
        BindKeys => hotkey::start(),
        ReleaseKeys => hotkey::stop(),
        WatchAccess | UnwatchAccess => permissions::watch(stage == WatchAccess),
        NotifyAnswer => applications::notify(label("AI 回答已完成", "AI response ready")),
        StartInput => return super::observer::start_input(),
        StopInput => super::observer::stop_input(),
        StartClipboard => return super::observer::watch(),
        StopClipboard => super::observer::unwatch(),
        StopPlayback => super::library::closed(),
        CancelEditors => {
            super::freeze::shutdown();
            crate::capture::host::close_editors();
        }
        CheckHistory => {
            return !DesktopWorkspace::history_paused()
                && NSPasteboard::generalPasteboard().accessBehavior()
                    == NSPasteboardAccessBehavior::AlwaysDeny;
        }
        PauseHistory => enable(Event::PauseHistory),
        ReportStartup | RestorePins => return crate::lifecycle::service(stage, denied),
        UnbindActions | Unsubscribe => {}
        // Application-owned tasks are drained before the platform boundary.
        _ => return false,
    }
    true
}
