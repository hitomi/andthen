//! The registered bindings are distinct from the persistent choices. Acquire
//! the complete replacement before committing, and keep failed reservations
//! assigned so that restart cannot unexpectedly hand one to another action.
#[cfg(not(windows))]
mod macos;
#[cfg(windows)]
pub mod windows;
use super::{
    Profile,
    tools::{Command, Shortcut, Shortcuts, Updated},
};
use andthen_core::input::shortcuts::{Binding, andthen_shortcut_binding};
#[cfg(not(windows))]
use macos::{CYCLE_KEY, defaults};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};
#[cfg(windows)]
use windows::{CYCLE_KEY, defaults};

pub const GLOBALS: &[(&str, &str)] = &[
    ("截图", "Capture"),
    ("专用复制", "Special Copy"),
    ("剪贴板快览", "Clipboard Quick Look"),
    ("快速粘贴", "Quick Paste"),
    ("截取上次区域", "Capture Previous Region"),
    ("贴出当前剪贴板", "Pin Current Clipboard"),
    ("显示或隐藏全部贴窗", "Show or Hide All Pins"),
    #[cfg(windows)]
    ("资料库", "Show Library"),
    #[cfg(windows)]
    (windows::QR_OR_PIN, "Clipboard QR or Pin"),
    ("录屏", "Record Screen"),
    ("开始或停止录制", "Start or Stop Recording"),
    ("录屏快速截图", "Recording Snapshot"),
];
pub const CYCLE: &str = "循环选择";
const SCOPED: [&str; 2] = ["开始或停止录制", "录屏快速截图"];
fn global(id: &str) -> bool {
    id == CYCLE || GLOBALS.iter().any(|(key, _)| *key == id)
}
pub fn name(id: &str, en: bool) -> &str {
    if !en {
        return if global(id) { id } else { "后续操作" };
    }
    if id == CYCLE {
        return "Cycle and Paste";
    }
    GLOBALS
        .iter()
        .find_map(|(key, title)| (*key == id).then_some(*title))
        .unwrap_or("Follow-up action")
}
pub type Native = fn(u32, Shortcut, bool) -> bool;
#[derive(Clone, Copy)]
struct Registration {
    key: Shortcut,
    token: u32,
}
enum Capture {
    Cancel,
    Traverse,
    Clear,
    Set,
}

pub struct Row {
    pub value: String,
    pub issue: String,
}
#[derive(Default)]
pub struct View {
    pub can_retry: bool,
    pub cycle: bool,
    pub previous: String,
    pub listening: String,
    pub issue: String,
    pub rows: BTreeMap<String, Row>,
}
#[derive(Default)]
struct State {
    port: Option<Native>,
    english: bool,
    recording: bool,
    serial: u32,
    pressed: BTreeSet<u32>,
    active: BTreeMap<String, Registration>,
    follow: Option<BTreeSet<String>>,
    issues: BTreeMap<String, String>,
    listening: String,
    cancelled: bool,
    rebound: bool,
}

impl State {
    fn recognizes(&self, id: &str) -> bool {
        global(id) || self.follow.as_ref().is_some_and(|items| items.contains(id))
    }
    fn in_scope(&self, id: &str) -> bool {
        self.recognizes(id) && (self.recording || !SCOPED.contains(&id))
    }
    // A rejected edit may have left the original binding active. Retry only
    // saved bindings that actually failed to acquire a native registration.
    fn can_retry(&self, id: &str, key: Shortcut) -> bool {
        self.port.is_some()
            && self.issues.contains_key(id)
            && !self.active.contains_key(id)
            && self.in_scope(id)
            && key.valid()
    }
    fn handler_failed(&self) -> bool {
        self.port.is_none() && self.issues.contains_key("")
    }
    fn unregister(&mut self, registration: Registration) {
        self.pressed.remove(&registration.token);
        if let Some(port) = self.port {
            port(registration.token, registration.key, false);
        }
    }
    fn release(&mut self, id: &str) {
        if let Some(old) = self.active.remove(id) {
            self.rebound = true;
            self.cancelled |= id == CYCLE;
            self.unregister(old);
        }
    }
    fn acquire(&mut self, key: Shortcut) -> Option<Registration> {
        self.serial = self.serial.checked_add(1)?;
        self.port?(self.serial, key, true).then_some(Registration {
            key,
            token: self.serial,
        })
    }
    fn reserved(&self, key: Shortcut) -> String {
        let k = key.title(self.english);
        if self.english {
            format!("Cannot register {k}. Check system and other app shortcuts.")
        } else {
            format!("无法注册 {k}，请检查系统和其他应用的快捷键。")
        }
    }
    fn install(
        &mut self,
        id: &str,
        key: Shortcut,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let action = andthen_shortcut_binding(
            key.valid(),
            self.active.get(id).is_some_and(|r| r.key == key),
            self.active.values().any(|r| r.key == key),
            SCOPED.contains(&id),
            self.recording,
        );
        match action {
            Binding::Invalid => {
                return Err(if cfg!(windows) {
                    if self.english {
                        "Use Ctrl or Alt with a letter or number. Avoid editing shortcuts."
                    } else {
                        "请用 Ctrl 或 Alt 搭配字母或数字，并避开常用编辑键。"
                    }
                } else if self.english {
                    "Include ⌘, ⌥ or ⌃ and avoid standard editing shortcuts."
                } else {
                    "请包含 ⌘、⌥ 或 ⌃，并避开常用编辑键。"
                }
                .into());
            }
            Binding::Conflict => {
                return Err(if self.english {
                    "This shortcut is already in use."
                } else {
                    "此快捷键已绑定其他操作。"
                }
                .into());
            }
            Binding::Reuse => return commit(),
            _ => (),
        }
        let reg = self.acquire(key).ok_or_else(|| self.reserved(key))?;
        let outcome = commit();
        if outcome.is_err() || matches!(action, Binding::Probe) {
            self.unregister(reg);
        } else {
            self.release(id);
            self.active.insert(id.into(), reg);
            self.rebound = true;
        }
        outcome
    }
    fn report(&mut self, id: &str, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.issues.remove(id);
            }
            Err(error) => {
                self.issues.insert(id.into(), error);
            }
        }
    }
    fn enable(&mut self, id: &str, key: Shortcut) {
        let outcome = self.install(id, key, || Ok(()));
        self.report(id, outcome);
    }
    fn start(&mut self, profile: &Profile, en: bool, port: Native, status: i32) {
        if self.port.is_some() {
            return;
        }
        self.issues.clear();
        self.english = en;
        if status != 0 {
            self.issues.insert(
                String::new(),
                if en {
                    format!("Cannot install the shortcut handler ({status})")
                } else {
                    format!("不能安装快捷键处理器（{status}）")
                },
            );
            return;
        }
        self.port = Some(port);
        let assigned = profile.tools().shortcuts.assigned.unwrap_or_else(defaults);
        for (id, key) in assigned {
            if self.in_scope(&id) {
                self.enable(&id, key);
            }
        }
    }
    fn stop(&mut self) {
        for (id, key) in std::mem::take(&mut self.active) {
            self.rebound = true;
            self.cancelled |= id == CYCLE;
            self.unregister(key);
        }
        self.pressed.clear();
        self.issues.clear();
        self.listening.clear();
        self.port = None;
    }
    fn scoped(&mut self, profile: &Profile, enabled: bool) -> String {
        if self.recording == enabled {
            return String::new();
        }
        self.recording = enabled;
        let assigned = profile.tools().shortcuts.assigned.unwrap_or_default();
        let mut failures = vec![];
        for id in SCOPED {
            if enabled
                && self.port.is_some()
                && let Some(key) = assigned.get(id)
            {
                self.enable(id, *key);
                if let Some(issue) = self.issues.get(id) {
                    failures.push(format!("{}: {issue}", name(id, self.english)));
                }
            } else {
                self.release(id);
            }
        }
        failures.join("\n")
    }
    fn save_error(&self) -> String {
        if self.english {
            "Unable to save shortcuts."
        } else {
            "无法保存快捷键。"
        }
        .into()
    }
    fn assign(&mut self, profile: &Profile, id: &str, key: Option<Shortcut>, remember: bool) {
        if self.port.is_none() || !self.recognizes(id) {
            return;
        }
        let en = self.english;
        let failure = self.save_error();
        let commit = || match profile.configure(Command::Register {
            defaults: defaults(),
            id: id.into(),
            key,
            remember,
        }) {
            Ok(Updated::Keys(_)) => Ok(()),
            Ok(Updated::Conflict { conflict }) => {
                let owner = name(&conflict, en);
                Err(if en {
                    format!("Already assigned to “{owner}”. Clear it first.")
                } else {
                    format!("已分配给「{owner}」，请先清除原绑定。")
                })
            }
            _ => Err(failure),
        };
        let outcome = if let Some(key) = key {
            self.install(id, key, commit)
        } else {
            let outcome = commit();
            if outcome.is_ok() {
                self.release(id);
            }
            outcome
        };
        if outcome.is_ok() {
            self.issues.remove("");
        }
        self.report(id, outcome);
    }
    fn reset(&mut self, profile: &Profile) {
        if self.port.is_none() {
            return;
        }
        let mut next = BTreeMap::new();
        let mut staged = vec![];
        let outcome = (|| {
            for (id, key) in defaults() {
                let registration =
                    if let Some(existing) = self.active.values().find(|r| r.key == key) {
                        *existing
                    } else {
                        let acquired = self.acquire(key).ok_or_else(|| self.reserved(key))?;
                        staged.push(acquired);
                        acquired
                    };
                next.insert(id, registration);
            }
            profile
                .configure(Command::ResetKeys)
                .map_err(|_| self.save_error())?;
            Ok(())
        })();
        if outcome.is_err() {
            for reg in staged {
                self.unregister(reg);
            }
            self.report("", outcome);
            return;
        }
        self.rebound = true;
        for (id, reg) in std::mem::replace(&mut self.active, next) {
            self.rebound = true;
            self.cancelled |= id == CYCLE;
            if !self.active.values().any(|new| new.token == reg.token) {
                self.unregister(reg);
            }
        }
        self.issues.clear();
    }
    fn follow(&mut self, profile: &Profile, new: BTreeSet<String>) {
        let old = self.follow.replace(new);
        if let Some(current) = &self.follow
            && !current.contains(&self.listening)
            && !global(&self.listening)
        {
            self.listening.clear();
        }
        let Some(old) = old else {
            return;
        };
        let removed = old
            .difference(self.follow.as_ref().unwrap())
            .cloned()
            .collect::<Vec<_>>();
        if removed.is_empty() || self.port.is_none() {
            return;
        }
        for id in &removed {
            self.release(id);
            self.issues.remove(id);
        }
        if profile.configure(Command::Prune { removed }).is_err() {
            self.issues.insert(String::new(), self.save_error());
        }
    }
    fn event(&mut self, index: u32, down: bool, flags: Option<u32>) -> Option<(String, Shortcut)> {
        if !down {
            self.pressed.remove(&index);
            return None;
        }
        let (id, reg) = self.active.iter().find(|(_, reg)| reg.token == index)?;
        if !self.pressed.insert(index)
            || !reg.key.matches(flags)
            || self.active.values().any(|r| {
                r.token != index && r.key.code == reg.key.code && self.pressed.contains(&r.token)
            })
        {
            return None;
        }
        Some((id.clone(), reg.key))
    }
    fn capture(&mut self, profile: &Profile, key: Shortcut) -> bool {
        let id = std::mem::take(&mut self.listening);
        if id.is_empty() {
            return false;
        }
        match key.capture() {
            Capture::Cancel => (),
            Capture::Traverse => return false,
            Capture::Clear => self.assign(profile, &id, None, false),
            Capture::Set => self.assign(profile, &id, Some(key), false),
        }
        true
    }
    fn view(&self, saved: Shortcuts, en: bool) -> View {
        let assigned = saved.assigned.unwrap_or_else(defaults);
        let mut view = View {
            can_retry: self.handler_failed()
                || assigned.iter().any(|(id, key)| self.can_retry(id, *key)),
            listening: self.listening.clone(),
            issue: self.issues.get("").cloned().unwrap_or_default(),
            previous: saved.cycle.map(|k| k.title(en)).unwrap_or_default(),
            cycle: self.active.contains_key(CYCLE),
            ..Default::default()
        };
        for id in assigned.keys().chain(self.issues.keys()) {
            let value = assigned
                .get(id)
                .filter(|k| k.valid())
                .map(|key| {
                    let title = key.title(en);
                    if self.active.get(id).is_some_and(|r| r.key == *key)
                        || (!self.recording && SCOPED.contains(&id.as_str()))
                    {
                        title
                    } else if en {
                        format!("{title} inactive")
                    } else {
                        format!("{title} 未启用")
                    }
                })
                .unwrap_or_default();
            view.rows.insert(
                id.clone(),
                Row {
                    value,
                    issue: self.issues.get(id).cloned().unwrap_or_default(),
                },
            );
        }
        view
    }
}

pub(super) struct Registry(RefCell<Option<State>>);
impl Default for Registry {
    fn default() -> Self {
        Self(RefCell::new(Some(State::default())))
    }
}
impl Profile {
    /// Take the state out before any native lease operations. Reentrant calls
    /// cannot observe a partial reset or cause a RefCell borrow panic.
    fn update_keys<T: Default>(&self, op: impl FnOnce(&mut State) -> T) -> T {
        let Some(mut state) = self.keys.0.borrow_mut().take() else {
            return T::default();
        };
        let result = op(&mut state);
        let flags = (u8::from(std::mem::take(&mut state.rebound)) << 2)
            | if std::mem::take(&mut state.cancelled) {
                8
            } else {
                0
            };
        self.keys.0.replace(Some(state));
        self.changed(flags);
        result
    }
    pub(crate) fn hotkey_issues(&self) -> bool {
        self.keys
            .0
            .borrow()
            .as_ref()
            .is_none_or(|s| !s.issues.is_empty())
    }
    pub fn start_hotkeys(&self, en: bool, port: Native, status: i32) {
        self.update_keys(|s| s.start(self, en, port, status));
    }
    pub fn recording_scope(&self, enabled: bool) -> String {
        if self
            .keys
            .0
            .borrow()
            .as_ref()
            .is_none_or(|s| s.recording == enabled)
        {
            return String::new();
        }
        self.update_keys(|s| s.scoped(self, enabled))
    }

    pub fn stop_hotkeys(&self) {
        self.update_keys(State::stop);
    }
    pub fn listen_shortcut(&self, id: &str) -> bool {
        self.update_keys(|s| {
            s.listening.clear();
            if s.port.is_none() || !s.recognizes(id) {
                return false;
            }
            s.listening = id.into();
            true
        })
    }
    pub fn listening(&self) -> bool {
        self.keys
            .0
            .borrow()
            .as_ref()
            .is_some_and(|s| !s.listening.is_empty())
    }
    pub fn cancel_shortcut(&self) {
        if self.listening() {
            self.update_keys(|s| s.listening.clear());
        }
    }
    pub fn record_shortcut(&self, key: Shortcut) -> bool {
        self.listening() && self.update_keys(|state| state.capture(self, key))
    }
    /// Registered keys bypass normal keyDown. Apply the same recorder priority
    /// and release suppression as for a key that reaches the settings window.
    pub fn registered_key(
        &self,
        token: u32,
        down: bool,
        flags: Option<u32>,
    ) -> Option<(String, Shortcut)> {
        let result = self
            .keys
            .0
            .borrow_mut()
            .as_mut()?
            .event(token, down, flags)?;
        (!self.record_shortcut(result.1)).then_some(result)
    }
    pub(crate) fn follow_bindings(&self, ids: BTreeSet<String>) {
        if self
            .keys
            .0
            .borrow()
            .as_ref()
            .is_some_and(|s| s.follow.as_ref() == Some(&ids))
        {
            // Names and order can change while the enabled identities stay put.
            self.changed(0);
            return;
        }
        self.update_keys(|s| s.follow(self, ids));
    }
    pub fn hotkeys(&self, en: bool) -> View {
        self.keys
            .0
            .borrow()
            .as_ref()
            .map(|s| s.view(self.tools().shortcuts, en))
            .unwrap_or_default()
    }
    pub fn binding(&self, id: &str) -> Option<Shortcut> {
        Some(self.keys.0.borrow().as_ref()?.active.get(id)?.key)
    }
    pub fn recording_keys(&self, en: bool) -> (String, String) {
        let [toggle, snapshot] = SCOPED.map(|id| self.key_title(id, en));
        (toggle, snapshot)
    }
    pub fn key_title(&self, id: &str, en: bool) -> String {
        self.binding(id).map(|k| k.title(en)).unwrap_or_default()
    }
    pub(super) fn retry_hotkeys(&self, en: bool) {
        if !self.hotkeys(en).can_retry {
            return;
        }
        let handler_failed = self
            .keys
            .0
            .borrow()
            .as_ref()
            .is_some_and(State::handler_failed);
        if handler_failed {
            // Installing the handler calls start_hotkeys synchronously. Do
            // not hold the registry across that callback.
            crate::workspace::DesktopWorkspace::retry_shortcut_handler(self);
        } else {
            self.update_keys(|state| {
                let assigned = self.tools().shortcuts.assigned.unwrap_or_else(defaults);
                for (id, key) in assigned {
                    if state.can_retry(&id, key) {
                        state.enable(&id, key);
                    }
                }
            });
        }
        let message = match (self.hotkeys(en).can_retry, en) {
            (true, false) => "仍有快捷键未能注册，请检查系统和其他应用的快捷键。",
            (true, true) => {
                "Some shortcuts are still unavailable. Check system and other app shortcuts."
            }
            (false, false) => "快捷键已成功注册。",
            (false, true) => "Shortcuts registered successfully.",
        };
        self.notice_change(message.into());
    }
    pub(super) fn edit_hotkeys(&self, op: &str, enabled: bool) {
        self.update_keys(|state| {
            if op == "cycle" {
                let key = enabled.then(|| self.tools().shortcuts.cycle.unwrap_or(CYCLE_KEY));
                state.assign(self, CYCLE, key, !enabled);
                return;
            }
            state.reset(self);
        });
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use uuid::Uuid;
    thread_local! {
        static GRANTED:RefCell<BTreeMap<u32,Shortcut>>=const { RefCell::new(BTreeMap::new()) };
        static BLOCK:std::cell::Cell<Option<Shortcut>>=const { std::cell::Cell::new(None) };
    }
    fn lease(token: u32, key: Shortcut, take: bool) -> bool {
        GRANTED.with_borrow_mut(|map| {
            if take {
                if BLOCK.get() == Some(key) || map.values().any(|k| *k == key) {
                    return false;
                }
                map.insert(token, key).is_none()
            } else {
                map.remove(&token) == Some(key)
            }
        })
    }
    fn fresh() -> (Profile, std::path::PathBuf) {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let profile = Profile::open(&root);
        profile.update_keys(|s| s.start(&profile, true, lease, 0));
        assert_eq!(GRANTED.with_borrow(BTreeMap::len), 4);
        (profile, root)
    }
    #[test]
    fn retry_acquires_only_failed_bindings_without_releasing_held_shortcuts() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let profile = Profile::open(&root);
        let capture = defaults()["截图"];
        BLOCK.set(Some(capture));
        profile.start_hotkeys(true, lease, 0);
        let existing = GRANTED.with_borrow(Clone::clone);
        assert_eq!(existing.len(), 3);
        let held = profile.keys.0.borrow().as_ref().unwrap().active["专用复制"].token;
        assert!(profile.registered_key(held, true, None).is_some());
        let retry = || assert_eq!(profile.panel_edit("retryKeys", "", "", true), Some(""));
        assert!(profile.hotkeys(true).can_retry);
        retry();
        assert!(!profile.hotkeys(true).rows["截图"].issue.is_empty());
        assert!(profile.notice().contains("still unavailable"));
        assert_eq!(existing, GRANTED.with_borrow(Clone::clone));
        BLOCK.set(None);
        retry();
        let view = profile.hotkeys(true);
        assert!(!view.can_retry && view.rows["截图"].issue.is_empty());
        assert_eq!(profile.binding("截图"), Some(capture));
        assert!(profile.notice().contains("successfully"));
        assert!(!profile.hotkey_issues());
        assert!(profile.registered_key(held, true, None).is_none());
        let all = GRANTED.with_borrow(Clone::clone);
        assert_eq!(all.len(), 4);
        assert!(existing.iter().all(|(id, key)| all.get(id) == Some(key)));
        retry();
        assert_eq!(all, GRANTED.with_borrow(Clone::clone));
        assert!(!root.join("settings.json").exists());
        profile.stop_hotkeys();
    }

    #[test]
    fn retry_obeys_follow_up_and_recording_scope_and_ignores_rejected_edits() {
        let (profile, root) = fresh();
        let action = format!("script.{}", Uuid::new_v4());
        profile.follow_bindings([action.clone()].into());
        let scoped = Shortcut {
            code: 15,
            ..CYCLE_KEY
        };
        profile.update_keys(|s| {
            s.assign(&profile, &action, Some(CYCLE_KEY), false);
            s.assign(&profile, SCOPED[0], Some(scoped), false);
        });
        profile.stop_hotkeys();
        let saved = std::fs::read(root.join("settings.json")).unwrap();
        BLOCK.set(Some(CYCLE_KEY));
        profile.start_hotkeys(true, lease, 0);
        assert!(profile.hotkeys(true).can_retry);
        BLOCK.set(None);
        profile.panel_edit("retryKeys", "", "", true);
        assert_eq!(profile.binding(&action), Some(CYCLE_KEY));
        assert!(profile.binding(SCOPED[0]).is_none());
        assert!(!profile.hotkeys(true).can_retry);
        BLOCK.set(Some(scoped));
        assert!(!profile.recording_scope(true).is_empty());
        assert!(profile.hotkeys(true).can_retry);
        profile.recording_scope(false);
        BLOCK.set(None);
        profile.panel_edit("retryKeys", "", "", true);
        assert!(profile.binding(SCOPED[0]).is_none());
        assert!(!profile.hotkeys(true).can_retry);
        BLOCK.set(Some(scoped));
        profile.recording_scope(true);
        BLOCK.set(None);
        profile.panel_edit("retryKeys", "", "", true);
        assert_eq!(profile.binding(SCOPED[0]), Some(scoped));
        profile.recording_scope(false);
        assert!(profile.listen_shortcut("截图"));
        assert!(profile.record_shortcut(CYCLE_KEY));
        let view = profile.hotkeys(true);
        assert!(!view.rows["截图"].issue.is_empty() && !view.can_retry);
        assert_eq!(profile.binding("截图"), Some(defaults()["截图"]));
        assert_eq!(std::fs::read(root.join("settings.json")).unwrap(), saved);
        profile.stop_hotkeys();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scoped_probe_release_reset_rollback_and_persistence_conflict() {
        let (profile, root) = fresh();
        let custom = Shortcut {
            code: 15,
            ..CYCLE_KEY
        };
        profile.update_keys(|s| {
            s.assign(&profile, SCOPED[0], Some(custom), false);
            assert_eq!(s.active.len(), 4);
            assert_eq!(GRANTED.with_borrow(BTreeMap::len), 4);
            s.assign(&profile, "录屏", Some(custom), false);
            assert!(s.issues.contains_key("录屏"));
            assert!(s.scoped(&profile, true).is_empty());
            let current = s.active[SCOPED[0]].token;
            assert!(s.event(current, true, None).is_some());
            assert!(s.scoped(&profile, true).is_empty());
            assert!(s.event(current, true, None).is_none());
            s.scoped(&profile, false);
            assert!(!s.active.contains_key(SCOPED[0]));
            let old = defaults()["截图"];
            s.assign(&profile, "截图", Some(CYCLE_KEY), false);
            BLOCK.set(Some(old));
            s.reset(&profile);
            assert!(s.issues.contains_key(""));
            assert_eq!(s.active["截图"].key, CYCLE_KEY);
            BLOCK.set(None);
            s.reset(&profile);
            assert_eq!(s.active["截图"].key, old);
            assert!(s.issues.is_empty());
            // Another process changed the file after this profile opened.
            Profile::open(&root).remember(true);
            s.assign(&profile, "截图", Some(custom), false);
            assert_eq!(s.active["截图"].key, old);
            assert!(s.issues.contains_key("截图"));
            assert_eq!(GRANTED.with_borrow(BTreeMap::len), 4);
            s.stop();
        });
        assert!(GRANTED.with_borrow(BTreeMap::is_empty));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn active_recorder_consumes_registered_keys_and_invalidates_old_tokens() {
        let (profile, root) = fresh();
        let old = profile.keys.0.borrow().as_ref().unwrap().active["截图"].token;
        let current = defaults()["截图"];
        assert!(profile.listen_shortcut("专用复制"));
        assert!(profile.registered_key(old, true, None).is_none());
        assert!(!profile.listening());
        assert!(!profile.hotkeys(true).rows["专用复制"].issue.is_empty());
        assert!(profile.registered_key(old, true, None).is_none());
        assert!(profile.registered_key(old, false, None).is_none());
        assert_eq!(
            profile.registered_key(old, true, None),
            Some(("截图".to_owned(), current))
        );
        profile.registered_key(old, false, None);
        assert!(profile.listen_shortcut("截图"));
        profile.cancel_shortcut();
        assert!(!profile.record_shortcut(CYCLE_KEY));
        assert_eq!(profile.binding("截图"), Some(current));
        assert!(profile.listen_shortcut("截图"));
        assert!(profile.record_shortcut(CYCLE_KEY));
        assert!(profile.registered_key(old, true, None).is_none());
        let saved = profile.key_title("截图", true);
        profile.stop_hotkeys();
        assert!(GRANTED.with_borrow(BTreeMap::is_empty));
        let restored = Profile::open(&root);
        restored.start_hotkeys(true, lease, 0);
        assert_eq!(restored.key_title("截图", true), saved);
        assert_eq!(saved, "⌥V");
        restored.stop_hotkeys();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn registered_shortcuts_record_once_and_held_keys_do_not_cross_activate() {
        let (profile, root) = fresh();
        profile.panel_edit("cycle", "", "1", true);
        profile.update_keys(|s| {
            let paste = s.active["快速粘贴"].token;
            let cycle = s.active[CYCLE].token;
            assert!(s.event(paste, true, None).is_some());
            assert!(s.event(cycle, true, None).is_none());
            s.event(cycle, false, None);
            s.event(paste, false, None);
            assert!(s.event(cycle, true, None).is_some());
            s.listening = "截图".into();
            assert!(s.capture(&profile, CYCLE_KEY));
            assert!(s.issues.contains_key("截图"));
            assert!(s.listening.is_empty());
            assert!(!s.capture(&profile, CYCLE_KEY));
        });
        profile.panel_edit("cycle", "", "0", true);
        assert!(profile.binding(CYCLE).is_none());
        assert_eq!(profile.tools().shortcuts.cycle, Some(CYCLE_KEY));
        let id = format!(
            "template.{}",
            Uuid::new_v4().to_string().to_ascii_uppercase()
        );
        profile.follow_bindings([id.clone()].into());
        profile.update_keys(|s| s.assign(&profile, &id, Some(CYCLE_KEY), false));
        assert_eq!(profile.binding(&id), Some(CYCLE_KEY));
        profile.follow_bindings(BTreeSet::new());
        assert!(profile.binding(&id).is_none());
        assert!(
            !profile
                .tools()
                .shortcuts
                .assigned
                .unwrap()
                .contains_key(&id)
        );
        profile.update_keys(State::stop);
        assert!(GRANTED.with_borrow(BTreeMap::is_empty));
        std::fs::remove_dir_all(root).unwrap();
    }
}
