use gpui::{Modifiers, TouchPhase};

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Steps {
    pub normal: i32,
    pub fine: i32,
}

impl Default for Steps {
    fn default() -> Self {
        Self {
            normal: 10,
            fine: 1,
        }
    }
}

pub(super) fn fine_adjustment(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.shift
    }
}

impl Steps {
    pub fn step(&self, fine: bool) -> i32 {
        (if fine { self.fine } else { self.normal }).clamp(1, 100)
    }

    // Returning to coarse steps from 113% lands at 120% up or 110% down.
    pub fn advance(&self, current: i32, ticks: i32, fine: bool) -> i32 {
        let step = self.step(fine);
        let start = if ticks < 0 {
            current + step - 1
        } else {
            current
        };
        (start / step + ticks) * step
    }
}

// Trackpads send many sub-step deltas. Keep the remainder within one gesture.
#[derive(Default)]
pub(super) struct Gesture(f32);

impl Gesture {
    pub fn ticks(&mut self, delta: f32, phase: TouchPhase) -> i32 {
        if phase != TouchPhase::Moved || self.0 * delta < 0. {
            self.0 = 0.;
        }
        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            return 0;
        }
        self.0 += delta;
        let ticks = self.0.trunc();
        self.0 -= ticks;
        ticks as i32
    }
}
