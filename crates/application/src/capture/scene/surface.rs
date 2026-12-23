//! A native display contributes its identity, actual sample size and optional
//! pin coverage once. Any subsequent mode change is resolved against that
//! frozen frame, even if a pin moves or is closed while the user edits.
use super::{Lease, Phase, Scene};
use crate::capture::region::Display;
use andthen_core::{
    Point, Rect,
    graphics::desktop::{Raster, Tile, plan},
};

#[derive(Default)]
pub(super) struct Surface {
    pub(super) historical: bool,
    pub(super) picking: bool,
    pub(super) pins: bool,
    /// Latest requested rectangle while a keyboard crop is being sampled.
    pub(super) nudge: Option<Rect>,
    available: bool,
    rasters: Vec<Raster>,
    coverage: Vec<Option<Vec<Rect>>>,
}

impl Scene {
    /// Freeze all displays at once. Coverage is in bottom-up native pixels,
    /// independent of the backing scale of the screen accepting the drag.
    pub fn install_displays(
        &mut self,
        rows: impl IntoIterator<Item = (Display, Point, Option<Vec<Rect>>)>,
        available: bool,
        pins: bool,
        recovered: bool,
    ) -> bool {
        let mut surface = Surface {
            available,
            pins,
            historical: recovered,
            ..Default::default()
        };
        let mut screens = Vec::new();
        for (display, size, coverage) in rows {
            let [x, y, w, h] = display.frame;
            if !x.is_finite()
                || !y.is_finite()
                || ![w, h, size.x, size.y, display.scale]
                    .into_iter()
                    .all(|n| n.is_finite() && n > 0.)
            {
                return false;
            }
            screens.push(display);
            surface.rasters.push(Raster {
                frame: Rect::new(x, y, w, h),
                scale: display.scale,
                width: size.x,
                height: size.y,
            });
            surface.coverage.push(coverage);
        }
        if screens.is_empty() {
            return false;
        }
        if recovered && self.phase == Phase::Relocating {
            let Some(frame) = super::recovery::placement(surface.rasters[0]) else {
                return false;
            };
            self.original = self.region();
            self.origin = self.capture_origin();
            self.aim = Default::default();
            self.pointer = super::Gesture::Idle;
            self.selection = frame;
        }
        if !recovered {
            self.set_displays(&screens);
        }
        self.surface = surface;
        true
    }
}

impl Surface {
    fn affects(&self, rect: Rect) -> bool {
        if rect.width <= 0. || rect.height <= 0. {
            return false;
        }
        let mut tiles = vec![
            Tile {
                source: Rect::default(),
                native: Rect::default(),
                target: Rect::default(),
                destination: Rect::default(),
                index: 0
            };
            self.rasters.len()
        ];
        let count = plan(&self.rasters, rect, Some(&mut tiles)).count;
        tiles[..count].iter().any(|tile| {
            self.coverage[tile.index]
                .as_ref()
                .is_none_or(|areas| areas.iter().any(|r| r.intersection(tile.native).is_some()))
        })
    }
}

impl Scene {
    pub fn rasters(&self) -> &[Raster] {
        &self.surface.rasters
    }
    pub fn historical(&self) -> bool {
        self.surface.historical
    }
    pub fn picking(&self) -> bool {
        self.surface.picking
    }
    pub fn pins(&self) -> bool {
        self.surface.pins
    }
    pub fn selection(&self) -> Rect {
        self.selection
    }

    pub fn toggle_picker(&mut self) -> Option<bool> {
        if !self.idle() || (!self.historical() && self.rasters().is_empty()) {
            return None;
        }
        self.surface.picking = !self.surface.picking;
        if self.surface.picking {
            self.aim.reset_drag();
        }
        self.stop_reading();
        Some(self.picking())
    }

    pub fn stop_picker(&mut self) {
        self.surface.picking = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinsChange {
    Recompose,
    Unavailable,
    Refresh,
    Ignored,
}

impl Lease {
    pub fn switch_pins(&self) -> PinsChange {
        let mut scene = self.change();
        if !scene.idle() {
            return PinsChange::Ignored;
        }
        if scene.historical() || !scene.surface.available {
            return PinsChange::Unavailable;
        }
        scene.surface.pins = !scene.surface.pins;
        if scene.surface.affects(scene.selection) {
            scene.phase = Phase::Recomposing;
            PinsChange::Recompose
        } else {
            PinsChange::Refresh
        }
    }

    pub(super) fn finish_switch(&self, success: bool) -> bool {
        let mut scene = self.change();
        if scene.phase != Phase::Recomposing {
            return false;
        }
        if !success {
            scene.surface.pins = !scene.surface.pins;
        }
        scene.phase = Phase::Ready;
        true
    }

    pub fn toggle_picker(&self) -> Option<bool> {
        self.change().toggle_picker()?;
        let port = self.read().editor_port.clone();
        if let Some(reader) = port {
            reader.dismiss();
        }
        Some(self.read().picking())
    }

    pub fn stop_picker(&self) {
        self.change().stop_picker();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(known: bool) -> Lease {
        let scene = Lease::default();
        let screen = Display {
            frame: [-100., 0., 100., 100.],
            scale: 2.,
            rotation: 90.,
            identity: [1; 16],
        };
        let pin = Rect::new(80., 76., 16., 8.);
        assert!(scene.change().install_displays(
            [(screen, Point::new(200., 200.), known.then_some(vec![pin]))],
            true,
            false,
            false
        ));
        scene
    }

    #[test]
    fn native_frame_switch_only_invalidates_intersecting_selection() {
        let scene = Lease::default();
        let display = Display {
            frame: [-640., -480., 640., 480.],
            scale: 1.,
            rotation: 0.,
            identity: [1; 16],
        };
        assert!(scene.change().install_displays(
            [(
                display,
                Point::new(640., 480.),
                Some(vec![Rect::new(4., 10., 64., 60.)])
            )],
            true,
            false,
            false
        ));
        scene.change().selection = Rect::new(-600., -300., 120., 40.);
        assert_eq!(scene.switch_pins(), PinsChange::Refresh);
        assert!(scene.read().pins());
        scene.change().selection.y = -470.;
        assert_eq!(scene.switch_pins(), PinsChange::Recompose);
        assert!(scene.finish_switch(true));
        assert!(!scene.read().pins());
        assert_eq!(scene.toggle_picker(), Some(true));
        scene.stop_picker();
        assert!(!scene.read().picking());
    }

    #[test]
    fn recomposition_releases_the_scene_and_restores_the_mode_on_error() {
        let lease = scene(true);
        lease.change().selection = Rect::new(-80., 20., 20., 20.);
        assert_eq!(lease.switch_pins(), PinsChange::Refresh);
        lease.change().selection.x += 0.5;
        assert_eq!(lease.switch_pins(), PinsChange::Recompose);
        assert!(!lease.read().pins());
        assert_eq!(lease.toggle_picker(), None);
        assert_eq!(lease.switch_pins(), PinsChange::Ignored);
        assert!(lease.finish_switch(false));
        assert!(lease.read().pins());
        assert_eq!(lease.toggle_picker(), Some(true));
        lease.stop_picker();
        lease.stop_picker();
        assert!(!lease.read().picking());
        assert_eq!(lease.switch_pins(), PinsChange::Recompose);
        assert!(lease.finish_switch(true));
        assert!(!lease.read().pins());
    }

    #[test]
    fn pin_recomposition_is_conditional_and_rolls_back_on_failure() {
        let scene = scene(true);
        scene.change().selection = Rect::new(-80., 20., 20., 20.);
        assert_eq!(scene.switch_pins(), PinsChange::Refresh);
        assert!(scene.read().pins());
        scene.change().selection.x += 0.5;
        assert_eq!(scene.switch_pins(), PinsChange::Recompose);
        assert!(!scene.read().pins());
        assert_eq!(scene.switch_pins(), PinsChange::Ignored);
        assert!(!scene.change().begin_delivery());
        assert!(scene.finish_switch(false));
        assert!(scene.read().pins());
        assert!(!scene.finish_switch(false));
        assert_eq!(scene.switch_pins(), PinsChange::Recompose);
        assert!(scene.finish_switch(true));
        assert!(!scene.read().pins() && !scene.read().work().busy);
    }

    #[test]
    fn unknown_pin_coverage_is_conservative_and_picker_cannot_submit() {
        let scene = scene(false);
        scene.change().selection = Rect::new(-100., 0., 5., 5.);
        assert_eq!(scene.toggle_picker(), Some(true));
        assert!(scene.read().picking());
        assert!(!scene.change().begin_delivery());
        assert_eq!(scene.switch_pins(), PinsChange::Recompose);
        assert!(scene.finish_switch(true));
        assert!(scene.read().picking() && scene.read().pins());
        scene.stop_picker();
        assert!(scene.change().begin_delivery());
    }
}
