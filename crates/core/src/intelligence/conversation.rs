//! Decide which turns, model options and limits apply to an AI request.
use std::collections::HashSet;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TurnId {
    pub bytes: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ContextTurn {
    pub id: TurnId,
    pub complete: bool,
    pub has_answer: bool,
    pub excluded: bool,
    pub included: bool,
}

pub fn select(turns: &mut [ContextTurn], frozen: Option<&[TurnId]>) -> bool {
    let Some(frozen) = frozen else {
        for turn in turns {
            turn.included = turn.complete && turn.has_answer && !turn.excluded;
        }
        return true;
    };

    // A retry must reproduce the recorded sequence exactly. New answers and
    // current exclusions do not participate. Reject stale or reordered IDs.
    let wanted: HashSet<_> = frozen.iter().copied().collect();
    let mut next = frozen.iter();
    for turn in turns {
        turn.included = turn.complete && wanted.contains(&turn.id);
        if turn.included && next.next() != Some(&turn.id) {
            return false;
        }
    }
    next.next().is_none()
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct RequestPolicy {
    pub retry: bool,
    pub belongs: bool,
    pub running: bool,
    pub available: bool,
    pub same_endpoint: bool,
    pub same_model: bool,
    pub all_direct: bool,
    pub tools_direct: bool,
    pub first_question: bool,
    pub text_tool: bool,
}

#[repr(u32)]
#[derive(Debug, Eq, PartialEq, Clone, Copy)]
pub enum Route {
    Default,
    Direct,
    Replay,
    InvalidTurn,
    Unavailable,
    Changed,
}

pub fn andthen_request_route(p: RequestPolicy) -> Route {
    if p.retry && (!p.belongs || p.running) {
        return Route::InvalidTurn;
    }
    if !p.available {
        return Route::Unavailable;
    }
    if p.retry {
        // Replay copies the prior effective setting, including an absent
        // value. It must never opt older conversations into a new preference.
        return if p.same_endpoint && p.same_model {
            Route::Replay
        } else {
            Route::Changed
        };
    }
    if p.all_direct || (p.tools_direct && p.first_question && p.text_tool) {
        Route::Direct
    } else {
        Route::Default
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Size {
    pub images: isize,
    pub characters: isize,
}

#[repr(C)]
pub struct Budget {
    pub images: isize,
    pub fits_images: bool,
    pub fits_characters: bool,
}

pub fn budget(limit: Size, prompt: Size, history: impl Iterator<Item = Size>) -> Budget {
    let mut images = prompt.images as i128;
    let mut characters = prompt.characters as i128;
    for turn in history {
        images += turn.images as i128;
        characters += turn.characters as i128;
    }
    Budget {
        images: images.min(isize::MAX as i128) as isize,
        fits_images: images <= limit.images as i128,
        fits_characters: characters <= limit.characters as i128,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(id: u8) -> ContextTurn {
        ContextTurn {
            id: TurnId { bytes: [id; 16] },
            complete: true,
            has_answer: true,
            excluded: false,
            included: false,
        }
    }

    #[test]
    fn replay_ignores_current_exclusions_but_requires_original_order() {
        let mut history = [turn(1), turn(2), turn(3), turn(4)];
        let [a, b, c, _] = history.each_ref().map(|t| t.id);
        history[0].excluded = true;
        history[1].complete = false;
        history[3].has_answer = false;
        assert!(select(&mut history, None));
        assert_eq!(
            history.each_ref().map(|t| t.included),
            [false, false, true, false]
        );
        assert!(select(&mut history, Some(&[])));
        assert!(history.iter().all(|t| !t.included));
        assert!(select(&mut history, Some(&[a, c])));
        assert_eq!(
            history.each_ref().map(|t| t.included),
            [true, false, true, false]
        );
        for stale in [[c, a], [a, b], [a, a], [c, turn(5).id]] {
            assert!(!select(&mut history, Some(&stale)));
        }
    }

    #[test]
    fn retries_ignore_model_preferences_and_fail_before_dispatch() {
        let mut p = RequestPolicy {
            retry: true,
            belongs: true,
            available: true,
            same_endpoint: true,
            same_model: true,
            all_direct: true,
            ..Default::default()
        };
        assert_eq!(andthen_request_route(p), Route::Replay);
        p.same_endpoint = false;
        assert_eq!(andthen_request_route(p), Route::Changed);
        p.available = false;
        assert_eq!(andthen_request_route(p), Route::Unavailable);
        p.running = true;
        assert_eq!(andthen_request_route(p), Route::InvalidTurn);
    }

    #[test]
    fn context_budget_is_inclusive_and_does_not_wrap() {
        let size = Size {
            images: 1,
            characters: isize::MAX,
        };
        // SAFETY: empty history, then one borrowed instance.
        let exact = budget(size, size, std::iter::empty());
        assert!(exact.fits_images && exact.fits_characters);
        let over = budget(size, size, std::iter::once(size));
        assert_eq!(over.images, 2);
        assert!(!over.fits_images && !over.fits_characters);
    }
}
