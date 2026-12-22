//! An offer is specific to an OS permission and (where supported) a target.
//! Recheck before any prompt. Merely displaying / refreshing a guide is passive.
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Screen,
    Control,
    Paste,
    Microphone,
}
pub const KINDS: [Kind; 4] = [Kind::Screen, Kind::Control, Kind::Paste, Kind::Microphone];

/// Choose a task without granting access. The OS status and consent for
/// each permission remain shared between tasks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Feature {
    #[default]
    Screenshot,
    Recording,
    Clipboard,
    Selection,
    SpecialCopy,
}

impl Feature {
    pub fn permissions(self) -> &'static [Kind] {
        use Kind::*;
        match self {
            Self::Screenshot => &[Screen],
            Self::Recording => &[Screen, Microphone],
            Self::Clipboard => &[Paste],
            Self::Selection => &[Control],
            Self::SpecialCopy => &[Control, Paste],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Allowed,
    Unavailable,
    Scoped,
    Denied,
    Restricted,
    Optional,
    Ask,
    System,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Manage,
    Settings,
    Test,
    Request,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feedback {
    Settings,
    Failed,
    Tested,
    Waiting,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Capture,
    Previous,
    Record,
}
impl Retry {
    pub fn parse(id: &str) -> Option<Self> {
        [Self::Capture, Self::Previous, Self::Record]
            .into_iter()
            .find(|k| k.id() == id)
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Capture => "截图",
            Self::Previous => "截取上次区域",
            Self::Record => "录屏",
        }
    }
}

#[derive(Default)]
pub struct Guide {
    feature: Cell<Feature>,
    scoped: Cell<bool>,
    status: [Cell<Option<Status>>; 4],
    requested: [Cell<bool>; 4],
    target: RefCell<Option<(String, String)>>,
    focus: Cell<Option<Kind>>,
    pending: Cell<Option<Retry>>,
    declined: Cell<bool>,
    feedback: Cell<Option<Feedback>>,
    revision: Cell<u64>,
}

pub trait System {
    fn scoped_control(&self) -> bool;
    fn status(&self, kind: Kind, target: Option<&str>) -> Status;
    fn request(&self, kind: Kind, target: Option<&str>);
    fn settings(&self, kind: Kind) -> bool;
    fn changed(&self, kind: Kind, status: Status);
}

impl Guide {
    pub fn open(
        &self,
        focus: Option<Kind>,
        target: Option<(String, String)>,
        retry: Option<Retry>,
    ) {
        let target =
            target.filter(|(id, _)| !id.is_empty() && !id.chars().any(char::is_whitespace));
        if self.target.borrow().as_ref().map(|x| &x.0) != target.as_ref().map(|x| &x.0) {
            self.requested[Kind::Control as usize].set(false);
            self.status[Kind::Control as usize].set(None);
        }
        self.target.replace(target);
        self.feature.set(match (focus, retry) {
            (Some(Kind::Microphone), _) | (_, Some(Retry::Record)) => Feature::Recording,
            (Some(Kind::Paste), _) => Feature::Clipboard,
            (Some(Kind::Control), _) => Feature::Selection,
            _ => Feature::Screenshot,
        });
        self.focus.set(focus);
        self.pending.set(retry);
        self.feedback.set(None);
        self.advance();
    }
    pub fn feature(&self) -> Feature {
        self.feature.get()
    }
    pub fn select(&self, feature: Feature) {
        if self.feature.replace(feature) == feature {
            return;
        }
        if self
            .focus()
            .is_some_and(|kind| !feature.permissions().contains(&kind))
        {
            self.focus.set(None);
            self.feedback.set(None);
        }
        // A queued click from the previous feature must never prompt.
        self.advance();
    }
    fn advance(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }
    pub fn target(&self) -> Option<(String, String)> {
        self.target.borrow().clone()
    }
    pub fn focus(&self) -> Option<Kind> {
        self.focus.get()
    }
    pub fn feedback(&self) -> Option<Feedback> {
        self.feedback.get()
    }
    pub fn declined(&self) -> bool {
        self.declined.get()
    }
    pub fn status(&self, kind: Kind) -> Option<Status> {
        self.status[kind as usize].get()
    }
    pub fn scoped(&self) -> bool {
        self.scoped.get()
    }
    pub fn refresh(&self, os: &impl System) {
        self.scoped.set(os.scoped_control());
        for kind in KINDS {
            self.check(kind, os);
        }
    }
    pub fn check(&self, kind: Kind, os: &impl System) -> Status {
        let target = self.target();
        let status = os.status(
            kind,
            if kind == Kind::Control {
                target.as_ref().map(|x| x.0.as_str())
            } else {
                None
            },
        );
        let prior = self.status[kind as usize].replace(Some(status));
        if prior != Some(status) {
            if kind == Kind::Screen {
                self.declined.set(false);
                if status == Status::Allowed {
                    self.requested[kind as usize].set(false);
                }
            }
            if self.focus() == Some(kind) {
                self.feedback.set(None);
            }
            self.advance();
            if prior.is_some() || matches!(status, Status::Allowed | Status::Scoped) {
                os.changed(kind, status);
            }
        }
        status
    }
    pub fn can_enable_history(&self) -> bool {
        self.feature() == Feature::Clipboard
            && matches!(
                self.status(Kind::Paste),
                Some(Status::Allowed | Status::System | Status::Ask)
            )
    }
    pub fn screen_failure(&self, declined: bool, os: &impl System) -> bool {
        let allowed = self.check(Kind::Screen, os) == Status::Allowed;
        self.declined.set(declined && allowed);
        if declined {
            self.requested[Kind::Screen as usize].set(true);
            self.advance();
        }
        declined || !allowed
    }
    pub fn retry_screen(&self) {
        self.declined.set(false);
        self.requested[Kind::Screen as usize].set(false);
        self.advance();
    }
    pub fn restart(&self) -> bool {
        self.feature().permissions().contains(&Kind::Screen)
            && self.requested[Kind::Screen as usize].get()
            && (self.status(Kind::Screen) != Some(Status::Allowed) || self.declined())
    }
    pub fn pending(&self) -> Option<Retry> {
        self.pending.get()
    }
    pub fn continuation(&self) -> Option<Retry> {
        self.pending()
            .filter(|retry| match retry {
                Retry::Capture | Retry::Previous => self.feature() == Feature::Screenshot,
                Retry::Record => self.feature() == Feature::Recording,
            })
            .filter(|_| self.status(Kind::Screen) == Some(Status::Allowed))
    }
    pub fn resume(&self, id: &str, os: &impl System) -> Option<Retry> {
        let retry = self.continuation().filter(|r| r.id() == id)?;
        if self.check(Kind::Screen, os) != Status::Allowed || self.continuation() != Some(retry) {
            return None;
        }
        self.pending.set(None);
        self.advance();
        Some(retry)
    }
    pub fn step(&self, kind: Kind, scoped: bool) -> Option<Step> {
        let status = self.status(kind)?;
        if kind == Kind::Control
            && scoped
            && self.target.borrow().is_none()
            && status != Status::Allowed
        {
            return Some(Step::Manage);
        }
        if kind == Kind::Screen && self.declined() {
            return Some(Step::Settings);
        }
        match status {
            Status::Allowed | Status::Restricted | Status::Optional => None,
            Status::System => Some(Step::Test),
            Status::Unavailable if !self.requested[kind as usize].get() => Some(Step::Request),
            _ => Some(Step::Settings),
        }
    }
    /// This action can re-enter the UI via a system consent prompt. Never
    /// retain a mutable borrow across it or post feedback for another app.
    pub fn act(&self, kind: Kind, revision: u64, paste_settings: bool, os: &impl System) {
        if !self.feature().permissions().contains(&kind) {
            return;
        }
        let latest = self.check(kind, os);
        if revision != self.revision() {
            return;
        }
        let Some(step) = self.step(kind, os.scoped_control()) else {
            return;
        };
        if paste_settings
            && (kind != Kind::Paste || latest != Status::System || self.feedback().is_none())
        {
            return;
        }
        let target = self.target();
        self.focus.set(Some(kind));
        self.feedback.set(None);
        self.requested[kind as usize].set(true);
        self.advance();
        let revision = self.revision();
        let feedback = if paste_settings || matches!(step, Step::Manage | Step::Settings) {
            if os.settings(kind) {
                Some(Feedback::Settings)
            } else {
                Some(Feedback::Failed)
            }
        } else {
            os.request(
                kind,
                if kind == Kind::Control {
                    target.as_ref().map(|x| x.0.as_str())
                } else {
                    None
                },
            );
            let now = self.check(kind, os);
            match (kind, now) {
                (Kind::Paste, Status::System | Status::Ask) => Some(Feedback::Tested),
                (Kind::Control, Status::Unavailable) => Some(Feedback::Waiting),
                _ => None,
            }
        };
        if self.revision() == revision {
            self.feedback.set(feedback);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Mock(Cell<Status>, Cell<usize>);
    impl System for Mock {
        fn scoped_control(&self) -> bool {
            true
        }
        fn status(&self, _: Kind, _: Option<&str>) -> Status {
            self.0.get()
        }
        fn request(&self, _: Kind, _: Option<&str>) {
            self.1.set(self.1.get() + 1)
        }
        fn settings(&self, _: Kind) -> bool {
            self.1.set(self.1.get() + 1);
            true
        }
        fn changed(&self, _: Kind, _: Status) {}
    }
    #[test]
    fn passive_checks_never_prompt_and_actions_expire_on_target_or_status_changes() {
        let os = Mock(Cell::new(Status::Unavailable), Cell::new(0));
        let guide = Guide::default();
        guide.refresh(&os);
        assert_eq!(guide.step(Kind::Control, true), Some(Step::Manage));
        guide.open(Some(Kind::Control), Some(("a".into(), "A".into())), None);
        guide.refresh(&os);
        let old = guide.revision();
        guide.open(Some(Kind::Control), Some(("b".into(), "B".into())), None);
        guide.act(Kind::Control, old, false, &os);
        assert_eq!(os.1.get(), 0);
        let offered = guide.revision();
        os.0.set(Status::Allowed);
        guide.act(Kind::Control, offered, false, &os);
        assert_eq!(os.1.get(), 0);
        os.0.set(Status::Unavailable);
        guide.refresh(&os);
        guide.act(Kind::Control, guide.revision(), false, &os);
        assert_eq!(os.1.get(), 1);
        assert_eq!(guide.step(Kind::Control, true), Some(Step::Settings));
        assert_eq!(guide.feedback(), Some(Feedback::Waiting));
    }
    #[test]
    fn switching_features_is_passive_and_invalidates_even_shared_buttons() {
        let os = Mock(Cell::new(Status::System), Cell::new(0));
        let guide = Guide::default();
        guide.refresh(&os);
        assert_eq!(guide.feature(), Feature::Screenshot);
        guide.act(Kind::Paste, guide.revision(), false, &os);
        assert!(!guide.can_enable_history());
        guide.open(Some(Kind::Paste), None, None);
        assert_eq!(guide.feature(), Feature::Clipboard);
        assert!(guide.can_enable_history());
        let prior = guide.revision();
        guide.select(Feature::SpecialCopy);
        assert!(!guide.can_enable_history());
        guide.act(Kind::Paste, prior, false, &os);
        assert_eq!(os.1.get(), 0);
        guide.act(Kind::Paste, guide.revision(), false, &os);
        assert_eq!(os.1.get(), 1);
        assert_eq!(guide.feedback(), Some(Feedback::Tested));
        guide.select(Feature::Screenshot);
        assert_eq!(guide.focus(), None);
        assert_eq!(guide.feedback(), None);
    }

    #[test]
    fn pending_recording_only_resumes_from_recording() {
        let os = Mock(Cell::new(Status::Allowed), Cell::new(0));
        let guide = Guide::default();
        guide.open(Some(Kind::Screen), None, Some(Retry::Record));
        guide.refresh(&os);
        assert_eq!(guide.feature(), Feature::Recording);
        guide.select(Feature::Screenshot);
        assert_eq!(guide.resume("录屏", &os), None);
        guide.select(Feature::Recording);
        assert_eq!(guide.resume("录屏", &os), Some(Retry::Record));
        assert_eq!(guide.continuation(), None);
        assert_eq!(os.1.get(), 0);
    }

    #[test]
    fn a_real_decline_overrides_preflight_and_resume_is_single_use() {
        let os = Mock(Cell::new(Status::Allowed), Cell::new(0));
        let guide = Guide::default();
        assert!(guide.screen_failure(true, &os));
        guide.open(Some(Kind::Screen), None, Some(Retry::Previous));
        guide.refresh(&os);
        assert!(guide.restart());
        assert_eq!(guide.step(Kind::Screen, false), Some(Step::Settings));
        assert!(guide.resume("截图", &os).is_none());
        assert_eq!(guide.resume("截取上次区域", &os), Some(Retry::Previous));
        assert!(guide.resume("截取上次区域", &os).is_none());
        guide.retry_screen();
        assert!(!guide.restart());
    }
}
