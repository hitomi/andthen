//! Pure reference-window lifecycle. A session owns ephemeral controls;
//! only explicit user operations are allowed to change its saved anchor.
pub(super) const ICON_SIDE: f64 = 48.;
use crate::{Point, Rect, graphics::layout::best_display};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Activity {
    pub shutdown: bool,
    pub hidden: bool,
    pub folded: bool,
    pub moving: bool,
    pub editing: bool,
    pub writing: bool,
    pub composing: bool,
    pub sampling: bool,
    pub options: bool,
    pub menu: bool,
    pub held: bool,
    pub pass: bool,
    pub animated: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Access {
    pub needs_clock: bool,
    pub moving: bool,
    pub transparent: bool,
    pub controls: bool,
    pub can_fold: bool,
}

pub fn andthen_pin_access(s: Activity) -> Access {
    let visible = !s.shutdown && !s.hidden && !s.folded;
    let busy =
        s.moving || s.editing || s.writing || s.composing || s.sampling || s.options || s.menu;
    let moving = visible && s.animated && !s.held && !busy;
    let transparent = moving || (!s.folded && s.pass && !s.held && !busy);
    Access {
        needs_clock: visible && (s.animated || s.pass),
        moving,
        transparent,
        controls: visible && !transparent && !s.moving && (!s.editing || s.sampling),
        can_fold: !s.shutdown && !s.composing,
    }
}

#[repr(C)]
pub struct Checkpoint {
    pub shutdown: bool,
    pub composing: bool,
    pub editing: bool,
    pub unfinished: bool,
    pub changed: bool,
    pub pending: bool,
}

#[repr(u8)]
pub enum Save {
    Skip,
    State,
    Document,
    FinishText,
    FinishMarkup,
}

/// Only user-visible draft edits require the expensive pixel snapshot.
/// Motion and automatic display relocation never dirty the saved frame.
pub fn andthen_pin_checkpoint(state: Checkpoint) -> Save {
    if state.shutdown {
        Save::Skip
    } else if state.composing {
        Save::FinishText
    } else if state.editing && state.unfinished {
        Save::FinishMarkup
    } else if state.editing && state.changed {
        Save::Document
    } else if state.pending {
        Save::State
    } else {
        Save::Skip
    }
}

#[repr(C)]
pub struct Adjustment {
    pub font: f64,
    pub opacity: f64,
    pub icon_side: f64,
    pub valid: bool,
}
pub fn andthen_pin_restore(font: f64, opacity: f64) -> Adjustment {
    Adjustment {
        font: font.clamp(10., 48.),
        opacity: opacity.clamp(0.15, 1.),
        icon_side: ICON_SIDE,
        valid: font > 0. && font <= i32::MAX as f64 && (0.0..=1.).contains(&opacity),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Display {
    pub bounds: Rect,
    pub area: Rect,
    // Empty unless this display participated in the original capture.
    pub original: Rect,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Anchor {
    pub frame: Rect,
    pub moved_icon: Rect,
    pub moved_preview: Rect,
    pub relative: Point,
    pub has_relative: bool,
    pub home: usize,
    pub participants: usize,
}

fn offset(frame: Rect, delta: Point) -> Rect {
    Rect::new(
        frame.x + delta.x,
        frame.y + delta.y,
        frame.width,
        frame.height,
    )
}

fn fits_capture(frame: Rect, displays: &[Display]) -> bool {
    let mut lo = Point::new(f64::INFINITY, f64::INFINITY);
    let mut hi = Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut usable = false;
    for d in displays {
        lo.x = lo.x.min(d.bounds.x);
        lo.y = lo.y.min(d.bounds.y);
        hi.x = hi.x.max(d.bounds.right());
        hi.y = hi.y.max(d.bounds.top());
        // A screen crop may lie entirely inside the menu bar or dock.
        // Only a changed layout should force it into a monitor's work area.
        usable |= d.original.width > 0. && frame.intersection(d.bounds).is_some();
    }
    usable && frame.width <= hi.x - lo.x && frame.height <= hi.y - lo.y
}

impl Anchor {
    /// The display IDs have already been matched by the adapter. All
    /// participants must be present and shifted by the same global offset.
    fn capture_delta(self, home: &Display, displays: &[Display]) -> Option<Point> {
        if home.original.width <= 0. {
            return None;
        }
        let delta = Point::new(
            home.bounds.x - home.original.x,
            home.bounds.y - home.original.y,
        );
        let mut matched = 0;
        for d in displays.iter().filter(|d| d.original.width > 0.) {
            if offset(d.original, delta) != d.bounds {
                return None;
            }
            matched += 1;
        }
        (matched == self.participants).then_some(delta)
    }

    pub fn resolve(self, displays: &[Display]) -> Rect {
        if displays.is_empty() {
            return self.frame;
        }
        let bounds = displays.iter().map(|d| d.bounds).collect::<Vec<_>>();
        let target = |r| best_display(r, &bounds).map(|i| displays[i].area);
        let home = displays.get(self.home);
        let resolve = |frame: Rect| {
            if let Some(d) = home
                && self.has_relative
            {
                if let Some(delta) = self.capture_delta(d, displays) {
                    let candidate = offset(frame, delta);
                    if fits_capture(candidate, displays) {
                        return candidate;
                    }
                    return candidate.fit(d.area);
                }
                let mut fitted = frame.fit(d.area);
                fitted.x = d.area.x + self.relative.x * d.area.width - fitted.width / 2.;
                fitted.y = d.area.y + self.relative.y * d.area.height - fitted.height / 2.;
                return fitted.fit(d.area);
            }
            target(frame).map_or(frame, |area| frame.fit(area))
        };
        let anchor = if self.moved_icon.width > 0. {
            resolve(self.moved_icon)
        } else if self.moved_preview.width > 0. && home.is_none() {
            self.moved_preview
        } else {
            return resolve(self.frame);
        };
        let Some(area) = target(anchor) else {
            return self.frame;
        };
        let fitted = self.frame.fit(area);
        Rect::new(
            anchor.x,
            anchor.top() - fitted.height,
            fitted.width,
            fitted.height,
        )
        .fit(area)
    }
}

pub fn andthen_pin_resized(requested: Point, original: Point, video: bool, image: bool) -> Point {
    let ratio = original.x / original.y.max(1.);
    if video {
        let width = requested.x.max(154.).max(96. * ratio);
        return Point::new(width, width / ratio.max(0.0001));
    }
    let width = requested.x.max(if image { 60. } else { 154. });
    Point::new(
        width,
        if image {
            width / ratio.max(0.0001)
        } else {
            requested.y.max(68.)
        },
    )
}

/// Pin-base references are lowercase SHA-256 hex in every catalog version.
pub fn verified_base(hash: &[u8], bytes: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    hash.len() == 64
        && Sha256::digest(bytes)
            .iter()
            .zip(hash.as_chunks::<2>().0)
            .all(|(&byte, &pair)| pair == [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]])
}
