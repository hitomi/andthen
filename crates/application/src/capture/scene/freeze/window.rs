//! The locked mouse-down identity survives a live window list refresh. An
//! encoding worker or delayed error cannot advance a different acquisition.
use super::super::{Effect, Lease, Phase, Request, Review, event};
use andthen_core::Rect;
use std::{rc::Weak, time::Duration};

use crate::input::output::CopyIntent;
pub struct WindowShot {
    copy: CopyIntent,
    scene: Lease,
    pub ticket: u64,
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
        if !live.live() || live.historical() || live.selection.width > 0. {
            return None;
        }
        let (id, owner, source) = live.locked_source()?;
        if id == 0 || owner <= 0 {
            return None;
        }
        let [x, y, w, h] = live.displays.get(live.active_monitor())?.frame;
        if live.control(Request {
            event: event::WINDOW,
            ..Default::default()
        }) != Effect::Accepted
        {
            return None;
        }
        Some(Self {
            copy: issue(),
            scene: scene.clone(),
            ticket: live.ticket,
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
    fn receive(&self, event: u32) -> Effect {
        self.scene.change().control(Request {
            event,
            ticket: self.ticket,
            ..Default::default()
        })
    }
    pub fn acquired(&self) -> bool {
        self.receive(event::PIXELS) == Effect::Encode
    }
    pub fn encoded(&self) -> Option<Publication> {
        if self.receive(event::ENCODED) != Effect::Publish {
            return None;
        }
        let (review, source) = self.scene.read().review(self.ticket)?;
        Some(Publication {
            review,
            source,
            copy: self.copy,
        })
    }
    pub fn finish(&self) -> bool {
        matches!(
            self.receive(event::SAVED),
            Effect::Close | Effect::CloseAndEdit
        )
    }
    pub fn recover(&self) -> bool {
        self.receive(event::WINDOW_ERROR) == Effect::Recover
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
