//! Resolve a user action against receipts for the current document revision.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Save,
    Copy,
    Process,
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
    pub fn prepare(self, current: i64, retry: Option<(Retry, i64)>) -> Option<Self> {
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
    pub fn retry(self) -> bool {
        matches!(self, Self::RetryCopy | Self::RetryPin | Self::RetryBoth)
    }

    pub fn copies(self) -> bool {
        matches!(
            self,
            Self::Copy | Self::RetryCopy | Self::PinAndCopy | Self::RetryBoth
        )
    }

    pub fn pins(self) -> bool {
        matches!(
            self,
            Self::Pin | Self::RetryPin | Self::PinAndCopy | Self::RetryBoth
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, Retry};
    #[test]
    fn copy_failure_never_commits_the_same_revision_twice() {
        let receipt = Some((Retry::Copy, 8));
        let replay = Copy.prepare(8, receipt).unwrap();
        assert_eq!(replay, RetryCopy);

        assert!(replay.retry() && replay.copies() && !replay.pins());
        assert_eq!(RetryCopy.prepare(9, receipt), None);
        assert_eq!(Copy.prepare(9, receipt), Some(Copy));
        assert_eq!(Save.prepare(8, receipt), Some(Save));
        assert_eq!(RetryPin.prepare(8, receipt), None);
    }
    #[test]
    fn a_pin_retry_is_bound_to_its_revision_and_destination() {
        let receipt = Some((Retry::Pin, 8));
        let replay = Pin.prepare(8, receipt).unwrap();
        assert_eq!(replay, RetryPin);

        assert!(replay.retry() && replay.pins() && !replay.copies());
        assert_eq!(RetryPin.prepare(9, receipt), None);
        assert_eq!(RetryCopy.prepare(8, receipt), None);
        assert_eq!(Copy.prepare(8, receipt), Some(Copy));
    }
    #[test]
    fn only_explicit_delivery_actions_write_to_the_clipboard() {
        for action in [Process, Ai, Export, ExportOnly, Save, Pin, RetryPin] {
            assert!(!action.copies());
        }
        assert!(PinAndCopy.pins() && PinAndCopy.copies());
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

pub enum Outcome {
    KeepClipboard,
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
            KeepClipboard => {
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
            .update(KeepClipboard, 1, -1)
            .update(CopyFailed, 1, 1);
        assert!(ready.retry_at(1));
        let changed = ready.update(Edited, 2, -1).update(CopyFailed, 2, 1);
        assert!(!changed.retry_at(2) && !changed.retry_at(1) && changed.save_only);
        let stale = ready.update(StaleOrigin, 1, -1);
        assert!(stale.export_only && stale.save_only && stale.retry.is_none());
    }
}
