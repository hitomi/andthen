//! Only this controller advances process startup. The platform reports
//! preferences and owns native handles. Answers may arrive after shutdown.
mod catalog;
mod failure;
mod handoff;
use crate::preferences::Profile;
use andthen_core::input::shortcuts::workspace::lifecycle::{
    Launch, LaunchAction, LaunchEvent, Options,
};
pub use catalog::{Catalog, Folders};
pub use failure::{Failure, Recovery};
pub(crate) use handoff::Handoff;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Desktop {
        foreground: bool,
        relaunch: bool,
        wait_for: Option<i32>,
        token: Option<uuid::Uuid>,
    },
    ScriptWorker,
}

impl Entry {
    pub fn parse(args: &[&str]) -> Self {
        if args.first() == Some(&"--andthen-script-worker") {
            return Self::ScriptWorker;
        }
        let wait_for = match args {
            ["--relaunch", pid] | ["--relaunch", pid, _] => {
                pid.parse::<i32>().ok().filter(|p| *p > 1)
            }
            _ => None,
        };
        Self::Desktop {
            foreground: !args.contains(&"--background"),
            relaunch: args.contains(&"--relaunch"),
            wait_for,
            token: wait_for.and_then(|_| args.get(2)?.parse().ok()),
        }
    }
}

#[derive(Default)]
pub struct Preferences {
    pub recheck: bool,
    pub folders: Folders,
    pub pending: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Enable,
    Decline,
    Trial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenResult {
    Retry,
    ChooseFolder,
    Previous,
    Cancel,
}

pub trait Platform {
    fn take_preferences(&self) -> Preferences;
    fn ask_history(&self);
    fn pick_folder(&self) -> Option<PathBuf>;
    fn catalog_error(&self, failure: Failure<'_>) -> OpenResult;
    fn connect(&self, catalog: Catalog, profile: Profile) -> bool;
    fn install_menu(&self);
    fn start_services(&self);
    fn show_library(&self);
    fn recheck_screen(&self, retry: Option<&str>);
    fn quit(&self);
}

#[derive(Default)]
pub struct Runtime {
    launch: Launch,
    requested: bool,
    ready: bool,
    resume: bool,
    folders: Folders,
    profile: Option<Profile>,
    pending: String,
}

impl Runtime {
    pub fn start(&mut self, entry: Entry, platform: &impl Platform) {
        let Entry::Desktop {
            foreground,
            relaunch,
            token,
            ..
        } = entry
        else {
            return;
        };
        if self.requested {
            return;
        }
        self.requested = true;
        let mut prefs = platform.take_preferences();
        let folder = prefs.folders.settings();
        if !folder.is_absolute() || folder.is_symlink() {
            return platform.quit();
        }
        if prefs.folders.previous.is_none() {
            match crate::local::profile::choice(&folder) {
                Ok(previous) => prefs.folders.previous = previous,
                Err(_) => {
                    platform.catalog_error(Failure::settings(&folder));
                    return platform.quit();
                }
            }
        }
        if let Some(token) = token {
            let Ok(request) = Handoff::take(&folder, token) else {
                platform.catalog_error(Failure::settings(&folder));
                return platform.quit();
            };
            prefs.folders.resume = request.trial;
            prefs.recheck = request.retry.is_some();
            prefs.pending = request.retry.unwrap_or_default();
        }
        self.pending = prefs.pending;
        self.folders = prefs.folders;
        self.resume = relaunch && self.folders.resume.is_some();
        let profile = Profile::open(&folder);
        let (asked, history) = profile.launch();
        self.profile = Some(profile);
        let options = Options {
            foreground,
            relaunch,
            recheck: prefs.recheck,
            trial_folder: self.resume,
            asked,
            history,
        };
        let next = self
            .launch
            .transition(LaunchEvent::Start, options, &self.pending);
        self.execute(next, platform);
    }

    pub fn choose(&mut self, choice: Choice, platform: &impl Platform) {
        let event = match choice {
            Choice::Enable => LaunchEvent::Enable,
            Choice::Decline => LaunchEvent::Decline,
            Choice::Trial => LaunchEvent::Trial,
        };
        let next = self.launch.transition(event, Options::default(), "");
        self.execute(next, platform);
    }

    pub fn reopen(&self, platform: &impl Platform) {
        if self.ready {
            platform.show_library()
        }
    }

    pub fn terminate(&mut self) {
        self.ready = false;
        self.requested = true;
        self.launch
            .transition(LaunchEvent::Terminate, Options::default(), "");
    }

    fn execute(&mut self, action: LaunchAction, platform: &impl Platform) {
        match action {
            LaunchAction::Ignore => return,
            LaunchAction::Ask => return platform.ask_history(),
            _ => (),
        }
        let catalog = self
            .folders
            .open(platform, self.launch.temporary, self.resume);
        let Some(catalog) = catalog else {
            return platform.quit();
        };
        let Some(mut profile) = self.profile.take() else {
            return platform.quit();
        };
        if catalog.trial {
            profile = Profile::open(&catalog.library.store().root().join(".profile"));
        } else if matches!(
            action,
            LaunchAction::RememberEnable | LaunchAction::RememberDecline
        ) {
            profile.remember(action == LaunchAction::RememberEnable);
        }
        if !platform.connect(catalog, profile) {
            return platform.quit();
        }
        platform.install_menu();
        platform.start_services();
        self.ready = true;
        if self.launch.foreground {
            platform.show_library()
        }
        if self.launch.recheck {
            platform.recheck_screen(self.launch.retry.then_some(&self.pending));
        }
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};
    struct Fake {
        root: PathBuf,
        prefs: RefCell<Preferences>,
        attempts: RefCell<VecDeque<OpenResult>>,
        log: RefCell<Vec<String>>,
    }
    impl Default for Fake {
        fn default() -> Self {
            let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&root).unwrap();
            Self {
                root,
                prefs: RefCell::default(),
                attempts: RefCell::default(),
                log: RefCell::default(),
            }
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    impl Fake {
        fn record(&self, value: impl Into<String>) {
            self.log.borrow_mut().push(value.into());
        }
    }
    impl Platform for Fake {
        fn take_preferences(&self) -> Preferences {
            self.record("read");
            let mut prefs = self.prefs.take();
            prefs.folders.support = self.root.clone();
            prefs.folders.temporary = self.root.clone();
            prefs
        }
        fn ask_history(&self) {
            self.record("ask")
        }
        fn pick_folder(&self) -> Option<PathBuf> {
            self.record("choose");
            // The original volume becomes available while the picker is open.
            drop(crate::local::Library::open(&self.root.join("previous")).unwrap());
            Some(self.root.join("offline"))
        }
        fn catalog_error(&self, failure: Failure<'_>) -> OpenResult {
            self.record("error");
            let result = self
                .attempts
                .borrow_mut()
                .pop_front()
                .unwrap_or(OpenResult::Cancel);
            if result == OpenResult::Previous {
                assert_eq!(failure.recovery, Recovery::Retry { previous: true });
            }
            result
        }
        fn connect(&self, catalog: Catalog, profile: Profile) -> bool {
            assert!(catalog.library.store().check().is_ok());
            if profile.launch().0 {
                self.record(format!("remember {}", profile.launch().1));
            }
            self.record(if catalog.trial { "trial" } else { "regular" });
            true
        }
        fn install_menu(&self) {
            self.record("menu")
        }
        fn start_services(&self) {
            self.record("services")
        }
        fn show_library(&self) {
            self.record("library")
        }
        fn recheck_screen(&self, retry: Option<&str>) {
            self.record(format!("permission {}", retry.unwrap_or("-")))
        }
        fn quit(&self) {
            self.record("quit")
        }
    }
    #[test]
    fn foreign_files_block_automatic_library_creation() {
        let system = Fake::default();
        let selected = system.root.join("AndThen Content 6");
        std::fs::create_dir(&selected).unwrap();
        std::fs::write(selected.join(".foreign"), b"x").unwrap();
        let mut app = Runtime::default();
        app.start(Entry::parse(&[]), &system);
        app.choose(Choice::Decline, &system);
        assert!(system.log.borrow().iter().any(|s| s == "error"));
        assert_eq!(std::fs::read_dir(selected).unwrap().count(), 1);
    }

    #[test]
    fn new_workspace_is_isolated_from_prior_library_and_selection() {
        let system = Fake::default();
        let old = system.root.join("AndThen Content 5");
        let profile = system.root.join("AndThen Content 5 Settings");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&profile).unwrap();
        let sentinel = old.join("AndThen.sqlite");
        std::fs::write(&sentinel, b"untouched").unwrap();
        std::fs::write(profile.join("SelectedLibrary"), old.to_str().unwrap()).unwrap();
        let mut app = Runtime::default();
        app.start(Entry::parse(&[]), &system);
        app.choose(Choice::Decline, &system);
        let selected = system.root.join("AndThen Content 6");
        assert!(selected.join("AndThen.sqlite").is_file());
        assert_eq!(
            crate::local::profile::choice(&system.root.join("AndThen Content 6 Settings")).unwrap(),
            Some(selected)
        );
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"untouched");
        assert_eq!(std::fs::read_dir(old).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(profile).unwrap().count(), 1);
    }

    #[test]
    fn trial_does_not_modify_real_settings_and_only_opens_once() {
        let system = Fake::default();
        let mut app = Runtime::default();
        app.start(Entry::parse(&[]), &system);
        app.reopen(&system);
        app.start(Entry::parse(&[]), &system);
        app.choose(Choice::Trial, &system);
        app.choose(Choice::Enable, &system);
        assert_eq!(
            *system.log.borrow(),
            ["read", "ask", "trial", "menu", "services", "library"]
        );
    }

    #[test]
    fn invalid_library_can_retry_choose_or_return_before_starting_services() {
        let system = Fake::default();
        let previous = system.root.join("previous");
        system.prefs.borrow_mut().folders.previous = Some(previous);
        system.attempts.replace(
            [
                OpenResult::Retry,
                OpenResult::ChooseFolder,
                OpenResult::Previous,
            ]
            .into(),
        );
        let mut app = Runtime::default();
        app.start(Entry::parse(&[]), &system);
        app.choose(Choice::Decline, &system);
        assert_eq!(
            *system.log.borrow(),
            [
                "read",
                "ask",
                "error",
                "error",
                "choose",
                "error",
                "remember false",
                "regular",
                "menu",
                "services",
                "library"
            ]
        );
    }

    #[test]
    fn background_relaunch_resumes_trial_and_only_replays_screen_commands() {
        let system = Fake::default();
        system.prefs.replace(Preferences {
            recheck: true,
            folders: Folders {
                resume: Some({
                    let path = system.root.join(format!(
                        "{}{}",
                        catalog::TRIAL,
                        uuid::Uuid::new_v4().to_string().to_ascii_uppercase()
                    ));
                    drop(crate::local::Library::open(&path).unwrap());
                    path
                }),
                ..Default::default()
            },
            pending: "copy".into(),
        });
        let mut app = Runtime::default();
        app.start(Entry::parse(&["--background", "--relaunch"]), &system);
        app.reopen(&system);
        assert_eq!(
            *system.log.borrow(),
            [
                "read",
                "trial",
                "menu",
                "services",
                "permission -",
                "library"
            ]
        );
    }

    #[test]
    fn no_open_after_cancel_or_shutdown_and_no_settings_access_in_worker_mode() {
        let system = Fake::default();
        let mut app = Runtime::default();
        app.start(Entry::parse(&["--andthen-script-worker"]), &system);
        app.start(Entry::parse(&[]), &system);
        app.terminate();
        app.choose(Choice::Enable, &system);
        app.reopen(&system);
        assert_eq!(*system.log.borrow(), ["read", "ask"]);
        system.prefs.borrow_mut().folders.previous = Some(system.root.join("offline"));
        system.attempts.replace([OpenResult::Cancel].into());
        Runtime::default().start(Entry::parse(&["--background"]), &system);
        assert_eq!(
            *system.log.borrow(),
            ["read", "ask", "read", "error", "quit"]
        );
        assert_eq!(
            Entry::parse(&["--relaunch", "55"]),
            Entry::Desktop {
                foreground: true,
                relaunch: true,
                wait_for: Some(55),
                token: None
            }
        );
    }
}
