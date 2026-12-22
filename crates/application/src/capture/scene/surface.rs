//! A native display contributes its identity, actual sample size and optional
//! pin coverage once. Any subsequent mode change is resolved against that
//! frozen frame, even if a pin moves or is closed while the user edits.
use super::{Effect, Phase, Scene};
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

    pub(super) fn toggle_pins(&mut self) -> Effect {
        if self.historical() || !self.surface.available {
            return Effect::PinsUnavailable;
        }
        self.surface.pins = !self.surface.pins;
        if self.surface.affects(self.selection) {
            self.phase = Phase::Recomposing;
            Effect::Recompose
        } else {
            Effect::Accepted
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinsChange {
    Recompose,
    Unavailable,
    Refresh,
    Ignored,
}

impl Scene {
    pub fn toggle_picker(&mut self) -> Option<bool> {
        let changed = self.control(super::Request {
            event: super::event::PICKER,
            editable: true,
            ..Default::default()
        });
        (changed == Effect::Accepted).then(|| self.picking())
    }
    pub fn stop_picker(&mut self) {
        self.control(super::Request {
            event: super::event::END_PICKER,
            ..Default::default()
        });
    }
}

impl super::Lease {
    pub fn switch_pins(&self) -> PinsChange {
        match self.change().control(super::Request {
            event: super::event::PINS,
            editable: true,
            ..Default::default()
        }) {
            Effect::Accepted => PinsChange::Refresh,
            Effect::PinsUnavailable => PinsChange::Unavailable,
            Effect::Recompose => PinsChange::Recompose,
            _ => PinsChange::Ignored,
        }
    }
    pub(super) fn finish_switch(&self, success: bool) -> bool {
        self.change().control(super::Request {
            event: if success {
                super::event::RECOMPOSED
            } else {
                super::event::RECOMPOSE_FAILED
            },
            ..Default::default()
        }) == Effect::Accepted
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
    use crate::capture::scene::{Request, event::*};

    fn scene(known: bool) -> Scene {
        let mut scene = Scene::default();
        let screen = Display {
            frame: [-100., 0., 100., 100.],
            scale: 2.,
            rotation: 90.,
            identity: [1; 16],
        };
        let pin = Rect::new(80., 76., 16., 8.);
        assert!(scene.install_displays(
            [(screen, Point::new(200., 200.), known.then_some(vec![pin]))],
            true,
            false,
            false
        ));
        scene
    }

    fn event(event: u32) -> Request {
        Request {
            event,
            editable: true,
            ..Default::default()
        }
    }

    #[test]
    fn native_frame_switch_only_invalidates_intersecting_selection() {
        let mut scene = Scene::default();
        let display = Display {
            frame: [-640., -480., 640., 480.],
            scale: 1.,
            rotation: 0.,
            identity: [1; 16],
        };
        assert!(scene.install_displays(
            [(
                display,
                Point::new(640., 480.),
                Some(vec![Rect::new(4., 10., 64., 60.)])
            )],
            true,
            false,
            false
        ));
        scene.selection = Rect::new(-600., -300., 120., 40.);
        assert_eq!(scene.control(event(PINS)), Effect::Accepted);
        assert!(scene.pins());
        scene.selection.y = -470.;
        assert_eq!(scene.control(event(PINS)), Effect::Recompose);
        assert_eq!(scene.control(event(RECOMPOSED)), Effect::Accepted);
        assert!(!scene.pins());
        assert_eq!(scene.toggle_picker(), Some(true));
        scene.stop_picker();
        assert!(!scene.picking());
    }

    #[test]
    fn recomposition_releases_the_scene_and_restores_the_mode_on_error() {
        let lease = super::super::Lease::default();
        *lease.change() = scene(true);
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
        let mut scene = scene(true);
        scene.selection = Rect::new(-80., 20., 20., 20.);
        assert_eq!(scene.control(event(PINS)), Effect::Accepted);
        assert!(scene.pins());
        scene.selection.x += 0.5;
        assert_eq!(scene.control(event(PINS)), Effect::Recompose);
        assert!(!scene.pins());
        assert_eq!(scene.control(event(PINS)), Effect::Ignore);
        assert_eq!(scene.control(event(COMMIT)), Effect::Ignore);
        assert_eq!(scene.control(event(RECOMPOSE_FAILED)), Effect::Accepted);
        assert!(scene.pins());
        assert_eq!(scene.control(event(RECOMPOSE_FAILED)), Effect::Ignore);
        assert_eq!(scene.control(event(PINS)), Effect::Recompose);
        assert_eq!(scene.control(event(RECOMPOSED)), Effect::Accepted);
        assert!(!scene.pins() && !scene.work().busy);
    }

    #[test]
    fn unknown_pin_coverage_is_conservative_and_picker_cannot_submit() {
        let mut scene = scene(false);
        scene.selection = Rect::new(-100., 0., 5., 5.);
        assert_eq!(scene.control(event(PICKER)), Effect::Accepted);
        assert!(scene.picking());
        assert_eq!(scene.control(event(COMMIT)), Effect::Ignore);
        assert_eq!(scene.control(event(PINS)), Effect::Recompose);
        assert_eq!(scene.control(event(RECOMPOSED)), Effect::Accepted);
        assert!(scene.picking() && scene.pins());
        assert_eq!(scene.control(event(END_PICKER)), Effect::Accepted);
        assert_eq!(scene.control(event(COMMIT)), Effect::Accepted);
    }
}
