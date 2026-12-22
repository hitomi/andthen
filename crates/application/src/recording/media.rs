//! One movie review spans a read-only deadline race, optional asynchronous
//! decoding, and (only for edits/registration) a synchronous locked commit.
//! An expired decoder cannot reach a write: it can only return a ticket.
pub(super) mod catalog;
pub mod playback;
use andthen_core::recording::movie::{Action, Plan};

wire_event! {
    Operation { Preview, CatalogPreview, Deliver, Reveal, Relink, Register, }
}

wire_event! {
    Phase { Start, Decode, Commit, Ready, NotLocal, Invalid, Offline, Missing, Changed, Deleted, Conflict, Exhausted, Failed, }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Catalog,
    Edit,
    Observe,
    Directory,
    Exists,
    Path,
    Verify,
    ConfirmFile,
    ConfirmWriter,
    Insert,
    Replace,
    Rename,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Evidence {
    Present,
    Absent,
    Row(Plan),
    Failed,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Input {
    pub local: bool,
    pub valid_path: bool,
    pub recording: bool,
    pub decoded: bool,
    pub cover: bool,
}

type Probe = Result<(), Phase>;
type Port<'a> = dyn FnMut(Step, i64) -> Evidence + 'a;

fn check(port: &mut Port<'_>, step: Step, negative: Phase) -> Probe {
    match port(step, 0) {
        Evidence::Present => Ok(()),
        Evidence::Absent => Err(negative),
        _ => Err(Phase::Failed),
    }
}

fn locate(port: &mut Port<'_>) -> Probe {
    check(port, Step::Directory, Phase::Offline)?;
    check(port, Step::Exists, Phase::Missing)
}

fn verify(port: &mut Port<'_>) -> Probe {
    match port(Step::Verify, 0) {
        Evidence::Present => Ok(()),
        Evidence::Absent => {
            locate(port)?;
            Err(Phase::Changed)
        }
        _ => Err(Phase::Failed),
    }
}

fn catalog(port: &mut Port<'_>, edit: bool) -> Result<Plan, Phase> {
    match port(if edit { Step::Edit } else { Step::Catalog }, 0) {
        Evidence::Absent => Err(Phase::Deleted),
        Evidence::Row(plan) => match plan.action {
            Action::Match if !edit => Ok(plan),
            Action::Rename | Action::KeepTitle if edit => Ok(plan),
            Action::Exhausted => Err(Phase::Exhausted),
            _ => Err(Phase::Conflict),
        },
        _ => Err(Phase::Failed),
    }
}

fn deliver(port: &mut Port<'_>, reveal: bool) -> Probe {
    catalog(port, false)?;
    if reveal {
        // Revealing a damaged movie is useful, revealing a directory is not.
        locate(port)?;
        check(port, Step::Observe, Phase::Invalid)?;
    } else {
        check(port, Step::Path, Phase::Changed)?;
        verify(port)?;
    }
    catalog(port, false)?;
    Ok(())
}

impl Operation {
    fn begin(self, input: Input, port: &mut Port<'_>) -> Result<Phase, Phase> {
        if self == Self::Relink && !input.recording {
            return Err(Phase::Invalid);
        }
        if !input.local {
            return Err(Phase::NotLocal);
        }
        if !input.valid_path {
            return Err(Phase::Invalid);
        }
        match self {
            Self::Register => Ok(Phase::Commit),
            Self::Deliver | Self::Reveal => {
                deliver(port, self == Self::Reveal)?;
                Ok(Phase::Ready)
            }
            Self::Preview | Self::Relink | Self::CatalogPreview => {
                if self == Self::CatalogPreview {
                    catalog(port, false)?;
                }
                match port(Step::Observe, 0) {
                    Evidence::Present => Ok(Phase::Decode),
                    Evidence::Absent => {
                        locate(port)?;
                        Err(Phase::Invalid)
                    }
                    _ => Err(Phase::Failed),
                }
            }
        }
    }

    fn reviewed(self, input: Input, port: &mut Port<'_>) -> Result<Phase, Phase> {
        if !matches!(self, Self::Preview | Self::CatalogPreview | Self::Relink) {
            return Err(Phase::Invalid);
        }
        // A failed decode can itself be caused by removal or replacement.
        verify(port)?;
        if !input.decoded {
            locate(port)?;
            return Err(Phase::Invalid);
        }
        match self {
            Self::Relink if !input.cover => Err(Phase::Invalid),
            Self::Relink => Ok(Phase::Commit),
            Self::CatalogPreview => {
                deliver(port, false)?;
                Ok(Phase::Ready)
            }
            _ => Ok(Phase::Ready),
        }
    }

    fn commit(self, port: &mut Port<'_>) -> Result<Phase, Phase> {
        let (write, version) = match self {
            Self::Register => {
                check(port, Step::ConfirmWriter, Phase::Changed)?;
                (Step::Insert, 0)
            }
            Self::Relink => {
                let current = catalog(port, true)?;
                check(port, Step::ConfirmFile, Phase::Changed)?;
                let write = if current.action == Action::Rename {
                    Step::Rename
                } else {
                    Step::Replace
                };
                (write, current.version)
            }
            _ => return Err(Phase::Invalid),
        };
        if port(write, version) == Evidence::Present {
            Ok(Phase::Ready)
        } else {
            Err(Phase::Failed)
        }
    }
}

#[repr(C)]
pub struct Review {
    operation: u8,
    phase: u8,
}

impl Review {
    pub fn new(op: Operation) -> Self {
        Self {
            operation: op as u8,
            phase: Phase::Start as u8,
        }
    }
    pub fn advance(&mut self, input: Input, mut port: impl FnMut(Step, i64) -> Evidence) -> Phase {
        let phase = match (
            Operation::try_from(self.operation).ok(),
            Phase::try_from(self.phase).ok(),
        ) {
            (Some(op), Some(Phase::Start)) => op.begin(input, &mut port),
            (Some(op), Some(Phase::Decode)) => op.reviewed(input, &mut port),
            (Some(op), Some(Phase::Commit)) => op.commit(&mut port),
            _ => Err(Phase::Invalid),
        }
        .unwrap_or_else(|reason| reason);
        self.phase = phase as u8;
        phase
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Evidence::*;
    use Step::*;

    fn input() -> Input {
        Input {
            local: true,
            valid_path: true,
            recording: true,
            decoded: true,
            cover: true,
        }
    }
    fn matched() -> Evidence {
        Row(Plan {
            action: Action::Match,
            version: 4,
        })
    }
    fn start_review(operation: Operation) -> Review {
        let mut job = Review::new(operation);
        let mut events = vec![];
        let result = job.advance(input(), |step, _| {
            events.push(step);
            match step {
                Catalog => matched(),
                Observe => Present,
                _ => panic!("unexpected {step:?}"),
            }
        });
        assert_eq!(result, Phase::Decode);
        if operation == Operation::CatalogPreview {
            assert_eq!(events, [Catalog, Observe]);
        } else {
            assert_eq!(events, [Observe]);
        }
        job
    }

    #[test]
    fn preview_classifies_withdrawn_files_even_when_decoding_fails() {
        for (dir, file, expected) in [
            (false, false, Phase::Offline),
            (true, false, Phase::Missing),
            (true, true, Phase::Changed),
        ] {
            let mut job = start_review(Operation::Preview);
            let result = job.advance(
                Input {
                    decoded: false,
                    ..input()
                },
                |step, _| match step {
                    Directory if dir => Present,
                    Exists if file => Present,
                    Verify | Directory | Exists => Absent,
                    _ => panic!(),
                },
            );
            assert_eq!(result, expected);
        }
        let mut job = start_review(Operation::Relink);
        assert_eq!(
            job.advance(
                Input {
                    cover: false,
                    ..input()
                },
                |_, _| Present
            ),
            Phase::Invalid
        );
        assert_eq!(job.advance(input(), |_, _| panic!()), Phase::Invalid);
    }

    #[test]
    fn playback_rechecks_record_around_verified_file_and_rejects_late_relink() {
        let mut job = start_review(Operation::CatalogPreview);
        let mut steps = vec![];
        let outcome = job.advance(input(), |step, _| {
            steps.push(step);
            match step {
                Catalog if steps.len() == 5 => Row(Plan {
                    action: Action::Stale,
                    version: 5,
                }),
                Catalog => matched(),
                _ => Present,
            }
        });
        assert_eq!(outcome, Phase::Conflict);
        assert_eq!(steps, [Verify, Catalog, Path, Verify, Catalog]);
        let mut job = Review::new(Operation::Deliver);
        assert_eq!(
            job.advance(input(), |step, _| match step {
                Catalog => matched(),
                Path => Absent,
                _ => panic!(),
            }),
            Phase::Changed
        );
    }

    #[test]
    fn reveal_requires_a_regular_file_and_never_decodes() {
        for (observed, expected) in [(true, Phase::Ready), (false, Phase::Invalid)] {
            let mut job = Review::new(Operation::Reveal);
            let result = job.advance(input(), |step, _| match step {
                Catalog => matched(),
                Observe if !observed => Absent,
                Observe | Directory | Exists => Present,
                _ => panic!(),
            });
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn edit_can_only_write_after_fresh_catalog_and_final_identity_check() {
        for (decision, expected) in [
            (Action::Rename, Phase::Ready),
            (Action::KeepTitle, Phase::Ready),
            (Action::Exhausted, Phase::Exhausted),
            (Action::Stale, Phase::Conflict),
        ] {
            let mut job = start_review(Operation::Relink);
            assert_eq!(
                job.advance(input(), |step, _| {
                    assert_eq!(step, Verify);
                    Present
                }),
                Phase::Commit
            );
            let mut trace = vec![];
            let result = job.advance(input(), |step, version| {
                trace.push((step, version));
                if step == Edit {
                    Row(Plan {
                        action: decision,
                        version: 5,
                    })
                } else {
                    Present
                }
            });
            assert_eq!(result, expected);
            if expected == Phase::Ready {
                let write = if decision == Action::Rename {
                    Rename
                } else {
                    Replace
                };
                assert_eq!(trace, [(Edit, 0), (ConfirmFile, 0), (write, 5)]);
            } else {
                assert_eq!(trace, [(Edit, 0)]);
            }
            assert_eq!(job.advance(input(), |_, _| panic!()), Phase::Invalid);
        }
    }

    #[test]
    fn missing_rows_or_failed_disk_probes_cannot_write_or_revive_a_record() {
        for (row_exists, expected) in [(false, Phase::Deleted), (true, Phase::Failed)] {
            let mut job = start_review(Operation::Relink);
            assert_eq!(job.advance(input(), |_, _| Present), Phase::Commit);
            let result = job.advance(input(), |step, _| match step {
                Edit if !row_exists => Absent,
                Edit => Row(Plan {
                    action: Action::Rename,
                    version: 2,
                }),
                ConfirmFile => Failed,
                _ => panic!("cannot write"),
            });
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn registration_only_inserts_the_verified_writer() {
        for accepted in [false, true] {
            let mut job = Review::new(Operation::Register);
            assert_eq!(job.advance(input(), |_, _| panic!()), Phase::Commit);
            let mut inserted = false;
            let result = job.advance(input(), |step, _| match step {
                ConfirmWriter if !accepted => Absent,
                ConfirmWriter => Present,
                Insert => {
                    inserted = true;
                    Present
                }
                _ => panic!(),
            });
            assert_eq!(inserted, accepted);
            assert_eq!(
                result,
                if accepted {
                    Phase::Ready
                } else {
                    Phase::Changed
                }
            );
        }
    }
}
