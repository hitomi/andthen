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
    if !gesture.dragging && dx.abs() + dy.abs() <= 1. {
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

// The content window, toolbar and close control have independent pointer and
// focus events. Ordering out one panel can immediately refocus another.
