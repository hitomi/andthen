//! File evidence belongs to one writer. A path alone cannot identify a movie:
//! its device may be remounted, it can be replaced with a link, or a delayed
//! recording callback can arrive after a different movie has appeared.

/// Unix adapters supply a device and inode, other adapters may need a full
/// 128-bit file number. These are object identities, not immutable snapshots:
/// length, times and media headers legitimately change while appending.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Object {
    volume: u64,
    high: u64,
    low: u64,
}

#[repr(C)]
#[derive(Default)]
pub struct Writer {
    object: Object,
    next_attempt: u8,
    pub(super) started: bool,
    ended: bool,
    pub(super) bound: bool,
    reviewed: bool,
    pub(super) changed: bool,
}

impl Object {
    pub(super) fn identity(&self) -> (u64, u64) {
        (self.volume, self.low)
    }

    pub(super) fn new(volume: u64, inode: u64) -> Self {
        Self {
            volume,
            high: 0,
            low: inode,
        }
    }
}

wire_event! {
    Event {
        Started,
        Retry,
        Missing,
        Discovered,
        Invalid,
        Ended,
        Validate,
        Reject,
        Register,
    }
}

#[repr(u8)]
pub enum Instruction {
    Idle,
    Probe,
    Wait,
    Accept,
    Refuse,
}

#[repr(C)]
pub struct Step {
    pub(super) instruction: Instruction,
    pub(super) delay_ms: u16,
}

impl Writer {
    pub(super) fn accepts(&mut self, object: Object) -> bool {
        self.started
            && self.ended
            && matches!(
                self.apply(Event::Register, object).instruction,
                Instruction::Accept
            )
    }

    fn binding(&self) -> bool {
        self.started && !self.bound && !self.ended && !self.changed
    }

    pub(super) fn apply(&mut self, event: Event, object: Object) -> Step {
        use Event::*;
        use Instruction::*;
        const RETRIES: [u16; 9] = [2, 4, 8, 16, 32, 64, 125, 250, 500];
        let mut delay_ms = 0;
        let instruction = match event {
            Started if !self.started && !self.ended => {
                self.started = true;
                Probe
            }
            Retry if self.binding() => Probe,
            Missing if self.binding() && usize::from(self.next_attempt) < RETRIES.len() => {
                delay_ms = RETRIES[usize::from(self.next_attempt)];
                self.next_attempt += 1;
                Wait
            }
            Discovered if self.binding() => {
                self.object = object;
                self.bound = true;
                Idle
            }
            Invalid if self.binding() => {
                self.changed = true;
                Refuse
            }
            Ended => {
                self.ended = true;
                Idle
            }
            Validate if !self.changed && self.bound && self.object == object => {
                self.reviewed = true;
                Accept
            }
            Validate | Reject => {
                // A failed review permanently disqualifies this writer, even
                // if a later check finds its old path and inode restored.
                self.changed = true;
                Refuse
            }
            Register if self.reviewed && !self.changed && self.object == object => Accept,
            Register => Refuse,
            _ => Idle,
        };
        Step {
            instruction,
            delay_ms,
        }
    }
}

// A newly finalized MP4 may only acquire its header after the first review.
// Retry only the writer's result. Catalog reads pass an explicit empty plan.
#[repr(C)]
#[derive(Default)]
pub struct Probe {
    retries: usize,
}
impl Probe {
    pub(super) fn retry_after(&mut self) -> Option<u16> {
        let step = andthen_movie_probe(self, Evidence::NoFrame as u8, -1);
        matches!(step.action, ProbeAction::Decode).then_some(step.delay_ms)
    }
}

wire_event! {
    Evidence {
        Start,
        NoFrame,
        DirectoryAvailable,
        DirectoryOffline,
        FilePresent,
        FileMissing,
    }
}

#[repr(u8)]
pub enum ProbeAction {
    Decode,
    InspectDirectory,
    InspectFile,
    Offline,
    Missing,
    Unreadable,
}

#[repr(C)]
pub struct ProbeStep {
    retry: usize,
    delay_ms: u16,
    action: ProbeAction,
}

pub fn andthen_movie_probe(probe: &mut Probe, evidence: u8, custom_retries: i64) -> ProbeStep {
    const DELAYS: [u16; 3] = [160, 500, 1000];
    let limit = usize::try_from(custom_retries).unwrap_or(DELAYS.len());
    let mut delay_ms = 0;
    let Ok(evidence) = Evidence::try_from(evidence) else {
        return ProbeStep {
            retry: probe.retries,
            delay_ms: 0,
            action: ProbeAction::Unreadable,
        };
    };
    let action = match evidence {
        Evidence::Start => ProbeAction::Decode,
        Evidence::NoFrame if probe.retries < limit => {
            delay_ms = DELAYS.get(probe.retries).copied().unwrap_or_default();
            probe.retries += 1;
            ProbeAction::Decode
        }
        Evidence::NoFrame => ProbeAction::InspectDirectory,
        Evidence::DirectoryAvailable => ProbeAction::InspectFile,
        Evidence::DirectoryOffline => ProbeAction::Offline,
        Evidence::FilePresent => ProbeAction::Unreadable,
        Evidence::FileMissing => ProbeAction::Missing,
    };
    ProbeStep {
        retry: probe.retries,
        delay_ms,
        action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_review_cannot_be_undone_by_restoring_original_path() {
        let mut writer = Writer::default();
        let file = Object {
            volume: 1,
            high: 0,
            low: 3,
        };
        let replacement = Object { low: 4, ..file };
        writer.apply(Event::Started, file);
        writer.apply(Event::Discovered, file);
        writer.apply(Event::Ended, file);
        assert!(matches!(
            writer.apply(Event::Validate, replacement).instruction,
            Instruction::Refuse
        ));
        assert!(matches!(
            writer.apply(Event::Validate, file).instruction,
            Instruction::Refuse
        ));
        assert!(matches!(
            writer.apply(Event::Register, file).instruction,
            Instruction::Refuse
        ));
    }

    #[test]
    fn review_retries_only_the_new_movie_and_distinguishes_offline_volumes() {
        let mut probe = Probe::default();
        let no_frame = Evidence::NoFrame as u8;
        assert!(matches!(
            andthen_movie_probe(&mut probe, no_frame, 0).action,
            ProbeAction::InspectDirectory
        ));
        let retry = andthen_movie_probe(&mut probe, no_frame, -1);
        assert!(matches!(retry.action, ProbeAction::Decode));
        assert!(retry.delay_ms > 0);
        let offline = andthen_movie_probe(&mut probe, Evidence::DirectoryOffline as u8, 0);
        assert!(matches!(offline.action, ProbeAction::Offline));
    }
}
