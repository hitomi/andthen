//! Audio consent and pending destination validation for a single draft.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Microphone {
    pub enabled: bool,
    pub denied: bool,
    pub waiting: bool,
}

#[repr(u8)]
pub enum Effect {
    None,
    Request,
    OpenSettings,
    CancelCheck,
}

pub fn andthen_recording_mic(state: &mut Microphone, event: u8, checking: bool) -> Effect {
    match event {
        // Rechecking permission must never silently opt a take into audio.
        0..=2 if !state.waiting => {
            state.denied = event == 2;
            if state.enabled && event != 1 {
                state.enabled = false;
                return Effect::CancelCheck;
            }
        }
        3 if checking || state.waiting => {}
        3 if state.denied => return Effect::OpenSettings,
        3..=5 if !checking => {
            let enable = event == 5 || (event == 3 && !state.enabled);
            *state = Microphone {
                waiting: enable,
                ..Default::default()
            };
            if enable {
                return Effect::Request;
            }
        }
        6 | 7 if state.waiting => {
            state.waiting = false;
            state.enabled = event == 6;
            state.denied = !state.enabled;
        }
        8 => state.waiting = false,
        _ => {}
    }
    Effect::None
}

use andthen_core::recording::draft::{Draft, Plan, matches};

/// Pending disk access belongs to one exact choice of target, privacy options
/// and folder. Even changing a choice and undoing it retires that operation.
#[repr(C)]
#[derive(Default)]
pub struct Confirmation {
    plan: Plan,
    generation: u64,
    pending: bool,
}

pub fn andthen_recording_prepare(state: &mut Confirmation, draft: Draft, plan: Plan) -> u64 {
    if state.pending || !matches(draft, plan) {
        return 0;
    }
    state.generation = state.generation.wrapping_add(1).max(1);
    state.plan = plan;
    state.pending = true;
    state.generation
}

pub fn andthen_recording_cancel_check(state: &mut Confirmation) {
    state.pending = false;
}

pub fn andthen_recording_confirm(state: &mut Confirmation, generation: u64, draft: Draft) -> bool {
    if !state.pending || generation != state.generation {
        return false;
    }
    state.pending = false;
    matches(draft, state.plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_core::Rect;
    #[test]
    fn stale_disk_response_does_not_consume_a_new_identical_choice() {
        let plan = Plan {
            bounds: Rect::new(0., 0., 500., 300.),
            ..Default::default()
        };
        let draft = || Draft {
            display: plan.bounds,
            scale: 2.,
            region: Rect::default(),
            window_frame: Rect::default(),
            window: 0,
            captured_owner: 0,
            options: plan.options,
            kind: 0,
            matched_display: true,
            has_region: false,
            has_window: false,
            has_owner: false,
            pin: false,
        };
        let mut state = Confirmation::default();
        let old = andthen_recording_prepare(&mut state, draft(), plan);
        andthen_recording_cancel_check(&mut state);
        let current = andthen_recording_prepare(&mut state, draft(), plan);
        assert!(!andthen_recording_confirm(&mut state, old, draft()));
        assert!(andthen_recording_confirm(&mut state, current, draft()));
        assert!(!andthen_recording_confirm(&mut state, current, draft()));
    }
}
