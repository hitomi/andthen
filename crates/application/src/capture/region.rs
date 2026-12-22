//! Remember the source pixels' desktop geometry, independent of any later
//! editor zoom, crop or current monitor. Display numbers can change on wake.
use super::scene::Scene;
use andthen_core::{
    Rect,
    graphics::desktop::{Piece, Screen, andthen_capture_piece, restore},
};
use serde::{Deserialize, Serialize};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub frame: [f64; 4],
    pub scale: f64,
    pub rotation: f64,
    pub identity: [u8; 16],
}

fn rect([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::new(x, y, w, h)
}

fn valid(r: Rect) -> bool {
    r.width > 0.
        && r.height > 0.
        && [r.x, r.y, r.right(), r.top()]
            .into_iter()
            .all(f64::is_finite)
}

impl Display {
    fn screen(&self, identity: usize) -> Option<Screen> {
        let frame = rect(self.frame);
        (valid(frame) && self.scale.is_finite() && self.scale > 0. && self.rotation.is_finite())
            .then_some(Screen {
                frame,
                scale: self.scale,
                rotation: self.rotation,
                identity,
                id: 0,
            })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Region {
    selection: [f64; 4],
    displays: Vec<Display>,
}

impl Region {
    pub fn capture(r: Rect, screens: &[Display]) -> Option<Self> {
        if !valid(r) {
            return None;
        }
        let area = Self {
            selection: [r.x, r.y, r.width, r.height],
            displays: screens
                .iter()
                .filter(|s| r.intersection(rect(s.frame)).is_some())
                .copied()
                .collect(),
        };
        area.resolve(screens)?;
        Some(area)
    }
    pub fn resolve(&self, screens: &[Display]) -> Option<Rect> {
        let area = rect(self.selection);
        if !valid(area) || self.displays.is_empty() || self.displays.len() > screens.len() {
            return None;
        }
        // Match full stable identities first. Only temporary, collision-free
        // ordinals enter the core's translation and transparent-gap checks.
        let identity = |d: &Display| {
            self.displays
                .iter()
                .position(|s| s.identity == d.identity)
                .map_or(0, |i| i + 1)
        };
        let mut saved = Vec::new();
        for d in &self.displays {
            if d.identity == [0; 16] {
                return None;
            }
            let screen = d.screen(identity(d))?;
            let local = andthen_capture_piece(screen.frame, area);
            if !valid(local) {
                return None;
            }
            saved.push(Piece { screen, local });
        }
        let now = screens
            .iter()
            .map(|d| d.screen(identity(d)))
            .collect::<Option<Vec<_>>>()?;
        restore(&saved, &now, Some(area))
    }
}

impl Scene {
    pub fn set_displays(&mut self, screens: &[Display]) {
        self.displays = screens.to_vec();
        self.original = None;
    }
    pub fn region(&self) -> Option<Region> {
        self.original
            .clone()
            .or_else(|| Region::capture(self.selection(), &self.displays))
    }
    pub fn transfer_to(&self, next: &mut Scene) {
        next.edit.clone_from(&self.edit);
        next.origin = self.capture_origin();
        next.displays.clear();
        next.original = self.region();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::Profile;

    #[test]
    fn detached_window_keeps_original_negative_origin_even_after_primary_changed() {
        let screen = Display {
            frame: [-800., 40., 800., 1200.],
            scale: 2.,
            rotation: 90.,
            identity: [1; 16],
        };
        let right = Display {
            frame: [0., 0., 1600., 900.],
            scale: 1.,
            rotation: 0.,
            identity: [2; 16],
        };
        let mut scene = Scene::default();
        scene.set_displays(&[screen, right]);
        let initial = Rect::new(-25., 50., 260., 98.);
        super::super::scene::accept(&mut scene, initial);
        let mut editor = Scene::default();
        scene.transfer_to(&mut editor);
        super::super::scene::accept(&mut editor, Rect::new(0., 0., 10., 10.));
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let profile = Profile::open(&root);
        profile.remember_region(editor.region().unwrap()).unwrap();
        let region = Profile::open(&root).last_region().unwrap();
        assert_eq!(region.resolve(&[right, screen]), Some(initial));
        let moved = Display {
            frame: [0., 0., 800., 1200.],
            ..screen
        };
        let other = Display {
            frame: [800., -40., 1600., 900.],
            ..right
        };
        assert_eq!(
            region.resolve(&[other, moved]),
            Some(Rect::new(775., 10., 260., 98.))
        );
        for invalid in [
            vec![right],
            vec![right, moved],
            vec![right, screen, screen],
            vec![
                right,
                Display {
                    rotation: 0.,
                    ..screen
                },
            ],
            vec![
                right,
                Display {
                    scale: 1.,
                    ..screen
                },
            ],
        ] {
            assert!(region.resolve(&invalid).is_none());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
