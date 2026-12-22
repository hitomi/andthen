//! Reuse the application launch state machine and the same consent window.
//! Windows supplies only locations and native file / recovery dialogs.
use super::label;
use crate::library::runtime::Connection;
use andthen_application::{
    preferences::Profile,
    startup::{Catalog, Entry, Failure, OpenResult, Platform, Preferences, Recovery, Runtime},
    workspace::DesktopWorkspace,
};
use gpui::AsyncApp;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};

#[derive(Default)]
struct Launch {
    prompt: Cell<bool>,
    foreground: Cell<bool>,
    browser: RefCell<Option<Connection>>,
}

pub(super) fn language() -> andthen_application::preferences::Language {
    Profile::launch_language(&Launch::default().take_preferences().folders.settings())
}
impl Platform for Launch {
    fn take_preferences(&self) -> Preferences {
        let mut prefs = Preferences::default();
        prefs.folders.support = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_default();
        prefs.folders.temporary = std::env::temp_dir();
        prefs
    }
    fn ask_history(&self) {
        self.prompt.set(true);
    }
    fn pick_folder(&self) -> Option<PathBuf> {
        FileDialog::new().pick_folder()
    }
    fn catalog_error(&self, failure: Failure<'_>) -> OpenResult {
        let detail = format!(
            "{}\n{}",
            failure.path.display(),
            failure.detail(crate::english())
        );
        let dialog = MessageDialog::new()
            .set_title(label("无法打开资料库", "Could not open library"))
            .set_level(MessageLevel::Error);
        let Recovery::Retry { previous } = failure.recovery else {
            dialog.set_description(detail).show();
            return OpenResult::Cancel;
        };
        if previous
            && dialog
                .clone()
                .set_description(format!(
                    "{}\n{}",
                    detail,
                    label(
                        "是否返回上次可用资料库？",
                        "Return to the previous library?"
                    )
                ))
                .set_buttons(MessageButtons::YesNo)
                .show()
                == MessageDialogResult::Yes
        {
            return OpenResult::Previous;
        }
        let help = label(
            "选择「是」重试，「否」选择其他文件夹，或取消并退出。",
            "Choose Yes to retry, No to select another folder or Cancel to quit.",
        );
        match dialog
            .set_description(format!("{detail}\n{help}"))
            .set_buttons(MessageButtons::YesNoCancel)
            .show()
        {
            MessageDialogResult::Yes => OpenResult::Retry,
            MessageDialogResult::No => OpenResult::ChooseFolder,
            _ => OpenResult::Cancel,
        }
    }
    fn connect(&self, catalog: Catalog, profile: Profile) -> bool {
        let Some(app) = Connection::open(catalog, profile, super::workspace::hooks()) else {
            return false;
        };
        self.browser.replace(Some(app));
        true
    }
    fn show_library(&self) {
        self.foreground.set(true);
    }
    fn quit(&self) {
        self.browser.take();
    }
    fn start_services(&self) {
        DesktopWorkspace::start_services();
    }
    fn install_menu(&self) {
        super::tray::install();
        if !super::tray::active() {
            self.foreground.set(true);
            super::workspace::feedback(
                label(
                    "无法显示托盘图标，关闭最后一个窗口将退出。",
                    "Tray unavailable. Closing the last window will quit AndThen.",
                )
                .into(),
            );
        }
    }
    fn recheck_screen(&self, _: Option<&str>) {}
}

pub(super) async fn start(cx: &mut AsyncApp) -> Option<Connection> {
    let launch = Launch::default();
    let mut runtime = Runtime::default();
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let entry = Entry::parse(
        &args
            .iter()
            .map(|s| s.to_str().unwrap_or_default())
            .collect::<Vec<_>>(),
    );
    runtime.start(entry, &launch);
    if launch.prompt.take() {
        let (tx, rx) = async_channel::bounded(1);
        cx.update(|cx| {
            crate::onboarding::open(true, false, cx, move |choice| {
                let _ = tx.try_send(choice);
            })
        });
        runtime.choose(rx.recv().await.ok()?, &launch);
    }
    let browser = launch.browser.take()?;
    cx.update(|cx| {
        cx.on_app_quit(move |_| {
            super::tray::remove();
            runtime.terminate();
            async {}
        })
        .detach();
        if launch.foreground.get() {
            crate::shell::show(super::workspace::section(), true, cx);
        }
    });
    Some(browser)
}

pub(super) fn enable_history(cx: &mut gpui::App) {
    use crate::platform::input::ClipboardSource;
    use andthen_application::workspace::{
        DesktopWorkspace,
        events::{Event, Native},
    };
    use std::rc::Rc;
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let apply = |event, app: &andthen_application::workspace::Application, prompt: &mut bool| {
        app.receive(event, |effect, _| match effect {
            Native::CheckPaste => super::System.sequence().is_ok(),
            Native::Consent => {
                *prompt = true;
                true
            }
            Native::ResumeHistory => {
                let Ok(seq) = super::System.sequence() else {
                    return false;
                };
                app.clipboard(seq.0 as i64).resume(seq.0 as i64);
                true
            }
            Native::SettingsFailure | Native::GuidePaste => {
                MessageDialog::new()
                    .set_title("AndThen")
                    .set_level(MessageLevel::Error)
                    .set_description(label(
                        "无法开启剪贴板记录。",
                        "Could not enable clipboard history.",
                    ))
                    .show();
                false
            }
            _ => false,
        });
    };
    let mut prompt = false;
    apply(Event::EnableHistory, &app, &mut prompt);
    if prompt {
        let expected = Rc::downgrade(&app);
        crate::onboarding::open(false, DesktopWorkspace::is_trial(), cx, move |choice| {
            if choice == andthen_application::startup::Choice::Enable
                && let Some(app) = DesktopWorkspace::application()
                && expected.ptr_eq(&Rc::downgrade(&app))
            {
                apply(Event::AcceptHistory, &app, &mut false);
            }
        });
    }
}

pub(crate) fn movies_directory() -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Videos, SHGetKnownFolderPath},
    };
    let mut raw = std::ptr::null_mut();
    // SAFETY: The shell returns an allocated NUL-terminated UTF-16 path.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_Videos, 0, std::ptr::null_mut(), &mut raw);
        if raw.is_null() {
            return None;
        }
        let path = (result >= 0).then(|| {
            let mut len = 0;
            while *raw.add(len) != 0 {
                len += 1
            }
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
        });
        CoTaskMemFree(raw.cast());
        path
    }
}

pub(crate) async fn recording_picker(
    owner: gpui::AnyWindowHandle,
    cx: &mut AsyncApp,
) -> Option<PathBuf> {
    let dialog = owner
        .update(cx, |_, w, _| rfd::AsyncFileDialog::new().set_parent(w))
        .ok()?;
    dialog
        .pick_folder()
        .await
        .map(|file| file.path().to_owned())
}
