//! The locked mouse-down identity survives a live window list refresh. An
//! encoding worker or delayed error cannot advance a different acquisition.
use super::super::{Lease, Phase, Review, Scene};
use andthen_core::Rect;
use std::{
    cell::RefMut,
    rc::{Rc, Weak},
    time::Duration,
};

use crate::input::output::CopyIntent;
pub struct WindowShot {
    copy: CopyIntent,
    scene: Lease,
    ticket: u64,
    origin: Option<String>,
    pub id: u32,
    pub owner: i32,
    pub source: Rect,
    pub display: Rect,
}

pub struct Publication {
    pub copy: CopyIntent,
    pub review: Weak<Review>,
    pub source: Option<String>,
}
impl WindowShot {
    pub const PROGRESS_AFTER: Duration = Duration::from_millis(350);

    pub fn scene(&self) -> &Lease {
        &self.scene
    }

    pub fn begin(scene: &Lease, issue: fn() -> CopyIntent) -> Option<Self> {
        let mut live = scene.change();
        // Only a blank desktop can be replaced on a live-capture layout
        // failure. Existing selections always retain their own edit session.
        if !live.ready() || !live.live() || live.historical() || live.selection.width > 0. {
            return None;
        }
        let (id, owner, source) = live.locked_source()?;
        if id == 0 || owner <= 0 {
            return None;
        }
        let [x, y, w, h] = live.displays.get(live.active_monitor())?.frame;
        live.review = None;
        live.next(Phase::Window);
        let ticket = live.ticket;
        let origin = live.window_origin();
        drop(live);
        Some(Self {
            copy: issue(),
            scene: scene.clone(),
            ticket,
            origin,
            id,
            owner,
            source,
            display: Rect::new(x, y, w, h),
        })
    }
    pub fn pending(&self) -> bool {
        let live = self.scene.read();
        live.ticket == self.ticket && matches!(live.phase, Phase::Window | Phase::Encoding)
    }
    fn current(&self, phase: Phase) -> Option<RefMut<'_, Scene>> {
        let live = self.scene.change();
        (live.ticket == self.ticket && live.phase == phase).then_some(live)
    }
    pub fn acquired(&self) -> bool {
        let Some(mut live) = self.current(Phase::Window) else {
            return false;
        };
        live.phase = Phase::Encoding;
        true
    }
    pub fn encoded(&self) -> Option<Publication> {
        let mut live = self.current(Phase::Encoding)?;
        live.phase = Phase::Publishing;
        let review = live.review.insert(Rc::default());
        Some(Publication {
            review: Rc::downgrade(review),
            source: self.origin.clone(),
            copy: self.copy,
        })
    }
    pub fn finish(&self) -> bool {
        let Some(mut live) = self.current(Phase::Publishing) else {
            return false;
        };
        let Some(review) = &live.review else {
            return false;
        };
        review.settle();
        live.phase = Phase::Ready;
        true
    }
    pub fn recover(&self) -> bool {
        if !self.pending() {
            return false;
        }
        self.scene.change().phase = Phase::Ready;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::scene::aim;
    use andthen_core::Point;

    #[test]
    fn a_locked_target_cannot_replace_an_accepted_selection() {
        let scene = Lease::default();
        *scene.change() = aim::live_scene();
        scene.change().point_at(Point::new(-120., 20.), false);
        let area = Rect::new(-120., 20., 72., 41.);
        scene.change().selection = area;
        assert!(WindowShot::begin(&scene, CopyIntent::fixture).is_none());
        assert_eq!(scene.read().selection, area);
    }

    #[test]
    fn thumbnail_click_waits_for_exactly_one_window_receipt() {
        for early in [false, true] {
            let scene = Lease::default();
            *scene.change() = aim::live_scene();
            scene.change().point_at(Point::new(-120., 20.), false);
            let begin = || WindowShot::begin(&scene, CopyIntent::fixture).unwrap();
            let stale = begin();
            assert!(stale.recover());
            let current = begin();
            assert!(!stale.acquired());
            assert!(!stale.recover());
            assert!(current.acquired());
            assert!(!current.acquired());
            let publication = current.encoded().unwrap();
            assert!(current.encoded().is_none());
            assert!(!current.recover());
            assert!(!scene.retire());
            let review = publication.review.upgrade().unwrap();
            assert!(review.claim());
            if early {
                assert!(!review.take(true));
            }
            assert!(current.finish());
            assert!(scene.retire());
            assert_eq!(review.take(false), early);
            assert_eq!(review.take(true), !early);
            assert!(!review.take(true));
            drop(review);
            assert!(scene.activate_editor());
            assert!(publication.review.upgrade().is_none());
        }
    }

    #[test]
    fn delayed_encoding_cannot_copy_or_retire_the_new_live_window() {
        let scene = Lease::default();
        *scene.change() = aim::live_scene();
        scene.change().point_at(Point::new(-120., 20.), false);
        let old = WindowShot::begin(&scene, CopyIntent::fixture).unwrap();
        assert_eq!((old.id, old.owner), (41, 61));
        assert!(old.acquired());
        assert!(old.recover());
        let current = WindowShot::begin(&scene, CopyIntent::fixture).unwrap();
        assert!(old.encoded().is_none());
        assert!(!old.finish());
        assert!(current.pending());
        assert!(current.acquired());
        let receipt = current.encoded().unwrap();
        assert_eq!(receipt.source.as_deref(), Some("app"));
        assert!(!current.pending());
        assert!(current.finish());
        assert!(!current.finish());
    }
}
