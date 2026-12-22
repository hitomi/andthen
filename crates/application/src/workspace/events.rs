//! Application-level reactions to native events. Platform callbacks can enter
//! a nested message loop, so each effect is scoped to the original workspace.
use super::{Application, Gate};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Routing {
    denying: Cell<bool>,
    consent: Cell<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    PasteDenied,
    PasteRevoked,
    PauseHistory,
    EnableHistory,
    AcceptHistory,
    RecordingSaved,
    AnswerDone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Native {
    GuidePaste,
    DeniedNotice,
    SettingsFailure,
    NotifyRecording,
    NotifyAnswer,
    CheckPaste,
    Consent,
    ResumeHistory,
}

impl Application {
    pub fn receive(&self, event: Event, mut invoke: impl FnMut(Native, usize) -> bool) -> bool {
        use Event::*;
        use Native::*;
        let profile = self.preferences.get();
        let mut call = |op| invoke(op, 0);
        match event {
            PasteDenied | PasteRevoked | PauseHistory => {
                let Some(_guard) = Gate::enter(&self.events.denying) else {
                    return false;
                };
                let Some(settings) = profile else {
                    return false;
                };
                if event == PasteRevoked && !settings.launch().1 {
                    return false;
                }
                let paused = settings.set_history(false);
                if !paused {
                    call(SettingsFailure);
                }
                if event != PauseHistory {
                    call(DeniedNotice);
                    call(GuidePaste);
                }
                paused
            }
            EnableHistory | AcceptHistory => {
                let Some(_guard) = Gate::enter(&self.events.consent) else {
                    return false;
                };
                let Some(settings) = profile else {
                    return false;
                };
                if !call(CheckPaste) {
                    return call(GuidePaste);
                }
                if event == EnableHistory && !settings.history_consent() {
                    return call(Consent);
                }
                if !settings.set_history(true) {
                    call(SettingsFailure);
                    return false;
                }
                call(ResumeHistory) && call(CheckPaste)
            }
            RecordingSaved | AnswerDone => {
                profile.is_some_and(|p| p.notifications_enabled())
                    && call(if event == RecordingSaved {
                        NotifyRecording
                    } else {
                        NotifyAnswer
                    })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Application, Event::*, Native::*};
    use crate::preferences::Profile;
    use std::rc::Rc;

    #[test]
    fn history_waits_for_consent_and_revocation_is_persisted_before_opening_settings() {
        let folder = std::env::temp_dir().join(format!("andthen-consent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let app = Application::default();
        let prefs = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&folder)));
        let mut seen = vec![];
        assert!(app.receive(EnableHistory, |effect, _| {
            seen.push(effect);
            true
        }));
        assert_eq!(seen, [CheckPaste, Consent]);
        assert!(!prefs.launch().1);
        assert!(app.receive(AcceptHistory, |effect, _| {
            assert!(matches!(effect, CheckPaste | ResumeHistory));
            true
        }));
        assert!(Profile::open(&folder).launch().1);
        seen.clear();
        assert!(app.receive(PasteRevoked, |effect, _| {
            assert!(!Profile::open(&folder).launch().1);
            seen.push(effect);
            assert!(!app.receive(PasteDenied, |_, _| panic!("duplicate dialog")));
            true
        }));
        assert_eq!(seen, [DeniedNotice, GuidePaste]);
        assert!(!app.receive(PasteRevoked, |_, _| panic!("history is paused")));
        assert!(!app.receive(AnswerDone, |_, _| panic!("notifications disabled")));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn failed_enable_does_not_resume_history() {
        let folder = std::env::temp_dir().join(format!("andthen-consent-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let app = Application::default();
        let prefs = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&folder)));
        let mut seen = vec![];
        assert!(!app.receive(EnableHistory, |effect, _| {
            seen.push(effect);
            false
        }));
        assert_eq!(seen, [CheckPaste, GuidePaste]);
        assert!(!prefs.launch().1);
        assert!(!Profile::open(&folder).launch().1);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
