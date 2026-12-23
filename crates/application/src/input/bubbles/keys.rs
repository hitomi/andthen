//! Each cycle leases the registration used at key-down. Both AppKit
//! monitors route modifier release through this one-shot state. Selection
//! gating and clipboard hints are refreshed by the same settings transaction.
use super::*;
use crate::preferences::{Profile, hotkeys::CYCLE, tools::Shortcut};
use andthen_core::input::{Event, Release, Route, andthen_input_release, andthen_input_route};

fn with_profile<T>(read: impl FnOnce(&Profile) -> T) -> Option<T> {
    let app = DesktopWorkspace::application()?;
    app.preferences.get().map(|profile| read(profile))
}

pub fn cycle_title(english: bool) -> String {
    with_profile(|profile| profile.key_title(CYCLE, english)).unwrap_or_default()
}

pub(crate) fn configure(profile: &Profile, flags: u8, hints: bool) {
    if flags & 11 == 0 || !with_profile(|active| std::ptr::eq(active, profile)).unwrap_or(false) {
        return;
    }
    let Some(d) = driver() else { return };
    if flags & 1 != 0
        && let Some(monitor) = bind(&d)
    {
        monitor.change(board::CONFIGURE, d.board.activity().generation, hints);
    }
    if flags & 8 != 0 && d.state.cycle.take().is_some() {
        d.close();
    }
    if flags & 2 != 0 {
        d.state.cancel_probe();
        if let Some(frame) = ClipboardFrame::get(d.state.frame.get())
            && let Some(t) = frame.transient.as_ref()
            && !t.special
            && !t.peek
            && !profile.allowed(true, t.bundle.as_deref().unwrap_or(""))
        {
            d.close();
        }
        d.palette(shortcut::Action::Observe);
    }
}

/// Never register for keyboard activity without control permission for the
/// exact foreground process. A dedicated bubble still needs Escape and a
/// cycle still needs modifier release if automatic selection is off.
pub fn observe_keys(bundle: Option<&str>, pid: i32, mode: i32) -> bool {
    (matches!(mode, 3 | 6) || allowed(true, bundle))
        && driver().is_some_and(|d| {
            let front = d.board.activity();
            front.pid == pid
                && front.bundle.as_deref() == bundle
                && d.board.authorized(bundle)
                && bind(&d).is_some()
        })
}

pub fn layout_changed() {
    if let Some(d) = driver() {
        d.palette(shortcut::Action::ScreenLayout);
    }
}

pub fn changed(mode: i32) {
    if let Some(d) = driver() {
        d.state.cancel_probe();
        if mode == surface::SELECTION && d.surface.mode.get() == mode && !d.processing_focus() {
            d.close();
        }
    }
}

/// Clear a transient selection before checking the old native target again.
/// Frozen queues remain tied to their original native destination.
pub fn activated(pid: i32, our_pid: i32) {
    let Some(d) = driver() else { return };
    d.state.cancel_probe();
    let owner = d.surface.owner();
    let frame = d.state.frame.get();
    let resumed = d.surface.resumed.take() == Some((frame, pid))
        && pid != our_pid
        && ClipboardFrame::is_current(frame);
    if d.state.frame.get() != frame {
        return;
    }
    let local = pid == our_pid && (d.processing_focus() || (owner.is_none() && frame == 0));
    if bind(&d).is_some() && owner != Some(pid) && !local && !resumed {
        d.close();
    }
    if bind(&d).is_some() {
        d.palette(shortcut::Action::CheckTarget);
    }
}

/// A very short press may finish before installing the global key monitor.
/// The board timer and event monitors use the same single-use cycle lease.
pub fn pulse(mode: i32, queued: bool, modifiers: u32) {
    if (queued || matches!(mode, 1..=4))
        && let Some(d) = driver()
    {
        d.palette(shortcut::Action::CheckTarget);
        if mode == andthen_core::input::CYCLE && bind(&d).is_some() {
            release_cycle(modifiers);
        }
    }
}

pub fn gesture(mut event: Gesture, mouse: Rect, modifiers: u32) {
    let Some(d) = driver() else { return };
    let key = Shortcut {
        code: event.key.into(),
        modifiers,
    };
    let Some((enabled, dedicated)) =
        with_profile(|p| (p.bubbles_enabled(), p.binding("专用复制") == Some(key)))
    else {
        return;
    };
    event.enabled = enabled;
    event.dedicated = dedicated;
    d.gesture(event, mouse);
}

impl State {
    fn release_cycle(&self, registered: Option<Shortcut>, modifiers: u32) -> Release {
        let Some(key) = self.cycle.get() else {
            return Release::Wait;
        };
        let action =
            andthen_input_release(false, registered == Some(key), modifiers, key.modifiers);
        if action != Release::Wait {
            self.cycle.take();
        }
        action
    }
}
pub fn release_cycle(modifiers: u32) {
    let Some(d) = driver() else { return };
    if d.state.cycle.get().is_none() {
        return;
    }
    let registered = with_profile(|p| p.binding(CYCLE)).flatten();
    match d.state.release_cycle(registered, modifiers) {
        Release::Wait => (),
        Release::Cancel => d.close(),
        Release::Paste => d.palette(shortcut::Action::SubmitCycle),
    }
}
/// The native event adapter reports physical keys and text composition only.
/// The current browser owns the selection, removal and search states.
pub fn palette_key(token: u64, mut event: Event, held: Shortcut) -> Route {
    let Some(d) = driver().filter(|d| d.surface.owns(token) && d.surface.mode.get() == event.mode)
    else {
        return Route::Pass;
    };
    if event.marked {
        return Route::Pass;
    }
    if d.surface.transfer.busy() {
        return if event.key == andthen_core::input::ESCAPE && !event.repeating {
            Route::Close
        } else {
            Route::Consume
        };
    }
    if event.mode == andthen_core::input::PEEK {
        let route = andthen_input_route(event);
        if matches!(route, Route::Previous | Route::Next) {
            peek::move_by(if route == Route::Previous { -1 } else { 1 });
            return Route::Consume;
        }
        return route;
    }
    event.matches_cycle = d.state.cycle.get().is_none_or(|k| k == held);
    crate::input::history::browser::key(event)
}

pub(super) fn exclude(frame: u64) {
    if let Some(frame) = ClipboardFrame::get(frame)
        && let Some(id) = frame.transient.as_ref().and_then(|t| t.bundle.as_deref())
        && !id.is_empty()
    {
        with_profile(|profile| profile.exclude_selection(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cycle_releases_only_once_and_cannot_paste_after_rebinding() {
        let state = State::default();
        let binding = Some(Shortcut {
            code: 9,
            modifiers: 0x0900,
        });
        state.cycle.set(binding);
        assert_eq!(state.release_cycle(binding, 0x0100), Release::Wait);
        assert_eq!(state.release_cycle(binding, 0), Release::Paste);
        assert_eq!(state.release_cycle(binding, 0), Release::Wait);
        state.cycle.set(binding);
        assert_eq!(state.release_cycle(None, 0), Release::Cancel);
        assert_eq!(state.release_cycle(binding, 0), Release::Wait);
    }
}
