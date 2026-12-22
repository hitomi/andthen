//! A lost display either invalidates an empty freeze or leaves an accepted
//! document to host on a surviving display. Never reacquire the latter.
use super::{
    Lease, Phase, Session,
    freeze::{Camera, Frame, Notice},
};
use andthen_core::{Rect, graphics::desktop::Raster};

impl Lease {
    pub fn displays_changed(&self, device: &impl Camera, refreeze: impl FnOnce()) {
        let (document, reader) = {
            let mut scene = self.change();
            // Invalidate any crop of the retired desktop before changing
            // displays. Its worker completion no longer owns this session.
            if matches!(
                scene.phase,
                Phase::Selecting | Phase::Recomposing | Phase::Refreshing
            ) {
                if scene.phase == Phase::Recomposing {
                    scene.surface.pins = !scene.surface.pins;
                }
                scene.next(Phase::Ready);
            }
            if !matches!(scene.active, Some(Session::Desktop))
                || scene.phase != Phase::Ready
                || scene.suspended
            {
                return;
            }
            scene.phase = Phase::Relocating;
            scene.stop_reading();
            (scene.edit.is_some(), scene.editor_port.clone())
        };
        if let Some(port) = reader {
            port.dismiss();
        }
        if !document {
            self.change().phase = Phase::Ready;
            device.cancel();
            refreeze();
            return;
        }

        let installed = device.install(Frame::Selection);
        {
            let mut scene = self.change();
            if scene.phase != Phase::Relocating {
                return;
            }
            scene.phase = Phase::Ready;
        }
        if installed {
            device.present();
            device.notice(self, Notice::SelectionPreserved);
        } else {
            // A monitor can disappear before its replacement is available.
            // Keep the document, text lease and undo stack for the next event.
            device.notice(self, Notice::ScreenUnavailable);
        }
    }
}

/// Layout is in points. Round offsets *relative to the surviving display*
/// and both edges in backing pixels, including for negative screen origins.
pub(super) fn placement(r: Raster) -> Option<Rect> {
    let screen = r.frame;
    if ![r.width, r.height, screen.width, screen.height, r.scale]
        .iter()
        .all(|n| n.is_finite() && *n > 0.)
        || !screen.x.is_finite()
        || !screen.y.is_finite()
    {
        return None;
    }
    let downscale = (r.width / (screen.width * 0.9))
        .max(r.height / (screen.height * 0.75))
        .max(1.);
    let axis = |span: f64, size: f64| {
        let pixels = (size * r.scale / downscale).round().max(1.);
        let offset = ((span * r.scale - pixels) * 0.5).round();
        (offset / r.scale, pixels / r.scale)
    };
    let (x, width) = axis(screen.width, r.width);
    let (y, height) = axis(screen.height, r.height);
    Some(Rect::new(screen.x + x, screen.y + y, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{edit::Edit, scene::freeze::Camera};
    use std::cell::Cell;

    #[test]
    fn mixed_backing_scales_preserve_whole_pixels_on_a_rotated_screen() {
        for scale in [1., 1.5, 2.] {
            let r = Raster {
                frame: Rect::new(-1080., -701., 1080., 1920.),
                width: 3851.,
                height: 1763.,
                scale,
            };
            let fit = placement(r).unwrap();
            assert!(fit.width <= 973. && fit.height <= 1441.);
            for edge in [fit.x - r.frame.x, fit.y - r.frame.y, fit.width, fit.height] {
                let px = edge * scale;
                assert!((px - px.round()).abs() < 1e-8);
            }
            assert!(placement(Raster { scale: 0., ..r }).is_none());
        }
    }

    struct TestCamera(Lease, Cell<u8>);
    impl Camera for TestCamera {
        fn install(&self, source: Frame) -> bool {
            assert_eq!(source, Frame::Selection);
            self.0.displays_changed(self, || panic!("reentrant freeze"));
            assert_eq!(self.1.replace(1), 0);
            true
        }
        fn present(&self) {
            assert_eq!(self.1.replace(2), 1);
        }
        fn notice(&self, _: &Lease, kind: Notice) {
            assert_eq!(kind, Notice::SelectionPreserved);
            assert_eq!(self.1.replace(3), 2);
        }
        type Pixels = ();
        fn apply(&self, _: ()) {
            unreachable!()
        }
        fn refresh(&self) {
            unreachable!()
        }
        fn crop(&self, _: super::super::freeze::Crop) {
            unreachable!()
        }
        fn cancel(&self) {
            self.1.set(4);
        }
    }

    #[test]
    fn only_an_empty_desktop_restarts_acquisition() {
        let scene = Lease::default();
        let camera = TestCamera(scene.clone(), Cell::new(0));
        scene.change().active = Some(Session::desktop());
        scene.displays_changed(&camera, || assert_eq!(camera.1.replace(0), 4));
        let edit = Edit::default();
        scene.change().edit = Some(edit.clone());
        scene.displays_changed(&camera, || unreachable!());
        assert!(scene.read().edit().unwrap().same_edit(&edit));
        assert_eq!(camera.1.get(), 3);
        assert!(scene.can_change());
    }
}
