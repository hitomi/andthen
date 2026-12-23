//! A frozen window list survives a live-window excursion. Mouse-down takes a
//! lease on the exact source and its attribution, independently of later list
//! refreshes. Picking the release display and choosing an intersecting fallback
//! use the same top-left / bottom-left boundaries as the frozen compositor.
use super::{Gesture, Phase, Scene, movie::Issue};
use andthen_core::{
    Point, Rect,
    graphics::{
        desktop::{Raster, plan},
        keyboard::Snap,
    },
};

#[derive(Clone)]
struct Window {
    id: u32,
    pid: i32,
    frame: Rect,
    pin: bool,
    name: String,
}
#[derive(Default)]
pub(super) struct Aim {
    keys: Snap,
    frozen: Vec<Window>,
    current: Vec<Window>,
    active: usize,
    display_mode: bool,
    hovered: Option<usize>,
    highlight: Option<Rect>,
    locked: Option<Window>,
    accepted: Option<Window>,
    pub(super) live: bool,
}

impl Window {
    // Resolve attribution from the same WindowServer row as the selected PID.
    // Looking up a PID later can report a different application.
    fn owner(&self) -> Option<String> {
        let name = self.name.trim();
        (self.pid > 0 && !name.is_empty()).then(|| name.to_owned())
    }
}
impl Scene {
    pub(super) fn window_origin(&self) -> Option<String> {
        self.aim.locked.as_ref().and_then(Window::owner)
    }
    pub(crate) fn capture_origin(&self) -> Option<String> {
        match &self.aim.accepted {
            Some(w) => w.owner(),
            None => self.origin.clone(),
        }
    }
    pub(super) fn recording_target(&self, ticket: u64) -> Result<super::RecordingTarget, Issue> {
        if self.phase != Phase::Recording || ticket != self.ticket || !self.suspended {
            return Err(Issue::Missing);
        }
        let window = match self.aim.accepted.as_ref() {
            Some(w) if w.pin => return Err(Issue::Reference),
            Some(w) if w.frame != self.selection || w.pid <= 0 || w.id == 0 => {
                return Err(Issue::Missing);
            }
            Some(w) => Some((w.id, w.pid)),
            None => None,
        };
        Ok(super::RecordingTarget {
            bounds: self.selection,
            window,
        })
    }
}

impl Aim {
    pub(super) fn begin(&mut self, option: bool) {
        *self = Self::default();
        self.keys.suppress_option = option;
    }
    pub(super) fn reset_drag(&mut self) {
        self.locked = None;
        self.hovered = None;
        self.highlight = None;
    }
    pub(super) fn freeze(&mut self) {
        self.live = false;
        self.current.clear();
        self.reset_drag();
    }
    fn windows(&self) -> &[Window] {
        if self.live {
            &self.current
        } else {
            &self.frozen
        }
    }
    fn hovered(&self) -> Option<&Window> {
        self.windows().get(self.hovered?)
    }
    pub(super) fn lock(&mut self) -> Rect {
        self.locked = self.hovered().cloned();
        // A full display has geometry, but never a window owner or PID.
        self.highlight.unwrap_or_default()
    }
}

#[repr(C)]
#[derive(Default)]
pub(super) struct Navigation {
    pub(super) point: Point,
    pub(super) event: u8,
    pub(super) option: bool,
    pub(super) blocked: bool,
    pub(super) repeated: bool,
}
#[repr(C)]
#[derive(Default)]
pub(super) struct View {
    pub(super) hovered: Rect,
    pub(super) preview: Rect,
    pub(super) display: usize,
    pub(super) held: bool,
    pub(super) live: bool,
    pub(super) consume: bool,
    pub(super) refresh: bool,
    pub(super) mode_changed: bool,
    pub(super) screen_changed: bool,
    pub(super) target_changed: bool,
    pub(super) skip: bool,
}
pub(super) const FLAGS: u8 = 0;
pub(super) const DOWN: u8 = 1;
pub(super) const UP: u8 = 2;
pub(super) const QUERY: u8 = 3;
pub(super) const INSTALL: u8 = 4;
pub(super) const HOVER: u8 = 5;
pub(super) const CLEAR: u8 = 6;
pub(super) const END: u8 = 7;

/// Single world-space projection shared by all displays. The compositor
/// supplies actual captured dimensions, which can differ from backing scale.
pub struct Focus {
    pub target: Rect,
    pub dimensions: Point,
    pub accepted: bool,
    pub live: bool,
}

impl Scene {
    pub fn has_target(&self) -> bool {
        self.aim.accepted.is_some()
    }
    pub fn active_monitor(&self) -> usize {
        self.aim.active
    }
    pub fn display_mode(&self) -> bool {
        self.aim.display_mode && !self.aim.live && self.selection.width <= 0.
    }
    pub(super) fn toggle_display(&mut self) {
        self.aim.display_mode = !self.aim.display_mode;
        self.aim.reset_drag();
    }

    pub fn focus(&self, rasters: &[Raster], recovered: bool) -> Focus {
        let preview = if let Gesture::Crop { preview, .. } = self.pointer {
            preview
        } else {
            None
        };
        let accepted = self.selection.width > 0. && self.selection.height > 0.;
        let target = preview
            .or(self.surface.nudge)
            .or(accepted.then_some(self.selection))
            .or(self.aim.highlight)
            .unwrap_or_default();
        let dimensions = if target.width <= 0. || target.height <= 0. {
            Point::default()
        } else if recovered {
            rasters
                .first()
                .map_or(Point::default(), |r| Point::new(r.width, r.height))
        } else {
            plan(rasters, target, None).size
        };
        Focus {
            target,
            dimensions,
            accepted,
            live: self.aim.live,
        }
    }
}

impl Scene {
    fn monitor(&self, p: Point) -> Option<usize> {
        // Physical pointer rows include the top edge and exclude the bottom
        // edge, including the shared seam of two vertically stacked screens.
        let p = Point::new(p.x, p.y.next_down());
        self.displays
            .iter()
            .position(|screen| bounds(screen.frame).contains(p))
    }

    pub(super) fn aim(&mut self, input: Navigation) -> View {
        let live = self.aim.live;
        let hover = self.aim.highlight;
        let index = self.aim.active;
        let idle = self.idle();
        let blank = !self.historical() && self.selection.width <= 0. && !self.displays.is_empty();
        let ready = idle && blank && !self.picking();
        let change = self.aim.keys.transition(
            input.event,
            input.option,
            ready,
            input.blocked,
            input.repeated,
        );
        let mut skip = change.skip;
        match input.event {
            INSTALL => {
                self.aim.active = self.monitor(input.point).unwrap_or_default();
                self.aim.keys.suppress_option &= input.option;
            }
            FLAGS | DOWN | UP => {
                self.aim.keys = change.state;
                if idle && change.refresh && change.live != live {
                    self.aim.freeze();
                    self.aim.live = change.live;
                }
            }
            HOVER if idle && blank => {
                let display = self.monitor(input.point);
                if let Some(i) = display {
                    self.aim.active = i;
                }
                skip |= self.picking();
                if self.display_mode() {
                    self.aim.hovered = None;
                    self.aim.highlight = display
                        .filter(|_| !skip)
                        .map(|i| bounds(self.displays[i].frame));
                } else {
                    self.aim.hovered = if skip || display.is_none() {
                        None
                    } else {
                        self.aim
                            .windows()
                            .iter()
                            .position(|w| (self.pins() || !w.pin) && w.frame.contains(input.point))
                    };
                    self.aim.highlight = self.aim.hovered().map(|w| w.frame);
                }
            }
            CLEAR => {
                self.aim.hovered = None;
                self.aim.highlight = None;
            }
            END => {
                // A layout change can replace the live desktop by a fitted
                // editor. Keep its accepted source before fitting changes
                // the display-space selection and revokes the window list.
                if !self.historical() && self.selection.width > 0. {
                    self.original = self.region();
                }
                self.aim = Aim::default();
            }
            QUERY | HOVER => {}
            _ => return View::default(),
        }
        let hovered = self.aim.highlight;
        let preview = if let Gesture::Crop { preview, .. } = self.pointer {
            preview.unwrap_or_default()
        } else {
            Rect::default()
        };
        View {
            hovered: hovered.unwrap_or_default(),
            preview,
            display: self.aim.active,
            held: self.aim.keys.held,
            live: self.aim.live,
            consume: change.consume,
            refresh: change.refresh && idle,
            mode_changed: self.aim.live != live,
            screen_changed: self.aim.active != index,
            target_changed: hover != hovered,
            skip,
        }
    }

    /// Native backends can submit owned facts without packing a name pool.
    pub fn load_windows(
        &mut self,
        displays: Vec<crate::capture::region::Display>,
        windows: impl IntoIterator<Item = (u32, i32, Rect, String)>,
        option: bool,
    ) {
        self.displays = displays;
        self.aim.begin(option);
        self.aim.frozen = Self::rows(windows);
    }
    /// Refresh the live list independently of the frozen list and of any
    /// pressed window. Preserve the highlight until the next hit test so a
    /// stationary pointer also repaints when its target disappears.
    pub fn observe_live(
        &mut self,
        rows: impl IntoIterator<Item = (u32, i32, Rect, String, bool)>,
        point: Point,
        option: bool,
    ) -> bool {
        if !self.aim.live || self.gesture_active() || self.toolbar().0 {
            return false;
        }
        self.aim.current = Self::window_rows(rows);
        self.aim.hovered = None;
        self.aim(Navigation {
            event: HOVER,
            point,
            option,
            ..Default::default()
        })
        .target_changed
    }
    pub fn update_live_windows(
        &mut self,
        windows: impl IntoIterator<Item = (u32, i32, Rect, String)>,
    ) {
        if self.aim.live {
            self.aim.current = Self::rows(windows);
            self.aim.hovered = None;
            self.aim.highlight = None;
        }
    }
    pub fn space(&mut self, held: bool, option: bool) -> bool {
        self.aim(Navigation {
            event: if held { DOWN } else { UP },
            option,
            ..Default::default()
        })
        .live
    }
    pub fn live(&self) -> bool {
        self.aim.live
    }
    pub fn locked_source(&self) -> Option<(u32, i32, Rect)> {
        self.aim.locked.as_ref().map(|w| (w.id, w.pid, w.frame))
    }
    fn rows(windows: impl IntoIterator<Item = (u32, i32, Rect, String)>) -> Vec<Window> {
        Self::window_rows(
            windows
                .into_iter()
                .map(|(id, pid, frame, name)| (id, pid, frame, name, false)),
        )
    }
    fn window_rows(
        windows: impl IntoIterator<Item = (u32, i32, Rect, String, bool)>,
    ) -> Vec<Window> {
        windows
            .into_iter()
            .map(|(id, pid, frame, name, pin)| Window {
                id,
                pid,
                frame,
                name,
                pin,
            })
            .collect()
    }
    pub fn frozen_windows(
        &mut self,
        windows: impl IntoIterator<Item = (u32, i32, Rect, String, bool)>,
    ) {
        self.aim.frozen = Self::window_rows(windows);
        self.aim.hovered = None;
        // Refresh keeps the selected pixels in place. Never retarget a
        // recording to a moved, closed or replaced window at those pixels.
        if let Some(old) = self.aim.accepted.take() {
            self.aim.accepted = self
                .aim
                .frozen
                .iter()
                .find(|w| {
                    w.id == old.id && w.pid == old.pid && w.frame == old.frame && w.pin == old.pin
                })
                .cloned();
        }
    }
    pub fn hover(&mut self, point: Point, option: bool) -> Rect {
        self.aim(Navigation {
            event: FLAGS,
            point,
            option,
            ..Default::default()
        });
        self.aim(Navigation {
            event: HOVER,
            point,
            option,
            ..Default::default()
        })
        .hovered
    }
    pub fn picked(&self) -> Option<(u32, i32)> {
        self.aim.accepted.as_ref().map(|w| (w.id, w.pid))
    }
    pub fn select_region(&mut self, bounds: Rect, point: Point, snapped: bool) {
        self.commit_region(bounds, Some(point), snapped)
    }
    pub(super) fn point_at(&mut self, point: Point, option: bool) -> Rect {
        self.aim(Navigation {
            event: HOVER,
            point,
            option,
            ..Default::default()
        });
        self.aim.lock()
    }

    pub(super) fn commit_region(&mut self, frame: Rect, release: Option<Point>, snapped: bool) {
        let display = release.and_then(|p| self.monitor(p));
        if let Some(i) = display {
            self.aim.active = i;
        } else if !self
            .displays
            .get(self.aim.active)
            .is_some_and(|s| bounds(s.frame).intersection(frame).is_some())
        {
            let mut best = 0.;
            for (i, s) in self.displays.iter().enumerate() {
                if let Some(r) = bounds(s.frame).intersection(frame)
                    && r.width * r.height > best
                {
                    self.aim.active = i;
                    best = r.width * r.height;
                }
            }
        }
        self.aim.accepted = if snapped {
            self.aim.locked.take().filter(|w| w.frame == frame)
        } else {
            None
        };
        self.aim.freeze();
        super::accept(self, frame);
    }
}
fn bounds([x, y, w, h]: [f64; 4]) -> Rect {
    Rect::new(x, y, w, h)
}

#[cfg(test)]
pub(super) fn live_scene() -> Scene {
    use crate::capture::region::Display;
    let mut scene = Scene::default();
    let left = Display {
        frame: [-200., -50., 200., 300.],
        rotation: 90.,
        scale: 1.,
        identity: [1; 16],
    };
    scene.set_displays(&[
        left,
        Display {
            frame: [0., 0., 300., 200.],
            rotation: 0.,
            scale: 2.,
            identity: [2; 16],
        },
    ]);
    assert!(
        scene
            .aim(Navigation {
                event: DOWN,
                ..Default::default()
            })
            .live
    );
    scene.observe_live(
        [(
            41,
            61,
            Rect::new(-180., 2., 161., 111.),
            "app".into(),
            false,
        )],
        Point::default(),
        false,
    );
    scene
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshed_windows_preserve_only_the_same_target_at_the_same_bounds() {
        for (id, pid, x, keep) in [
            (41, 61, -180., true),
            (42, 61, -180., false),
            (41, 62, -180., false),
            (41, 61, -179., false),
        ] {
            let mut scene = live_scene();
            let frame = scene.point_at(Point::new(-120., 20.), false);
            scene.commit_region(frame, None, true);
            scene.frozen_windows([(id, pid, Rect { x, ..frame }, "updated".into(), false)]);
            assert_eq!(scene.selection(), frame);
            assert_eq!(scene.has_target(), keep);
            assert_eq!(scene.capture_origin().as_deref(), keep.then_some("updated"));
            scene.frozen_windows([]);
            assert!(!scene.has_target());
        }
    }

    #[test]
    fn live_observation_tracks_stationary_pointer_and_keeps_window_ownership() {
        let lease = super::super::Lease::default();
        *lease.change() = live_scene();
        let mounted = lease.clone();
        assert!(mounted.same(&lease));
        assert!(!mounted.same(&super::super::Lease::default()));
        drop(lease);
        let p = Point::new(-130., 18.);
        let frame = Rect::new(-152., 4., 88., 80.);
        let item = |(id, pin)| (id, 123, frame, "app".to_string(), pin);
        let mut scene = mounted.change();
        assert!(scene.observe_live([item((41, true)), item((42, false))], p, false));
        assert_eq!(scene.aim.hovered().unwrap().id, 42);
        assert!(!scene.observe_live([item((49, false))], p, false));
        assert_eq!(scene.aim.hovered().unwrap().id, 49);
        assert!(scene.observe_live([], p, false));
        assert!(scene.aim.hovered().is_none());
        assert!(scene.observe_live([item((48, false))], p, false));
        scene.point_at(p, false);
        assert_eq!(scene.locked_source(), Some((48, 123, frame)));
        scene.observe_live([item((51, false))], p, false);
        assert_eq!(scene.locked_source(), Some((48, 123, frame)));
        assert!(!scene.space(false, false));
        assert!(!scene.observe_live([item((48, false))], p, false));
        assert!(scene.aim.current.is_empty());
    }

    #[test]
    fn click_owns_the_system_window_even_when_live_list_is_replaced() {
        let lease = super::super::Lease::default();
        *lease.change() = live_scene();
        let p = Point::new(-120., 20.);
        let frame = lease.change().point_at(p, false);
        assert_eq!(frame, Rect::new(-180., 2., 161., 111.));
        let scene = &mut *lease.change();
        scene.aim.current.clear();
        let view = scene.aim(Navigation {
            event: HOVER,
            point: p,
            ..Default::default()
        });
        assert!(view.target_changed && view.hovered.width == 0.);
        scene.commit_region(frame, None, true);
        let selected = scene.aim.accepted.as_ref().unwrap();
        assert_eq!(
            (selected.id, selected.pid, selected.name.as_bytes()),
            (41, 61, b"app".as_slice())
        );
        assert!(scene.aim.locked.is_none());
    }

    #[test]
    fn recording_uses_the_frozen_window_or_rejects_it_without_region_fallback() {
        let mut scene = live_scene();
        let frame = scene.point_at(Point::new(-120., 20.), false);
        scene.commit_region(frame, None, true);
        assert_eq!(scene.capture_origin().as_deref(), Some("app"));
        scene.phase = Phase::Recording;
        scene.ticket = 5;
        scene.suspended = true;
        let intent = scene.recording_target(5).unwrap();
        assert_eq!(intent.bounds, frame);
        assert_eq!(intent.window, Some((41, 61)));
        assert!(scene.recording_target(4).is_err());
        let selected = scene.aim.accepted.as_mut().unwrap();
        selected.pin = true;
        assert_eq!(scene.recording_target(5).unwrap_err(), Issue::Reference);
        let selected = scene.aim.accepted.as_mut().unwrap();
        selected.pin = false;
        selected.pid = 0;
        assert_eq!(scene.recording_target(5).unwrap_err(), Issue::Missing);
        assert!(scene.capture_origin().is_none());
        scene.aim.accepted = None;
        assert!(scene.recording_target(5).unwrap().window.is_none());
    }

    #[test]
    fn stage_reads_the_same_cross_screen_sample_size_as_the_compositor() {
        let mut scene = live_scene();
        let left = Raster {
            frame: Rect::new(-200., -50., 200., 300.),
            scale: 1.,
            width: 200.,
            height: 300.,
        };
        let right = Raster {
            frame: Rect::new(0., 0., 300., 200.),
            scale: 2.,
            width: 600.,
            height: 400.,
        };
        let rect = Rect::new(-12., 30., 33., 50.);
        scene.commit_region(rect, None, false);
        let selected = scene.focus(&[left, right], false);
        assert!(selected.accepted && !selected.live);
        assert_eq!(selected.target, rect);
        assert_eq!(selected.dimensions, Point::new(66., 100.));
        // Recovery fits the full accepted photo on one screen. Its output is
        // independent of the scale of that replacement screen.
        let recovered = Raster {
            width: 66.,
            height: 100.,
            ..left
        };
        scene.commit_region(Rect::new(-100., -30., 33., 50.), None, false);
        assert_eq!(
            scene.focus(&[recovered], true).dimensions,
            selected.dimensions
        );
    }

    #[test]
    fn release_on_seam_uses_release_screen_until_geometry_needs_a_fallback() {
        let mut scene = live_scene();
        let rect = Rect::new(-100., 10., 100., 30.);
        scene.commit_region(rect, Some(Point::new(0., 10.)), false);
        assert_eq!(scene.aim.active, 1);
        scene.commit_region(rect, None, false);
        assert_eq!(scene.aim.active, 0);
        assert!(scene.aim.accepted.is_none());
    }

    #[test]
    fn starting_shortcut_modifier_expires_and_real_option_hides_snap() {
        let mut scene = live_scene();
        let rows = std::mem::take(&mut scene.aim.current);
        scene.aim.begin(true);
        scene.aim.frozen = rows;
        let p = Point::new(-120., 20.);
        scene.aim(Navigation {
            event: INSTALL,
            point: p,
            option: true,
            ..Default::default()
        });
        assert!(scene.point_at(p, true).width > 0.);
        scene.aim(Navigation {
            event: FLAGS,
            ..Default::default()
        });
        assert_eq!(scene.point_at(p, true), Rect::default());
        assert!(scene.aim.locked.is_none());
    }
}
