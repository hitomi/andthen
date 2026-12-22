//! A probe reports language support without exposing a platform object. Only startup
//! installs a reader; later probes affect the next launch, never this one.
use super::Profile;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Check {
    pub id: u64,
    pub fast: bool,
    pub available: bool,
    pub chinese: bool,
}

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct State {
    pub startup: Check,
    pub previous: Check,
    pub current: Check,
    pub next: Check,
    pub rejected: Check,
    pub needs_restart: bool,
    pub can_undo: bool,
    pub warn: bool,
}

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Transition {
    pub state: State,
    pub save_working: bool,
    pub save_desired: bool,
    pub restart: bool,
    pub failed: bool,
}

pub enum Action {
    Load {
        desired: bool,
        working: Option<bool>,
    },
    Choose(bool),
    Retry,
    Recheck,
    Undo,
    Restart {
        busy: bool,
    },
}

impl State {
    pub fn apply(self, action: Action, mut check: impl FnMut(bool) -> Check) -> Transition {
        let mut s = self;
        let mut change = Transition::default();
        let ready = || self.next.available && self.needs_restart;
        let baseline = if self.current.available {
            self.current
        } else {
            self.startup
        };
        let mut choose = |fast| {
            if self.current.available && self.current.fast == fast {
                self.current
            } else {
                check(fast)
            }
        };
        match action {
            Action::Load { desired, working } => {
                s = State::default();
                s.startup = check(desired);
                s.next = s.startup;
                if s.startup.available {
                    s.current = s.startup;
                    change.save_working = true;
                } else if let Some(last) = working.filter(|&last| last != desired) {
                    s.previous = check(last);
                    if s.previous.available {
                        s.current = s.previous;
                    }
                }
            }
            Action::Choose(_) | Action::Retry => {
                let candidate = match action {
                    Action::Choose(fast) => Some(choose(fast)),
                    _ if self.rejected.id != 0 => Some(choose(self.rejected.fast)),
                    _ => None,
                };
                if let Some(mode) = candidate {
                    if mode.available {
                        s.next = mode;
                        change.save_desired = true;
                    } else {
                        s.rejected = mode;
                    }
                }
            }
            Action::Undo => {
                s.next = baseline;
                change.save_desired = true;
            }
            Action::Recheck => {
                s.next = check(s.next.fast);
                s.rejected = Check::default();
            }
            Action::Restart { busy } => {
                if !busy && ready() {
                    s.next = check(s.next.fast);
                    s.rejected = Check::default();
                    change.restart = s.next.available;
                }
            }
        }
        if change.save_desired {
            s.rejected = Check::default();
        }
        s.needs_restart = !s.current.available || s.current.fast != s.next.fast;
        s.can_undo = s.next.fast
            != if s.current.available {
                s.current.fast
            } else {
                s.startup.fast
            };
        s.warn = [s.current, s.next]
            .iter()
            .any(|mode| mode.fast && mode.available && !mode.chinese);
        change.state = s;
        change
    }
}

type Probe = fn(bool) -> Result<bool, String>;

#[derive(Default)]
pub(super) struct Vision {
    state: Cell<State>,
    sequence: Cell<u64>,
    probe: Cell<Option<Probe>>,
    active: Cell<bool>,
    failed: Cell<bool>,
    issues: RefCell<HashMap<u64, String>>,
}

impl Profile {
    /// The device reports whether the requested level is available and
    /// supports Chinese. Only this application's startup selects the reader.
    pub fn install_ocr(&self, probe: fn(bool) -> Result<bool, String>) -> Option<bool> {
        if self.vision.probe.get().is_none() {
            self.vision.probe.set(Some(probe));
            let tools = self.tools();
            self.probe_vision(Action::Load {
                desired: tools.desired,
                working: tools.working,
            });
        }
        let current = self.vision.state.get().current;
        current.available.then_some(current.fast)
    }
    pub(crate) fn restart_vision(&self, expected: u64) -> bool {
        expected != 0
            && expected == self.vision.state.get().next.id
            && self.probe_vision(Action::Restart { busy: false })
    }

    pub fn recognition(&self) -> State {
        self.vision.state.get()
    }
    pub fn recognition_issue(&self, check: Check) -> String {
        self.vision
            .issues
            .borrow()
            .get(&check.id)
            .cloned()
            .unwrap_or_default()
    }
    pub fn recognition_save_failed(&self) -> bool {
        self.vision.failed.get()
    }

    pub(super) fn edit_vision(&self, op: &str, fast: bool) {
        let action = match op {
            "ocr" => Action::Choose(fast),
            "undo" => Action::Undo,
            "retry" => Action::Retry,
            "recheck" => Action::Recheck,
            _ => return,
        };
        self.probe_vision(action);
    }

    fn probe_vision(&self, action: Action) -> bool {
        let vision = &self.vision;
        let Some(probe) = vision.probe.get() else {
            return false;
        };
        if vision.active.replace(true) {
            return false;
        }
        let state = vision.state.get();
        let mut transition = state.apply(action, |fast| {
            let id = vision.sequence.get() + 1;
            vision.sequence.set(id);
            let answer = probe(fast);
            let available = answer.is_ok();
            let chinese = answer.unwrap_or_else(|issue| {
                vision.issues.borrow_mut().insert(id, issue);
                false
            });
            Check {
                id,
                fast,
                available,
                chinese,
            }
        });
        if transition.save_working || transition.save_desired {
            let mut tools = self.tools();
            if transition.save_working {
                tools.working = Some(transition.state.current.fast);
            }
            if transition.save_desired {
                tools.desired = transition.state.next.fast;
            }
            if self.save_tools(tools).is_err() {
                if transition.save_desired {
                    transition.state = state;
                }
                transition.failed = true;
                transition.restart = false;
            }
        }
        let next = transition.state;
        vision.state.set(next);
        vision.failed.set(transition.failed);
        let retained = [
            next.startup.id,
            next.previous.id,
            next.current.id,
            next.next.id,
            next.rejected.id,
        ];
        vision
            .issues
            .borrow_mut()
            .retain(|id, _| retained.contains(id));
        vision.active.set(false);
        self.changed(0);
        transition.restart
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inspect(fast: bool) -> Check {
        Check {
            id: 1 + fast as u64,
            fast,
            available: !fast,
            chinese: !fast,
        }
    }
    #[test]
    fn native_reader_stays_fixed_while_rechecks_release_old_issues() {
        fn probe(fast: bool) -> Result<bool, String> {
            if fast {
                Err("Unsupported mode".into())
            } else {
                Ok(true)
            }
        }
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let profile = Profile::open(&root);
        assert_eq!(profile.install_ocr(probe), Some(false));
        let current = profile.recognition().current;
        assert!(current.available && !current.fast);
        profile.edit_vision("ocr", true);
        let first = profile.recognition().rejected;
        assert_eq!(profile.recognition_issue(first), "Unsupported mode");
        profile.edit_vision("retry", false);
        let second = profile.recognition();
        assert_ne!(first.id, second.rejected.id);
        assert!(profile.recognition_issue(first).is_empty());
        assert_eq!(second.current.id, current.id);
        assert!(!second.needs_restart);
        assert_eq!(profile.vision.issues.borrow().len(), 1);
        profile.edit_vision("recheck", false);
        assert!(profile.vision.issues.borrow().is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn only_startup_can_install_a_mode() {
        let load = State::default().apply(
            Action::Load {
                desired: true,
                working: Some(false),
            },
            inspect,
        );
        assert!(!load.save_working);
        assert!(load.state.current.available && !load.state.current.fast);
        let fail = load.state.apply(Action::Choose(true), inspect);
        assert!(!fail.save_desired && fail.state.rejected.fast);
        let retry = fail.state.apply(Action::Retry, |fast| Check {
            available: true,
            ..inspect(fast)
        });
        assert!(retry.save_desired && retry.state.warn && retry.state.needs_restart);
        let busy = retry
            .state
            .apply(Action::Restart { busy: true }, |_| panic!("busy"));
        assert!(!busy.restart);
        let final_check = busy.state.apply(Action::Restart { busy: false }, inspect);
        assert!(!final_check.restart && !final_check.state.next.available);
        let undo = final_check.state.apply(Action::Undo, |_| panic!("active"));
        assert!(undo.save_desired && !undo.state.needs_restart);
    }
}
