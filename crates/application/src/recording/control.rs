//! The application owns the active take. A stream callback borrows only its
//! original take, even if a replacement has already begun. Never hold the
//! session lock while calling into a window, an observer or a media backend.
use super::{Admission, Phase, Session, Settlement, driver::Foreground, panel::Panel};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex, Weak},
};

type State = Mutex<Session>;
#[derive(Default)]
pub struct Recorder {
    reports: Arc<Mutex<super::report::Reports>>,
    active: RefCell<Option<Arc<State>>>,
    foreground: RefCell<Option<Rc<Foreground>>>,
    changed: std::cell::Cell<Option<fn()>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Display {
    #[default]
    Idle,
    Preview,
    Preparing,
    Recording {
        seconds: i32,
        system: bool,
        mic: bool,
    },
    Saving,
    Checking,
    Adding,
}
impl Display {
    pub fn can_stop(self) -> bool {
        matches!(self, Self::Preparing | Self::Recording { .. })
    }
    pub fn saving(self) -> bool {
        matches!(self, Self::Checking | Self::Saving | Self::Adding)
    }
    pub fn title(self, english: bool) -> String {
        let label = |zh, en| if english { en } else { zh };
        match self {
            Self::Idle | Self::Preview => "",
            Self::Preparing => label("准备录制…", "Preparing…"),
            Self::Saving => label("正在保存…", "Saving…"),
            Self::Checking => label("正在检查视频…", "Checking video…"),
            Self::Adding => label("正在加入资料库…", "Adding to Library…"),
            Self::Recording {
                seconds,
                system,
                mic,
            } => {
                let sound = match (system, mic) {
                    (true, true) => label("系统 + 麦克风", "System + Mic"),
                    (true, false) => label("系统声音", "System audio"),
                    (false, true) => label("麦克风", "Microphone"),
                    (false, false) => label("静音", "Muted"),
                };
                return format!("{:02}:{:02} · {sound}", seconds / 60, seconds % 60);
            }
        }
        .to_owned()
    }
}
impl Session {
    fn shortcuts(&self) -> bool {
        !self.retired
            && matches!(
                self.status().admission,
                Admission::FocusChooser | Admission::Recording
            )
    }
    fn display(&self) -> Display {
        if self.retired {
            return Display::Idle;
        }
        match self.status().admission {
            Admission::FocusChooser | Admission::Preparing => Display::Preview,
            Admission::Recording if self.phase == Phase::Preparing => Display::Preparing,
            Admission::Recording => Display::Recording {
                seconds: self.last_second.max(0),
                system: self.target.options.system,
                mic: self.target.options.microphone,
            },
            Admission::Saving if matches!(self.receipt.stage, Settlement::Register) => {
                Display::Adding
            }
            Admission::Saving if self.phase == Phase::Checking => Display::Checking,
            Admission::Saving => Display::Saving,
        }
    }
}

#[derive(Clone)]
pub struct Stop(Weak<State>);
// Only the application lease retires a take. A background registration can
// observe and finish this exact state but never extends its authority.
#[derive(Clone)]
pub struct Active(
    Arc<State>,
    Option<fn()>,
    Arc<Mutex<super::report::Reports>>,
    uuid::Uuid,
);
pub struct Lease(pub(super) Active, bool);
impl std::ops::Deref for Lease {
    type Target = Active;
    fn deref(&self) -> &Active {
        &self.0
    }
}

impl Recorder {
    pub(super) fn owns(&self, take: &Active) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &take.0))
    }
    pub fn has_warning(&self) -> bool {
        self.reports.lock().unwrap().warning.is_some()
    }
    pub fn warning(&self) -> Option<Arc<super::report::Warning>> {
        self.reports.lock().unwrap().warning.clone()
    }
    pub fn notice(&self) -> Option<super::report::Notice> {
        self.reports.lock().unwrap().notice.take()
    }
    pub fn dismiss(&self, current: &Arc<super::report::Warning>) -> bool {
        let mut reports = self.reports.lock().unwrap();
        if !reports
            .warning
            .as_ref()
            .is_some_and(|item| Arc::ptr_eq(item, current))
        {
            return false;
        }
        reports.warning = None;
        drop(reports);
        if let Some(notify) = self.changed.get() {
            notify();
        }
        true
    }
    pub fn observe(&self, notify: fn()) {
        self.changed.set(Some(notify));
    }
    /// Own the panel, return loan, registration recovery and deadlines until
    /// the take retires. Neither the toolbar nor native callbacks own them.
    pub fn open(&self, panel: Option<Panel>) -> Option<Rc<Foreground>> {
        let session = Rc::new(Foreground::new(self.acquire(true)?, panel));
        self.foreground.replace(Some(session.clone()));
        Some(session)
    }

    pub fn release(&self, session: &Rc<Foreground>) {
        if self
            .foreground
            .borrow()
            .as_ref()
            .is_some_and(|owner| Rc::ptr_eq(owner, session))
        {
            self.foreground.take();
            session.retire();
        }
    }

    pub fn acquire(&self, preview: bool) -> Option<Lease> {
        let mut current = self.active.borrow_mut();
        if current.as_ref().is_some_and(|s| !s.lock().unwrap().retired) {
            return None;
        }
        let state = Arc::new(Mutex::new(Session::new(preview)));
        *current = Some(state.clone());
        Some(Lease(
            Active(
                state,
                self.changed.get(),
                self.reports.clone(),
                uuid::Uuid::new_v4(),
            ),
            true,
        ))
    }
    pub fn display(&self) -> Display {
        self.active
            .borrow()
            .as_ref()
            .map(|s| s.lock().unwrap().display())
            .unwrap_or_default()
    }
    pub fn shortcut_scope(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|s| s.lock().unwrap().shortcuts())
    }
    pub fn stop_target(&self) -> Option<Stop> {
        self.active
            .borrow()
            .as_ref()
            .filter(|s| s.lock().unwrap().display().can_stop())
            .map(|s| Stop(Arc::downgrade(s)))
    }
    pub fn accepts_stop(&self, token: &Stop) -> bool {
        self.stop_target()
            .is_some_and(|live| Weak::ptr_eq(&live.0, &token.0))
    }
}
impl Lease {
    /// Native devices may retain a callback reference until teardown. Dropping
    /// it must never retire a recording or release its recovery authority.
    pub fn callback(&self) -> Self {
        Self(self.0.clone(), false)
    }
}
impl Active {
    pub(super) fn take_id(&self) -> uuid::Uuid {
        self.3
    }
    pub fn same(&self, other: &Lease) -> bool {
        Arc::ptr_eq(&self.0, &other.0.0)
    }
    pub fn display(&self) -> Display {
        self.0.lock().unwrap().display()
    }
    /// The same confirmed plan drives native stream creation and final review.
    pub fn target(&self) -> Option<super::Plan> {
        let state = self.0.lock().ok()?;
        (!state.retired && state.stage == super::Stage::Capturing).then_some(state.target)
    }
    pub fn event(&self, event: super::Event) -> super::Action {
        self.update(|s| {
            s.dispatch(super::Input {
                event,
                writer: false,
                needs_pins: false,
                seconds: 0.,
            })
            .action
        })
    }

    pub(super) fn registering(&self, path: &str) -> Option<std::sync::MutexGuard<'_, Session>> {
        let session = self.0.lock().ok()?;
        (!session.retired
            && matches!(session.receipt.stage, Settlement::Register)
            && session.report.path == path)
            .then_some(session)
    }
    pub fn begin(&self, target: super::Plan) -> super::Action {
        self.update(|s| {
            let result = s.begin(target);
            if result == super::Action::Capture {
                self.2.lock().unwrap().warning = None;
            }
            result
        })
    }
    pub fn run(
        &self,
        signal: super::run::Signal,
        data: super::run::Evidence,
        detail: &str,
        audio: &str,
        review: u8,
        en: bool,
    ) -> super::run::Work {
        let mut delivered = false;
        let work = self.update(|s| {
            let work = s.run(signal, data);
            if (!s.retired || work.job == super::run::Job::Cancelled)
                && let Some(note) = s.report.receive(signal, &work, detail, audio, review, en)
            {
                let mut reports = self.2.lock().unwrap();
                if let super::report::Notice::Warning(issue) = &note {
                    reports.warning = Some(issue.clone());
                }
                reports.notice = Some(note);
                delivered = true;
            }
            work
        });
        if delivered && let Some(notify) = self.1 {
            notify();
        }
        work
    }
    pub(super) fn update<T>(&self, op: impl FnOnce(&mut Session) -> T) -> T {
        let (changed, out) = {
            let mut s = self.0.lock().unwrap();
            let before = (s.display(), s.shortcuts());
            let out = op(&mut s);
            (before != (s.display(), s.shortcuts()), out)
        };
        if changed && let Some(notify) = self.1 {
            notify();
        }
        out
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if self.1 {
            self.update(|s| s.retired = true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{Action, Event, Input};
    #[test]
    fn workspace_owns_the_session_across_device_and_view_teardown() {
        let recorder = Recorder::default();
        let first = recorder.open(None).unwrap();
        let handle = Rc::downgrade(&first);
        let callback = first.take.callback();
        drop(first);
        let session = handle.upgrade().unwrap();
        drop(callback);
        assert_eq!(recorder.display(), Display::Preview);
        assert!(recorder.open(None).is_none());
        recorder.release(&session);
        assert_eq!(recorder.display(), Display::Idle);
        let second = recorder.open(None).unwrap();
        recorder.release(&session);
        assert_eq!(recorder.display(), Display::Preview);
        recorder.release(&second);
    }
    #[test]
    fn stale_stop_and_stream_callback_cannot_touch_the_next_take() {
        let app = Recorder::default();
        let old = app.acquire(false).unwrap();
        assert!(app.acquire(true).is_none());
        assert_eq!(old.update(|s| s.begin(Default::default())), Action::Capture);
        let button = app.stop_target().unwrap();
        assert!(app.accepts_stop(&button));
        let send = |s: &mut Session, event| {
            s.dispatch(Input {
                event,
                writer: false,
                needs_pins: false,
                seconds: 0.,
            })
        };
        old.update(|s| send(s, Event::Retire));
        let next = app.acquire(false).unwrap();
        next.update(|s| s.begin(Default::default()));
        assert!(!app.accepts_stop(&button));
        assert!(old.update(|s| send(s, Event::Started)).stop_stream);
        drop(old);
        assert_eq!(app.display(), Display::Preparing);
        for event in [
            Event::DirectoryReady,
            Event::ControlsReady,
            Event::StreamReady,
            Event::Started,
        ] {
            next.update(|s| send(s, event));
        }
        assert_eq!(app.display().title(false), "00:00 · 静音");
        drop(next);
        assert_eq!(app.display(), Display::Idle);
    }
}
