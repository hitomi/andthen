//! A refresh keeps the last complete desktop usable until the replacement
//! and, if selected, its matching crop have both been prepared.
use super::{Lease, Phase, Scene, Session};
use andthen_core::Rect;

pub struct Retake {
    ticket: u64,
    revision: u64,
    pub selection: Rect,
    pub pins: bool,
}

impl Scene {
    pub fn refreshing(&self) -> bool {
        self.phase == Phase::Refreshing
    }
}

impl Retake {
    pub fn begin(lease: &Lease) -> Option<Self> {
        let mut scene = lease.change();
        if !matches!(scene.active, Some(Session::Desktop))
            || scene.phase != Phase::Ready
            || scene.suspended
            || scene.gesture_active()
            || scene.picking()
            || scene.live()
            || scene.historical()
            || scene
                .document
                .as_ref()
                .is_some_and(|d| d.art.editing_text())
        {
            return None;
        }
        scene.next(Phase::Refreshing);
        Some(Self {
            ticket: scene.ticket,
            revision: scene.revision(),
            selection: scene.selection,
            pins: scene.pins(),
        })
    }

    pub fn pending(&self, lease: &Lease) -> bool {
        let scene = lease.read();
        scene.refreshing() && scene.ticket == self.ticket
    }

    /// A close or display change may have already retired this ticket.
    /// Even a failed read must release the busy state of its own session.
    pub fn finish(self, lease: &Lease) -> bool {
        if !self.pending(lease) {
            return false;
        }
        let mut scene = lease.change();
        scene.phase = Phase::Ready;
        scene.revision() == self.revision
            && scene.selection == self.selection
            && scene.pins() == self.pins
            && !scene.suspended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_is_exclusive_and_a_late_frame_cannot_replace_a_new_session() {
        let lease = Lease::default();
        assert!(Retake::begin(&lease).is_none());
        let bounds = Rect::new(-23., 11., 77., 84.);
        {
            let mut s = lease.change();
            s.active = Some(Session::desktop());
            s.selection = bounds;
            s.surface.pins = true;
        }
        let first = Retake::begin(&lease).unwrap();
        assert!(first.pins && first.selection == bounds && lease.read().toolbar().0);
        assert!(Retake::begin(&lease).is_none());
        assert!(lease.retire());
        lease.change().active = Some(Session::desktop());
        let second = Retake::begin(&lease).unwrap();
        assert!(!first.finish(&lease));
        assert!(second.pending(&lease));
        assert!(second.finish(&lease));
        assert!(!lease.read().toolbar().0);
    }
}
