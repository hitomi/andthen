//! A saved anchor can span multiple displays. A traveller is constrained to
//! one display at a time and never writes its velocity or position to disk.
use super::Window;
use andthen_core::{
    Point, Rect,
    graphics::layout::{andthen_pin_inspector, best_display},
    pins::{
        Motion, MotionTick, Trajectory,
        interaction::{MotionChange, andthen_pin_motion},
        session::{Activity, Display, andthen_pin_access},
    },
};

#[repr(C)]
pub struct Launch {
    size: Point,
    mouse: Point,
    capture: Rect,
    selection: Rect,
    index: usize,
    kind: u8,
    captured: bool,
    selected: bool,
}

#[derive(Default)]
#[repr(C)]
pub struct Destination {
    frame: Rect,
    size: Point,
    screen: usize,
    captured: bool,
}

fn best(frame: Rect, screens: &[Display]) -> usize {
    let bounds = screens.iter().map(|s| s.bounds).collect::<Vec<_>>();
    best_display(frame, &bounds).unwrap_or(screens.len())
}

impl Launch {
    pub(super) fn pin(
        size: Point,
        mouse: Point,
        selection: Option<Rect>,
        index: usize,
        kind: u8,
        screens: &[Display],
    ) -> (Rect, Point, usize) {
        let to = Self {
            size,
            mouse,
            selection: selection.unwrap_or_default(),
            selected: selection.is_some(),
            index,
            kind,
            captured: false,
            capture: Rect::default(),
        }
        .place(screens);
        (to.frame, to.size, to.screen)
    }

    fn place(self, screens: &[Display]) -> Destination {
        let mut size = self.size;
        if self.captured {
            return Destination {
                frame: self.capture,
                size,
                screen: best(self.capture, screens),
                captured: true,
            };
        }
        match self.kind {
            1 => {
                let scale = (520. / size.x.max(size.y)).min(1.);
                size = Point::new(size.x * scale, size.y * scale);
            }
            2 => {
                let aspect = size.x / size.y;
                let aspect = if aspect.is_finite() && aspect > 0. {
                    aspect.clamp(0.35, 4.)
                } else {
                    16. / 9.
                };
                let width = (480. * aspect).min(520.);
                size = Point::new(width, width / aspect);
            }
            _ => {}
        }
        if self.selected {
            let s = self.selection;
            let anchor = Rect::new(s.x - 1., s.y - 1., s.width + 2., s.height + 2.);
            let screen = best(s, screens);
            if let Some(host) = screens.get(screen)
                && host.bounds.intersection(anchor).is_some()
            {
                return Destination {
                    frame: andthen_pin_inspector(host.area, size, anchor),
                    size,
                    screen,
                    captured: false,
                };
            }
        }
        let offset = (self.index % 7) as f64 * 22.;
        let mut frame = Rect::new(
            self.mouse.x + 14. + offset,
            self.mouse.y - size.y - offset,
            size.x,
            size.y,
        );
        let screen = best(Rect::new(self.mouse.x, self.mouse.y, 0., 0.), screens);
        if let Some(host) = screens.get(screen) {
            frame = frame.fit(host.area);
        }
        Destination {
            frame,
            size,
            screen,
            captured: false,
        }
    }
}

#[derive(Default)]
pub(super) struct Travel {
    pub(super) mode: u8,
    route: Option<(Trajectory, Rect)>,
}

#[repr(C)]
pub struct Sample {
    pub(super) activity: Activity,
    pub(super) frame: Rect,
    pub(super) preferred: Point,
    pub(super) pointer: Point,
    pub(super) elapsed: f64,
    pub(super) speed: f64,
}

impl Travel {
    pub(super) fn advance(&mut self, s: Sample, screens: &[Display]) -> Option<(Rect, usize)> {
        let mode = Motion::from_code(self.mode);
        if mode == Motion::Still || !andthen_pin_access(s.activity).moving || screens.is_empty() {
            return None;
        }
        let (trajectory, display) = self.route.get_or_insert_with(|| {
            let home = best(s.frame, screens);
            (
                Trajectory::new(s.frame, s.preferred.x, s.preferred.y),
                screens[home].bounds,
            )
        });
        let target = if mode == Motion::Follow {
            screens
                .iter()
                .position(|screen| screen.bounds.contains(s.pointer))
        } else {
            None
        };
        let index = target
            .or_else(|| screens.iter().position(|screen| screen.bounds == *display))
            .unwrap_or_else(|| best(s.frame, screens));
        let screen = screens[index];
        let changed_display = *display != screen.bounds;
        if !changed_display && trajectory.resting(mode, s.pointer) {
            return None;
        }
        *display = screen.bounds;
        let next = trajectory.advance(
            mode,
            MotionTick {
                pointer: s.pointer,
                area: screen.area,
                bounds: screen.bounds,
                seconds: s.elapsed,
                speed: s.speed,
                changed_display,
            },
        );
        Some((next, index))
    }
}

pub fn andthen_pin_travel(
    window: &mut Window,
    state: Activity,
    next: u8,
    reset: bool,
) -> MotionChange {
    let travel = &mut window.travel;
    let change = andthen_pin_motion(state, travel.mode, next, state.held, false);
    if change.accept || reset {
        travel.route = None;
    }
    if change.accept {
        travel.mode = next;
    }
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    fn displays() -> [Display; 2] {
        [
            Rect::new(-800., -200., 800., 1200.),
            Rect::new(0., 0., 1200., 800.),
        ]
        .map(|bounds| Display {
            bounds,
            area: bounds,
            original: Rect::default(),
        })
    }
    #[test]
    fn activities_never_replace_the_home_display() {
        let mut travel = Travel {
            mode: 2,
            route: None,
        };
        let original = Rect::new(100., 40., 300., 150.);
        let sample = |paused| Sample {
            activity: Activity {
                animated: true,
                held: paused,
                ..Default::default()
            },
            frame: original,
            preferred: Point::new(300., 150.),
            pointer: Point::new(-650., 80.),
            elapsed: 0.05,
            speed: 1.,
        };
        assert!(travel.advance(sample(true), &displays()).is_none());
        let (frame, display) = travel.advance(sample(false), &displays()).unwrap();
        assert_eq!(display, 0);
        assert!(displays()[0].area.encloses(frame));
        assert!(travel.advance(sample(false), &displays()).is_none());
        assert_eq!(
            travel.advance(sample(false), &displays()[1..]).unwrap().1,
            0
        );
    }

    #[test]
    fn source_geometry_takes_priority_over_cursor_cascade_and_image_scale() {
        let captured = Rect::new(-500., -90., 1000., 580.);
        let launch = |use_capture| Launch {
            size: Point::new(2000., 1160.),
            mouse: Point::new(400., 700.),
            capture: captured,
            selection: Rect::default(),
            index: 1,
            kind: 1,
            captured: use_capture,
            selected: false,
        };
        assert_eq!(launch(true).place(&displays()).frame, captured);
        let next = launch(false).place(&displays());
        assert_eq!(next.screen, 1);
        assert_eq!(next.size.x, 520.);
        assert_eq!(next.frame.x, 436.);
    }
}
