//! A frozen revision has one delivery plan. The platform supplies the actual
//! clipboard, file chooser, save transaction and image encoding operations.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Save = 0,
    Copy,
    WindowCopy,
    Pin,
    Ai,
    Export,
    RetryCopy,
    ExportOnly,
    RetryPin,
    PinAndCopy,
    RetryBoth,
}

impl Action {
    pub fn decode(raw: u8) -> Option<Self> {
        use Action::*;
        [
            Save, Copy, WindowCopy, Pin, Ai, Export, RetryCopy, ExportOnly, RetryPin, PinAndCopy,
            RetryBoth,
        ]
        .get(usize::from(raw))
        .copied()
    }
    pub fn prepare(self, revision: i64, current: i64, retry: Option<(Retry, i64)>) -> Option<Self> {
        if revision != current {
            return None;
        }
        match self {
            Self::Copy | Self::RetryCopy if retry == Some((Retry::Copy, current)) => {
                Some(Self::RetryCopy)
            }
            Self::Pin | Self::RetryPin if matches!(retry, Some((Retry::Pin | Retry::Both, at)) if at == current) => {
                Some(Self::RetryPin)
            }
            Self::PinAndCopy | Self::RetryBoth if retry == Some((Retry::Both, current)) => {
                Some(Self::RetryBoth)
            }
            Self::PinAndCopy if retry == Some((Retry::Pin, current)) => Some(Self::RetryPin),
            Self::PinAndCopy if retry == Some((Retry::Copy, current)) => Some(Self::RetryCopy),
            Self::RetryCopy | Self::RetryPin | Self::RetryBoth => None,
            _ => Some(self),
        }
    }
    pub fn output(self) -> Output {
        use Action::*;
        Output {
            valid: true,
            early_copy: self == WindowCopy,
            choose_ai: self == Ai,
            write_png: matches!(self, Export | ExportOnly),
            verify_receipt: matches!(self, RetryCopy | RetryPin | RetryBoth),
            persist: !matches!(self, RetryCopy | RetryPin | RetryBoth | Ai | ExportOnly),
            copy_after: matches!(self, Copy | RetryCopy | PinAndCopy | RetryBoth),
            pin: matches!(self, Pin | RetryPin | PinAndCopy | RetryBoth),
            suspend: matches!(self, Ai | Export | ExportOnly),
            retain_focus: matches!(self, Ai | Pin | RetryPin | PinAndCopy | RetryBoth),
        }
    }
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Output {
    pub valid: bool,
    pub early_copy: bool,
    pub choose_ai: bool,
    pub write_png: bool,
    pub verify_receipt: bool,
    pub persist: bool,
    pub copy_after: bool,
    pub pin: bool,
    pub suspend: bool,
    pub retain_focus: bool,
}

#[cfg(test)]
mod tests {
    use super::{Action::*, Retry};
    #[test]
    fn copy_failure_never_commits_the_same_revision_twice() {
        let receipt = Some((Retry::Copy, 8));
        let replay = Copy.prepare(8, 8, receipt).unwrap();
        assert_eq!(replay, RetryCopy);
        let plan = replay.output();
        assert!(plan.verify_receipt && plan.copy_after && !plan.persist);
        assert_eq!(RetryCopy.prepare(9, 9, receipt), None);
        assert_eq!(Copy.prepare(8, 9, receipt), None);
        assert_eq!(Copy.prepare(9, 9, receipt), Some(Copy));
        assert_eq!(Save.prepare(8, 8, receipt), Some(Save));
        assert_eq!(RetryPin.prepare(8, 8, receipt), None);
    }
    #[test]
    fn a_pin_retry_is_bound_to_its_revision_and_destination() {
        let receipt = Some((Retry::Pin, 8));
        let replay = Pin.prepare(8, 8, receipt).unwrap();
        assert_eq!(replay, RetryPin);
        let plan = replay.output();
        assert!(plan.verify_receipt && plan.pin && !plan.persist && !plan.copy_after);
        assert_eq!(RetryPin.prepare(9, 9, receipt), None);
        assert_eq!(RetryCopy.prepare(8, 8, receipt), None);
        assert_eq!(Copy.prepare(8, 8, receipt), Some(Copy));
    }
    #[test]
    fn live_window_copies_before_storage_and_ai_waits_for_send() {
        let window = WindowCopy.output();
        assert!(window.early_copy && window.persist && !window.copy_after);
        let ai = Ai.output();
        assert!(ai.suspend && ai.choose_ai && !ai.persist && ai.retain_focus);
        assert!(!Export.output().copy_after && !Save.output().copy_after);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Retry {
    Copy,
    Pin,
    Both,
}

/// A failed destination can be retried only for the exact saved revision.
#[derive(Clone, Copy, Debug, Default)]
pub struct Delivery {
    pub retry: Option<(Retry, i64)>,
    pub save_only: bool,
    pub copy_unknown: Option<i64>,
    pub export_only: bool,
}

#[repr(u8)]
pub enum Outcome {
    CopiedText,
    Edited,
    Dismissed,
    CopyFailed,
    Exported,
    StaleOrigin,
    Failed,
    PinFailed,
    BothFailed,
    CopyUnknown,
    PinFailedCopyUnknown,
}

impl Delivery {
    pub fn update(mut self, outcome: Outcome, revision: i64, submitted: i64) -> Self {
        use Outcome::*;
        self.export_only = match outcome {
            CopiedText => {
                self.save_only = true;
                self.export_only
            }
            Edited | StaleOrigin => {
                self.copy_unknown = None;
                self.retry = None;
                matches!(outcome, StaleOrigin)
            }
            CopyUnknown | PinFailedCopyUnknown => {
                self.copy_unknown = (submitted == revision && submitted >= 0).then_some(submitted);
                self.retry = self
                    .copy_unknown
                    .filter(|_| matches!(outcome, PinFailedCopyUnknown))
                    .map(|at| (Retry::Pin, at));
                false
            }
            CopyFailed | PinFailed | BothFailed => {
                let destination = match outcome {
                    PinFailed => Retry::Pin,
                    BothFailed => Retry::Both,
                    _ => Retry::Copy,
                };
                self.retry =
                    (revision == submitted && submitted >= 0).then_some((destination, submitted));
                false
            }
            Exported | Dismissed => false,
            Failed => true,
        };
        self
    }
    pub fn retry_at(&self, revision: i64) -> bool {
        self.retry.is_some_and(|(_, id)| id == revision)
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::{Delivery, Outcome::*};
    #[test]
    fn a_new_edit_releases_the_receipt_without_overwriting_an_explicit_copy() {
        let ready = Delivery::default()
            .update(CopiedText, 1, -1)
            .update(CopyFailed, 1, 1);
        assert!(ready.retry_at(1));
        let changed = ready.update(Edited, 2, -1).update(CopyFailed, 2, 1);
        assert!(!changed.retry_at(2) && !changed.retry_at(1) && changed.save_only);
        let stale = ready.update(StaleOrigin, 1, -1);
        assert!(stale.export_only && stale.save_only && stale.retry.is_none());
    }
}
