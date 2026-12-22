pub mod controls;
pub mod draft;
pub mod movie;
use crate::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Display,
    Window,
    Region,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Issue {
    Missing = 1,
    Area = 2,
    Target = 3,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub target: Target,
    pub display: Rect,
    pub bounds: Rect,
    pub scale: f64,
}

impl Selection {
    /// The host verifies physical display identity, including rotation,
    /// and supplies whether the selected window has an OS identifier.
    pub fn validate(self, matched_display: bool, has_window: bool) -> Result<(), Issue> {
        if !matched_display || !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(Issue::Missing);
        }
        let region = self.bounds;
        if region.width < 16.0
            || region.height < 16.0
            || !(region.width * self.scale).is_finite()
            || !(region.height * self.scale).is_finite()
            || !self.display.encloses(region)
            || (self.target == Target::Display && self.bounds != self.display)
        {
            return Err(Issue::Area);
        }
        if (self.target == Target::Window) != has_window {
            return Err(Issue::Target);
        }
        Ok(())
    }

    pub fn accepts_window(self, actual: Rect, include_pins: bool, before_start: bool) -> bool {
        actual.width >= 16.0
            && actual.height >= 16.0
            && self.display.encloses(actual)
            && ((!include_pins && !before_start) || self.bounds == actual)
    }
}

/// Scale both axes equally and round down to codec pairs, including portrait
/// displays. One ULP avoids dropping a pair at an exact codec limit.
pub fn output_pixels(width: f64, height: f64, hevc: bool) -> (u32, u32) {
    let (long, short) = if hevc {
        (7680.0, 4320.0)
    } else {
        (4096.0, 2304.0)
    };
    let scale = 1.0_f64
        .min(long / width.max(height))
        .min(short / width.min(height));
    let even = |extent: f64| ((extent * scale / 2.0).next_up() as u32).max(1) * 2;
    (even(width), even(height))
}

/// Admission of a verified process-owned window. The host checks PID before
/// calling this rule, since the OS can reuse a window number during capture.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct OwnWindow {
    pub target_or_control: bool,
    pub pinned: bool,
    pub include_pins: bool,
    pub window_capture: bool,
    pub normal_layer: bool,
}

impl OwnWindow {
    pub fn allowed(self) -> bool {
        if self.target_or_control {
            return false;
        }
        if self.pinned {
            self.include_pins
        } else {
            !self.window_capture && self.normal_layer
        }
    }
}

#[repr(u8)]
pub enum Sound {
    Ok,
    Unexpected,
    Unknown,
    Unreadable,
    Absent,
    Gap,
    OutOfSync,
}

/// CMTime comparisons and sample decoding remain platform operations.
pub fn andthen_recording_sound(
    expected: bool,
    present: bool,
    unavailable: bool,
    gap: bool,
    synchronized: bool,
) -> Sound {
    match (expected, present) {
        (false, true) => Sound::Unexpected,
        (false, false) if unavailable || gap => Sound::Unknown,
        (false, false) => Sound::Ok,
        (true, _) if unavailable => Sound::Unreadable,
        (true, false) => Sound::Absent,
        (true, true) if gap => Sound::Gap,
        (true, true) if !synchronized => Sound::OutOfSync,
        _ => Sound::Ok,
    }
}
