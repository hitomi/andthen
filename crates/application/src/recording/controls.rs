//! Shared command and callback policy for previews and live takes.
wire_event! {
    Phase {
        Preparing,
        Recording,
        StopPending,
        Stopping,
        Checking,
    }
}

impl Phase {
    pub(super) fn transition(self, started: bool) -> (Self, bool) {
        use Phase::*;
        match (self, started) {
            (Preparing, false) => (StopPending, false),
            (Recording, false) | (StopPending, true) => (Stopping, true),
            (Preparing, true) => (Recording, false),
            (Checking, true) => (Checking, true),
            _ => (self, false),
        }
    }
}

/// One toolbar belongs to one preview or live take. Completing a frame can
/// outlive either stage without reviving its shortcuts or success indicator.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Toolbar {
    pub(super) active: bool,
    pub(super) choosing: bool,
    pub(super) capturing: bool,
    pub(super) saved: bool,
}

wire_event! {
    Command {
        Choose,
        Return,
        Capture,
        Saved,
        Failed,
        Dismiss,
        Invalidate,
    }
}

#[repr(C)]
#[derive(Default)]
pub struct Gate {
    pub(super) recording: bool,
    pub(super) saving: bool,
    pub(super) checking: bool,
    pub(super) requesting: bool,
    pub(super) ready: bool,
}

#[repr(C)]
pub struct Actions {
    pub(super) toggle: bool,
    pub(super) snapshot: bool,
}

pub fn andthen_recording_actions(toolbar: Toolbar, gate: Gate) -> Actions {
    let enabled = toolbar.active && !toolbar.choosing && !gate.saving && !gate.checking;
    Actions {
        toggle: enabled && (gate.recording || (gate.ready && !gate.requesting)),
        snapshot: enabled && gate.ready && !toolbar.capturing,
    }
}

/// Return the lifetime in ms of a newly displayed acknowledgement.
pub fn andthen_recording_command(toolbar: &mut Toolbar, command: u8) -> u16 {
    let Ok(command) = Command::try_from(command) else {
        return 0;
    };
    use Command::*;
    if toolbar.active {
        match command {
            Choose => toolbar.choosing = true,
            Return => toolbar.choosing = false,
            Capture if !toolbar.choosing && !toolbar.capturing => {
                toolbar.saved = false;
                toolbar.capturing = true;
            }
            Saved | Failed if toolbar.capturing => {
                toolbar.capturing = false;
                toolbar.saved = matches!(command, Saved);
                if toolbar.saved {
                    return 850;
                }
            }
            Dismiss => toolbar.saved = false,
            Invalidate => *toolbar = Toolbar::default(),
            _ => {}
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_in_flight_allows_stop_but_cannot_revive_retired_toolbar() {
        let mut bar = Toolbar {
            active: true,
            ..Default::default()
        };
        let gate = || Gate {
            recording: true,
            ready: true,
            ..Default::default()
        };
        andthen_recording_command(&mut bar, Command::Capture as u8);
        let actions = andthen_recording_actions(bar, gate());
        assert!(actions.toggle && !actions.snapshot);
        andthen_recording_command(&mut bar, Command::Invalidate as u8);
        assert_eq!(andthen_recording_command(&mut bar, Command::Saved as u8), 0);
        let actions = andthen_recording_actions(bar, gate());
        assert!(!actions.toggle && !actions.snapshot && !bar.saved);
    }
}
