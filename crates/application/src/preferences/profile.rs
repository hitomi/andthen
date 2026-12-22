//! Machine policy is never read from a library snapshot. A restored catalog
//! must not re-enable observation or remove excluded applications.
use super::{Edit, Effect, Input, PinWheel, Receipt, tools::Tools, valid_bundle};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Language {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-Hans")]
    SimplifiedChinese,
}

impl Language {
    pub fn tag(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::English => "en",
            Self::SimplifiedChinese => "zh-Hans",
        }
    }

    pub fn english(self, system: bool) -> bool {
        match self {
            Self::System => system,
            Self::English => true,
            Self::SimplifiedChinese => false,
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::English, Self::SimplifiedChinese, Self::System]
            .into_iter()
            .find(|v| v.tag() == value)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    language: Language,
    #[serde(default)]
    page: String,
    #[serde(default)]
    recording: Option<crate::recording::output::Folder>,
    #[serde(default)]
    region: Option<crate::capture::region::Region>,
    #[serde(default)]
    tools: Tools,
    input: Input,
    asked: bool,
    acknowledged: bool,
    fold: bool,
    #[serde(default)]
    pin_wheel: PinWheel,
    notifications: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            page: String::new(),
            recording: None,
            region: None,
            tools: Tools::default(),
            input: Input::default(),
            asked: false,
            acknowledged: false,
            fold: true,
            pin_wheel: PinWheel::default(),
            notifications: false,
        }
    }
}

fn read(path: &Path) -> io::Result<Option<Settings>> {
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let metadata = match path.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= LIMIT => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    let bytes = fs::read(path)?;
    if bytes.len() as u64 != metadata.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let settings: Settings = serde_json::from_slice(&bytes)?;
    let i = &settings.input;
    if !settings.tools.valid()
        || i.record && (!settings.acknowledged || !settings.asked)
        || !i
            .ignored_copies
            .iter()
            .chain(&i.ignored_selections)
            .chain(&i.allowed_selections)
            .all(|name| valid_bundle(name))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(settings))
}

struct Disk {
    path: PathBuf,
    saved: Option<Settings>,
}

impl Disk {
    fn replace(&mut self, next: &Settings) -> io::Result<()> {
        let parent = self.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        if !parent.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let data = serde_json::to_vec(next)?;
        if data.len() as u64 > LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }

        let mut private = OpenOptions::new();
        private.write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            private.mode(0o600);
        }
        crate::local::profile::prepare(parent)?;
        let lock = private
            .clone()
            .read(true)
            .create(true)
            .truncate(false)
            .open(parent.join(".settings.lock"))?;
        lock.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        if read(&self.path)? != self.saved {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let tmp = parent.join(format!(".write-{}", Uuid::new_v4()));
        let mut out = private.create_new(true).open(&tmp)?;
        let write = || -> io::Result<()> {
            out.write_all(&data)?;
            out.sync_all()?;
            drop(out);
            fs::rename(&tmp, &self.path)
        };
        if let Err(error) = write() {
            let _ = fs::remove_file(tmp);
            return Err(error);
        }
        self.saved = Some(next.clone());
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

struct State {
    disk: Disk,
    current: Settings,
    failed: bool,
}

/// Lives as long as the workspace, including when no settings panel exists.
pub struct Profile {
    settings: RefCell<State>,
    pub(super) vision: super::recognition::Vision,
    pub(super) signals: super::panel::Signals,
    pub(super) keys: super::hotkeys::Registry,
}
pub(super) struct Snapshot {
    pub(super) receipt: Receipt,
    pub(super) failed: bool,
}

impl Profile {
    /// Read before GPUI and native resources select their startup locale.
    /// No default file is created and a broken profile is never rewritten.
    pub fn launch_language(directory: &Path) -> Language {
        read(&directory.join("settings.json"))
            .ok()
            .flatten()
            .map(|s| s.language)
            .unwrap_or_default()
    }
    pub fn language(&self) -> Language {
        self.settings.borrow().current.language
    }

    pub fn recording_folder(&self) -> io::Result<Option<crate::recording::output::Folder>> {
        let state = self.settings.borrow();
        if state.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(state.current.recording.clone())
    }

    pub fn save_recording_folder(
        &self,
        folder: Option<crate::recording::output::Folder>,
    ) -> io::Result<()> {
        let mut state = self.settings.borrow_mut();
        if state.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut next = state.current.clone();
        if next.recording != folder {
            next.recording = folder;
            state.disk.replace(&next)?;
            state.current = next;
        }
        drop(state);
        self.changed(0);
        Ok(())
    }

    pub fn last_region(&self) -> Option<crate::capture::region::Region> {
        self.settings.borrow().current.region.clone()
    }

    pub fn remember_region(&self, region: crate::capture::region::Region) -> io::Result<()> {
        let mut state = self.settings.borrow_mut();
        if state.failed {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if state.current.region.as_ref() != Some(&region) {
            let mut next = state.current.clone();
            next.region = Some(region);
            state.disk.replace(&next)?;
            state.current = next;
        }
        Ok(())
    }

    pub fn settings_page(&self) -> String {
        self.settings.borrow().current.page.clone()
    }

    // Persist only a completed visit. Never let a navigation write override
    // a failed privacy edit or replace externally changed preferences.
    pub fn remember_page(&self, page: &str) {
        let mut state = self.settings.borrow_mut();
        if state.failed
            || state.current.page == page
            || !page.starts_with("tab.")
            || page.len() > 32
        {
            return;
        }
        let mut next = state.current.clone();
        next.page = page.into();
        if state.disk.replace(&next).is_ok() {
            state.current = next;
        }
    }

    pub fn open(directory: &Path) -> Self {
        let path = directory.join("settings.json");
        let loaded = read(&path);
        let failed = loaded.is_err();
        let saved = loaded.unwrap_or_default();
        let current = saved.clone().unwrap_or_default();
        Self {
            settings: RefCell::new(State {
                disk: Disk { path, saved },
                current,
                failed,
            }),
            vision: Default::default(),
            signals: Default::default(),
            keys: Default::default(),
        }
    }
    pub(crate) fn invalid(&self) -> bool {
        self.settings.borrow().failed
    }

    pub(crate) fn bubbles_enabled(&self) -> bool {
        self.settings.borrow().current.input.bubble
    }
    pub(super) fn hints_enabled(&self) -> bool {
        let state = self.settings.borrow();
        state.current.input.record && state.current.input.copy_hint
    }

    pub(crate) fn allowed(&self, selection: bool, id: &str) -> bool {
        use andthen_core::input::shortcuts::andthen_input_allowed;
        let state = self.settings.borrow();
        let input = &state.current.input;
        if selection {
            andthen_input_allowed(
                input.bubble,
                input.selection_app_mode == super::Mode::Allowlist,
                !id.is_empty(),
                input.ignored_selections.contains(id),
                input.allowed_selections.contains(id),
            )
        } else {
            andthen_input_allowed(
                input.record,
                false,
                !id.is_empty(),
                input.ignored_copies.contains(id),
                false,
            )
        }
    }
    pub fn motion(&self) -> super::tools::Motion {
        self.settings.borrow().current.tools.motion.clone()
    }
    pub fn pin_wheel(&self) -> PinWheel {
        self.settings.borrow().current.pin_wheel
    }
    pub fn capture(&self) -> super::tools::Capture {
        self.settings.borrow().current.tools.capture.clone()
    }
    pub(crate) fn with_capture<T>(&self, read: impl FnOnce(&super::tools::Capture) -> T) -> T {
        read(&self.settings.borrow().current.tools.capture)
    }
    pub fn tools(&self) -> Tools {
        self.settings.borrow().current.tools.clone()
    }
    pub fn panel(&self) -> (Input, bool, bool) {
        let state = self.settings.borrow();
        (
            state.current.input.clone(),
            state.current.fold,
            state.current.notifications,
        )
    }
    pub(super) fn save_tools(&self, tools: Tools) -> io::Result<()> {
        if !tools.valid() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut state = self.settings.borrow_mut();
        if tools == state.current.tools {
            return Ok(());
        }
        let mut next = state.current.clone();
        next.tools = tools;
        state.disk.replace(&next)?;
        state.current = next;
        Ok(())
    }
    pub(crate) fn notifications_enabled(&self) -> bool {
        self.settings.borrow().current.notifications
    }

    pub(crate) fn history_consent(&self) -> bool {
        self.settings.borrow().current.acknowledged
    }

    pub(crate) fn set_history(&self, enabled: bool) -> bool {
        let snapshot = self.edit(Edit {
            tab: if enabled { "consent" } else { "tab.general" }.into(),
            op: "history".into(),
            value: if enabled { "1" } else { "0" }.into(),
            ..Edit::default()
        });
        !snapshot.failed && snapshot.receipt.input.record == enabled
    }

    pub(crate) fn launch(&self) -> (bool, bool) {
        let state = self.settings.borrow();
        (
            state.current.asked || state.failed,
            state.current.input.record,
        )
    }
    pub(crate) fn remember(&self, enable: bool) {
        let mut state = self.settings.borrow_mut();
        let mut next = state.current.clone();
        next.asked = true;
        next.input.record = enable;
        next.acknowledged = enable;
        state.commit(next);
    }
    pub(super) fn edit(&self, edit: Edit) -> Snapshot {
        let mut state = self.settings.borrow_mut();
        let mut next = state.current.clone();
        let flag = edit.value == "1";
        let previous = next.input.clone();
        let authorized = edit.tab == "consent" && edit.op == "history" && flag;
        let notified = edit.tab == "permission" && edit.op == "notificationResult";
        let language = Language::parse(&edit.value);
        let mut result = next.input.edited(edit);
        next.input = result.input;
        if authorized {
            next.asked = true;
            next.acknowledged = true;
            next.input.record = true;
        }
        if notified {
            next.notifications = flag;
        }
        match result.effect {
            Effect::Language => next.language = language.unwrap_or(next.language),
            Effect::Fold => next.fold = flag,
            Effect::Wheel(mode) => next.pin_wheel = mode,
            Effect::DisableNotifications => next.notifications = false,
            _ => (),
        }
        if next != state.current && !state.commit(next) {
            result.effect = Effect::None;
        }
        result.input = state.current.input.clone();
        let snapshot = Snapshot {
            receipt: result,
            failed: state.failed,
        };
        drop(state);
        let input = &snapshot.receipt.input;
        let history = input.record != previous.record
            || input.copy_hint != previous.copy_hint
            || input.ignored_copies != previous.ignored_copies;
        let selection = input.bubble != previous.bubble
            || input.selection_app_mode != previous.selection_app_mode
            || input.ignored_selections != previous.ignored_selections
            || input.allowed_selections != previous.allowed_selections;
        self.changed(u8::from(history) | (u8::from(selection) << 1));
        snapshot
    }
}
impl State {
    fn commit(&mut self, next: Settings) -> bool {
        self.failed = self.disk.replace(&next).is_err();
        if self.failed {
            // Never observe a clipboard or selection after a failed privacy
            // change. Preserve the original file for repair or a later retry.
            self.current.input.record = false;
            self.current.input.bubble = false;
            false
        } else {
            self.current = next;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn edit(tab: &str, op: &str, value: &str) -> Edit {
        Edit {
            tab: tab.into(),
            op: op.into(),
            value: value.into(),
            ..Default::default()
        }
    }

    #[test]
    fn screenshot_double_click_survives_reopen_and_tool_resets() {
        use crate::preferences::tools::DoubleClick;
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let mut old = serde_json::to_value(Settings {
            pin_wheel: PinWheel::Opacity,
            ..Default::default()
        })
        .unwrap();
        old["tools"]["capture"]
            .as_object_mut()
            .unwrap()
            .remove("doubleClick")
            .unwrap();
        let file = root.join("settings.json");
        fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        let profile = Profile::open(&root);
        assert_eq!(profile.capture().double_click, DoubleClick::Copy);
        for mode in DoubleClick::ALL.into_iter().rev() {
            assert_eq!(
                profile.panel_edit("capture.doubleClick", "", mode.tag(), false),
                Some("")
            );
            profile.panel_edit("restoreTools", "", "", true);
            profile.panel_edit("capture.doubleClick", "", "unknown", true);
            let reopened = Profile::open(&root);
            assert_eq!(reopened.capture().double_click, mode);
            assert_eq!(reopened.pin_wheel(), PinWheel::Opacity);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pin_wheel_defaults_to_zoom_and_saves_independently_of_fold() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let mut existing = serde_json::to_value(Settings {
            fold: false,
            language: Language::English,
            ..Default::default()
        })
        .unwrap();
        existing
            .as_object_mut()
            .unwrap()
            .remove("pin_wheel")
            .unwrap();
        let file = root.join("settings.json");
        let bytes = serde_json::to_vec(&existing).unwrap();
        fs::write(&file, &bytes).unwrap();

        let profile = Profile::open(&root);
        assert_eq!(profile.pin_wheel(), PinWheel::Zoom);
        profile.edit(edit("tab.privacy", "pin.wheel", "opacity"));
        assert_eq!(
            profile.panel_edit("pin.wheel", "", "unknown", false),
            Some("")
        );
        assert_eq!(fs::read(&file).unwrap(), bytes);
        for mode in [PinWheel::Opacity, PinWheel::Disabled, PinWheel::Zoom] {
            assert_eq!(
                profile.panel_edit("pin.wheel", "", mode.tag(), false),
                Some("")
            );
            assert_eq!(profile.pin_wheel(), mode);
            let reopened = Profile::open(&root);
            assert_eq!(reopened.pin_wheel(), mode);
            assert!(!reopened.panel().1);
            assert_eq!(reopened.language(), Language::English);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn locale_is_machine_scoped_and_never_overridden_by_a_trial() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let profile = Profile::open(&root);
        assert_eq!(Profile::launch_language(&root), Language::System);
        assert!(!profile.launch().0);
        assert!(!root.exists());
        assert!(
            !profile
                .edit(edit("tab.general", "language", "zh-Hans"))
                .failed
        );
        let mut blocked = edit("tab.general", "language", "en");
        blocked.trial = true;
        profile.edit(blocked);
        profile.edit(edit("tab.general", "language", "unknown"));
        assert_eq!(Profile::launch_language(&root), Language::SimplifiedChinese);
        assert!(!profile.language().english(true));
        profile.edit(edit("tab.general", "language", "system"));
        assert!(Profile::launch_language(&root).english(true));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn consent_is_local_durable_and_cannot_be_granted_by_a_normal_edit() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let profile = Profile::open(&root);
        assert_eq!(profile.launch(), (false, false));
        let result = profile.edit(edit("tab.general", "history", "1"));
        assert_eq!(result.receipt.effect, Effect::AuthorizeHistory);
        assert!(!result.receipt.input.record && !root.exists());
        profile.remember(true);
        profile.edit(edit("tab.general", "hint", "1"));
        profile.edit(edit("tab.general", "list", "allowlist"));
        profile.edit(Edit {
            picked: Some(vec![Some("app.test".into())]),
            id: "allowlist".into(),
            ..edit("tab.general", "add", "")
        });
        let next = Profile::open(&root);
        assert_eq!(next.launch(), (true, true));
        let value = next.edit(Edit::default()).receipt.input;
        assert!(value.copy_hint && value.allowed_selections.contains("app.test"));
        next.edit(edit("tab.general", "history", "0"));
        let stale = profile.edit(edit("tab.general", "bubble", "1"));
        assert!(stale.failed && !stale.receipt.input.record && !stale.receipt.input.bubble);
        assert_eq!(Profile::open(&root).launch(), (true, false));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn blocking_our_application_excludes_explicit_results_from_history() {
        use crate::{
            input::output::{Receipt, Write},
            workspace::Application,
        };
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let app = Application::default();
        let profile = app
            .preferences
            .get_or_init(|| std::rc::Rc::new(Profile::open(&root)));
        profile.remember(true);
        let result = profile.edit(Edit {
            picked: Some(vec![Some("app.test".into())]),
            id: "history".into(),
            ..edit("tab.privacy", "add", "")
        });
        assert!(!result.failed && result.receipt.input.record);
        let copied = app.copy_output("text", |_| Write::Published {
            generation: 3,
            application: Some("app.test".into()),
        });
        assert!(matches!(copied, Receipt::Copied));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_policy_is_not_replaced_or_used_for_observation() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let file = root.join("settings.json");
        fs::write(&file, b"{").unwrap();
        let profile = Profile::open(&root);
        profile.remember(true);
        let snapshot = profile.edit(edit("tab.general", "bubble", "1"));
        assert!(
            snapshot.failed && !snapshot.receipt.input.bubble && !snapshot.receipt.input.record
        );
        assert_eq!(fs::read(file).unwrap(), b"{");
        fs::remove_dir_all(root).unwrap();
    }
}
