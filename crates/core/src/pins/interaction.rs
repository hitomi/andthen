//! Desktop coordinates are global points. Only a completed user drag or a
//! resize is allowed to replace the saved anchor. Animated motion never does.
use super::session::{Activity, Display, ICON_SIDE};
use crate::{Point, Rect, graphics::layout::best_display};

#[repr(C)]
pub struct MotionChange {
    pub accept: bool,
    pub restore: bool,
    pub held: bool,
}

pub fn andthen_pin_motion(
    state: Activity,
    mode: u8,
    next: u8,
    held: bool,
    mouse_down: bool,
) -> MotionChange {
    let accept = !state.shutdown && mode != next;
    MotionChange {
        accept,
        restore: accept && next == 0 && !state.moving,
        // Don't re-enable pass-through midway through a mouse gesture.
        held: held || state.held && mouse_down,
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Default)]
pub enum GestureAction {
    #[default]
    Ignore,
    Track,
    Fold,
    Move,
    Resize,
}

#[repr(C)]
#[derive(Default)]
pub struct Gesture {
    pub action: GestureAction,
    folded: bool,
    resize: bool,
    dragging: bool,
    origin: Point,
    frame: Rect,
    revision: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pointer {
    pub point: Point,
    pub frame: Rect,
    pub revision: u64,
}

impl Gesture {
    pub fn is_dragging(&self) -> bool {
        self.dragging
    }

    fn rebase(&mut self, start: Pointer) {
        self.origin = start.point;
        self.frame = start.frame;
        self.revision = start.revision;
    }
}

pub fn andthen_pin_gesture(
    state: Activity,
    start: Pointer,
    transitioning: bool,
    resize: bool,
    double_click: bool,
) -> Gesture {
    let mut gesture = Gesture::default();
    if state.shutdown || state.hidden || state.moving || state.composing || transitioning {
        return gesture;
    }
    gesture.folded = state.folded;
    gesture.resize = resize;
    gesture.action =
        if double_click && !state.folded && !state.sampling && !state.editing && !state.writing {
            GestureAction::Fold
        } else {
            GestureAction::Track
        };
    gesture.rebase(start);
    gesture
}

#[repr(C)]
#[derive(Default)]
pub struct Drag {
    pub action: GestureAction,
    pub begin: bool,
    pub value: Point,
}

pub fn andthen_pin_drag(gesture: &mut Gesture, sample: Pointer, pressed: bool) -> Drag {
    if gesture.revision != sample.revision {
        // Never apply a delta across a monitor removal or desktop rearrangement.
        gesture.rebase(sample);
        return Drag::default();
    }
    let dx = sample.point.x - gesture.origin.x;
    let dy = sample.point.y - gesture.origin.y;
    // Polling may first observe the pointer *after* the user has released
    // and moved away. Only a sample with the button held can start a drag.
    if !gesture.dragging && (!pressed || dx.abs() + dy.abs() <= 1.) {
        return Drag {
            action: if !pressed && gesture.folded {
                GestureAction::Fold
            } else {
                GestureAction::Ignore
            },
            ..Drag::default()
        };
    }
    let begin = !gesture.dragging;
    gesture.dragging = true;
    let frame = gesture.frame;
    if gesture.resize {
        Drag {
            action: GestureAction::Resize,
            begin,
            value: Point::new(frame.width + dx, frame.height - dy),
        }
    } else {
        Drag {
            action: GestureAction::Move,
            begin,
            value: Point::new(frame.x + dx, frame.y + dy),
        }
    }
}

fn top_left(anchor: Rect, size: Point) -> Rect {
    Rect::new(anchor.x, anchor.top() - size.y, size.x, size.y)
}

pub fn andthen_pin_resize_frame(frame: Rect, size: Point, area: Rect, valid: bool) -> Rect {
    if valid {
        top_left(frame, size).fit(area)
    } else {
        Rect::default()
    }
}

/// Zoom about the pointer, expressed as fractions from the top left. Clamp
/// the scale before translating so reaching a limit never moves the anchor.
pub fn zoom_frame(
    frame: Rect,
    anchor: Point,
    factor: f64,
    area: Rect,
    video: bool,
    image: bool,
) -> Rect {
    let size = Point::new(frame.width, frame.height);
    let minimum = super::session::andthen_pin_resized(Point::default(), size, video, image);
    let min = (minimum.x / size.x).max(minimum.y / size.y).min(1.);
    let max = (area.width / size.x).min(area.height / size.y).max(1.);
    let scale = factor.clamp(min, max);
    if scale == 1. {
        return frame;
    }
    let width = size.x * scale;
    let height = size.y * scale;
    let zoomed = Rect::new(
        frame.x + anchor.x * (size.x - width),
        frame.y + (1. - anchor.y) * (size.y - height),
        width,
        height,
    );
    zoomed.fit(area)
}

#[repr(C)]
pub struct Placement {
    pub frame: Rect,
    pub preview: Rect,
    pub icon: Rect,
    pub relative: Point,
}

/// The visible preview selects the display and relative center. A smaller
/// monitor must never cause the saved full-size window to shrink on a move.
pub fn andthen_pin_placement(
    frame: Rect,
    preferred: Point,
    area: Rect,
    folded: bool,
    moved: bool,
) -> Placement {
    let visible = if moved && folded {
        frame.fit(area)
    } else if moved {
        let full = top_left(frame, preferred);
        Rect::new(
            frame.x,
            frame.top() - full.fit(area).height,
            preferred.x,
            preferred.y,
        )
        .fit(area)
    } else {
        frame
    };
    let icon = moved && folded;
    let preview = !icon && (visible.width != preferred.x || visible.height != preferred.y);
    Placement {
        frame: if icon {
            top_left(visible, preferred)
        } else {
            Rect::new(visible.x, visible.y, preferred.x, preferred.y)
        },
        icon: if icon { visible } else { Rect::default() },
        preview: if preview { visible } else { Rect::default() },
        relative: Point::new(
            (visible.x + visible.width / 2. - area.x) / area.width.max(1.),
            (visible.y + visible.height / 2. - area.y) / area.height.max(1.),
        ),
    }
}

pub fn andthen_pin_icon(content: Rect, home: Rect, animated: bool) -> Rect {
    top_left(
        if animated { home } else { content },
        Point::new(ICON_SIDE, ICON_SIDE),
    )
}

pub fn visible_icon(content: Rect, proposed: Rect, displays: &[Display]) -> Rect {
    if displays.is_empty() {
        return proposed;
    }
    if displays
        .iter()
        .any(|s| s.area.encloses(proposed) && s.area.intersection(content).is_some())
    {
        return proposed;
    }
    let bounds = displays.iter().map(|s| s.bounds).collect::<Vec<_>>();
    best_display(content, &bounds).map_or(proposed, |i| {
        andthen_pin_icon(content, content, false).fit(displays[i].area)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressing_a_pin_does_not_start_moving_or_resizing_it() {
        let start = Pointer {
            frame: Rect::new(-120.5, 27.5, 300.5, 91.5),
            point: Point::new(150., 45.),
            revision: 0,
        };
        let jitter = Pointer {
            point: Point::new(150.5, 45.5),
            ..start
        };
        for resize in [false, true] {
            let mut g = andthen_pin_gesture(Activity::default(), start, false, resize, false);
            for pressed in [true, false] {
                let drag = andthen_pin_drag(&mut g, jitter, pressed);
                assert!(matches!(drag.action, GestureAction::Ignore) && !g.is_dragging());
            }
            let mut g = andthen_pin_gesture(Activity::default(), start, false, resize, false);
            let moved = Pointer {
                point: Point::new(152., 46.),
                ..start
            };
            assert!(matches!(
                andthen_pin_drag(&mut g, moved, false).action,
                GestureAction::Ignore
            ));
            let mut g = andthen_pin_gesture(Activity::default(), start, false, resize, false);
            assert!(andthen_pin_drag(&mut g, moved, true).begin && g.is_dragging());
            assert!(!andthen_pin_drag(&mut g, moved, false).begin);
        }
    }

    #[test]
    fn wheel_keeps_the_pointer_fixed_and_respects_size_limits() {
        let area = Rect::new(-900., -200., 900., 700.);
        let frame = Rect::new(-650., 100., 200., 100.);
        let at = Point::new(0.25, 0.75);
        let zoom = |r, k| zoom_frame(r, at, k, area, false, true);
        let larger = zoom(frame, 2.);
        assert_eq!(larger, Rect::new(-700., 75., 400., 200.));
        assert_eq!(zoom(larger, 0.5), frame);
        let small = zoom(frame, 0.01);
        assert_eq!((small.width, small.height), (60., 30.));
        assert_eq!(zoom(small, 0.9), small);
        let tiny = Rect::new(-650., 100., 22., 11.);
        assert_eq!(zoom(tiny, 0.9), tiny);
        let large = zoom(frame, 10.);
        assert!(area.encloses(large));
        assert_eq!(large.width, 900.);
        assert_eq!(zoom(large, 1.1), large);
        assert_eq!(zoom_frame(frame, at, 0.1, area, true, false).height, 96.);
        assert_eq!(zoom_frame(frame, at, 0.1, area, false, false).width, 154.);
    }
}
