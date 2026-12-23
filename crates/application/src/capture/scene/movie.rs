//! A recording borrows the exact frozen selection. End native composition
//! outside any scene borrow and recheck the acquisition before suspending it.
use super::{Lease, Phase, RecordingTarget, Scene};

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

impl Scene {
    fn check_recording(&self) -> Result<(), Issue> {
        if !self.can_edit() || self.historical() {
            return Err(Issue::Inactive);
        }
        if self.selection.width <= 0. || self.selection.height <= 0. {
            return Err(Issue::Selection);
        }
        Ok(())
    }

    fn end_recording(&mut self, ticket: u64) -> bool {
        if self.ticket != ticket || self.phase != Phase::Recording {
            return false;
        }
        self.phase = Phase::Ready;
        self.suspended = false;
        true
    }
}

impl Loan {
    pub fn begin(
        scene: Lease,
        finish_text: impl FnOnce() -> Option<(bool, bool)>,
    ) -> Result<Self, Issue> {
        let generation = {
            let live = scene.read();
            live.check_recording()?;
            live.ticket
        };
        let Some((editable, stale)) = finish_text() else {
            return Err(Issue::Inactive);
        };
        let (ticket, target) = {
            let mut live = scene.change();
            if live.ticket != generation {
                return Err(Issue::Inactive);
            }
            live.check_recording()?;
            if !editable {
                return Err(Issue::Composition);
            }
            if stale {
                return Err(Issue::Layout);
            }
            live.stop_reading();
            live.next(Phase::Recording);
            live.suspended = true;
            let ticket = live.ticket;
            match live.recording_target(ticket) {
                Ok(target) => (ticket, target),
                Err(issue) => {
                    live.end_recording(ticket);
                    return Err(issue);
                }
            }
        };
        scene.dismiss_readout();
        if scene.read().ticket != ticket || scene.read().phase != Phase::Recording {
            return Err(Issue::Inactive);
        }
        Ok(Self {
            scene,
            ticket,
            target,
        })
    }

    /// A stale close or back cannot touch the window of a later acquisition.
    pub fn settle(self) -> Option<Lease> {
        if !self.scene.change().end_recording(self.ticket) {
            return None;
        }
        Some(self.scene)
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
        assert!(scene.read().suspended);
        assert!(matches!(
            Loan::begin(scene.clone(), || panic!("busy")),
            Err(Issue::Inactive)
        ));
        assert!(first.settle().is_some());
        assert!(!scene.read().suspended);
        let stale = borrow();
        assert!(scene.change().end_recording(stale.ticket));
        let current = borrow();
        assert!(stale.settle().is_none());
        assert_eq!(scene.read().selection(), bounds);
        assert!(scene.read().suspended);
        assert!(current.settle().is_some());
        assert!(!scene.read().suspended);
    }
}
