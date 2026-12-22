//! A recording borrows the exact frozen selection. End native composition
//! outside any scene borrow and recheck the acquisition before suspending it.
use super::{Effect, Lease, RecordingTarget, Request, event};

#[derive(Debug, PartialEq, Eq)]
pub enum Issue {
    Inactive,
    Selection,
    Composition,
    Layout,
    Reference,
    Missing,
    Busy,
}

pub struct Loan {
    scene: Lease,
    ticket: u64,
    pub target: RecordingTarget,
}

impl Loan {
    pub fn begin(
        scene: Lease,
        finish_text: impl FnOnce() -> Option<(bool, bool)>,
    ) -> Result<Self, Issue> {
        let request = Request {
            event: event::RECORD,
            ..Default::default()
        };
        let generation = {
            let mut live = scene.change();
            match live.control(request) {
                Effect::SelectFirst => return Err(Issue::Selection),
                Effect::FinishEdits => live.ticket,
                _ => return Err(Issue::Inactive),
            }
        };
        let Some((editable, stale)) = finish_text() else {
            return Err(Issue::Inactive);
        };
        let (ticket, target) = {
            let mut live = scene.change();
            if live.ticket != generation {
                return Err(Issue::Inactive);
            }
            match live.control(Request {
                editable,
                stale,
                ..request
            }) {
                Effect::Record => (),
                Effect::FinishEdits => return Err(Issue::Composition),
                Effect::SelectFirst => return Err(Issue::Selection),
                Effect::LayoutChanged => return Err(Issue::Layout),
                _ => return Err(Issue::Inactive),
            }
            let ticket = live.ticket;
            match live.recording_target(ticket) {
                Ok(target) => (ticket, target),
                Err(code) => {
                    live.control(Request {
                        event: event::BACK,
                        ticket,
                        ..Default::default()
                    });
                    return Err(if code == 4 {
                        Issue::Reference
                    } else {
                        Issue::Missing
                    });
                }
            }
        };
        scene.dismiss_readout();
        if scene.read().ticket != ticket || scene.read().phase != super::Phase::Recording {
            return Err(Issue::Inactive);
        }
        Ok(Self {
            scene,
            ticket,
            target,
        })
    }

    /// A stale close or back cannot touch the window of a later acquisition.
    pub fn settle(self, back: bool) -> Option<Lease> {
        let effect = self.scene.change().control(Request {
            event: if back { event::BACK } else { event::LEAVE },
            ticket: self.ticket,
            ..Default::default()
        });
        matches!(effect, Effect::Resume | Effect::Close).then_some(self.scene)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::Rect;

    #[test]
    fn unfinished_or_reentrant_composition_does_not_take_the_new_scene() {
        let scene = Lease::default();
        assert!(matches!(
            Loan::begin(scene.clone(), || panic!("nothing to commit")),
            Err(Issue::Selection)
        ));
        scene.change().selection = Rect::new(-20., 5., 32., 19.);
        assert!(matches!(
            Loan::begin(scene.clone(), || Some((false, false))),
            Err(Issue::Composition)
        ));
        assert!(matches!(
            Loan::begin(scene.clone(), || Some((true, true))),
            Err(Issue::Layout)
        ));
        let interrupted = Loan::begin(scene.clone(), || {
            scene.change().next(super::super::Phase::Ready);
            Some((true, false))
        });
        assert!(matches!(interrupted, Err(Issue::Inactive)));
        assert!(!scene.read().suspended);
    }

    #[test]
    fn recording_return_only_releases_the_acquisition_that_issued_it() {
        let scene = Lease::default();
        let bounds = Rect::new(-1920., 44., 239., 81.);
        scene.change().selection = bounds;
        let borrow = || Loan::begin(scene.clone(), || Some((true, false))).unwrap();
        let first = borrow();
        assert_eq!(first.target.bounds, bounds);
        assert!(first.settle(true).is_some());
        let stale = borrow();
        scene.change().control(Request {
            event: event::BACK,
            ticket: stale.ticket,
            ..Default::default()
        });
        let current = borrow();
        assert!(stale.settle(false).is_none());
        assert!(scene.read().suspended);
        assert!(current.settle(false).is_some());
        assert!(!scene.read().suspended);
    }
}
