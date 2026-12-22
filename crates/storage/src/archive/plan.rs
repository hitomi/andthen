//! The adapter pins a WAL reader and reserves the selected volume IDs while
//! still holding the catalog lock. All physical calls run after releasing it.
//! A failure anywhere in a backup stops publication. Restore is per volume.

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Volume {
    pub(super) count: i64,
    // Live volume header (backup), or adjacent file present (restore).
    pub(super) available: bool,
    pub(super) sealed: bool,
    pub(super) checksum: bool,
    pub(super) external: bool,
    pub(super) busy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Action {
    Freeze = 1,
    Seal,
    Prepare,
    Copy,
    Recheck,
    Publish,
    Missing,
    Rejected,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub(super) struct Step {
    pub(super) action: Action,
    pub(super) index: usize,
}

impl Action {
    fn at(self, index: usize) -> Step {
        Step {
            action: self,
            index,
        }
    }
}

const BUSY: i32 = -19;
const UNSEALED: i32 = -20;
const UNAVAILABLE: i32 = -21;

pub(super) fn backup(volumes: &[Volume]) -> (i32, Vec<Step>) {
    use Action::*;
    let selected = || volumes.iter().enumerate().filter(|(_, v)| v.count > 0);
    let mut steps: Vec<_> = selected()
        .filter(|(_, v)| !v.available || (!v.sealed && v.external))
        .map(|(i, _)| Missing.at(i))
        .collect();
    if !steps.is_empty() {
        return (UNAVAILABLE, steps);
    }
    if selected().any(|(_, v)| v.busy) {
        return (BUSY, steps);
    }
    if selected().any(|(_, v)| v.sealed && !v.checksum) {
        return (UNSEALED, steps);
    }

    steps.push(Freeze.at(0));
    steps.extend(
        selected()
            .filter(|(_, v)| !v.sealed)
            .map(|(i, _)| Seal.at(i)),
    );
    steps.push(Prepare.at(0));
    steps.extend(selected().map(|(i, _)| Copy.at(i)));
    // Checking each file just after its copy would miss changes during a
    // later copy. Recheck the whole set before publishing the catalog.
    steps.extend(selected().map(|(i, _)| Recheck.at(i)));
    steps.push(Publish.at(0));
    (0, steps)
}

pub(super) fn restore(full: bool, volumes: &[Volume]) -> Vec<Step> {
    volumes
        .iter()
        .enumerate()
        .filter(|(_, v)| v.count > 0)
        .map(|(i, v)| {
            if !full || !v.available {
                Action::Missing
            } else if !v.sealed || !v.checksum {
                Action::Rejected
            } else {
                Action::Restore
            }
            .at(i)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};

    #[test]
    fn freeze_before_sealing_and_recheck_all_before_publication() {
        let live = Volume {
            count: 2,
            available: true,
            ..Volume::default()
        };
        let sealed = Volume {
            sealed: true,
            checksum: true,
            external: true,
            ..live
        };
        assert_eq!(
            backup(&[sealed, Volume::default(), live]),
            (
                0,
                vec![
                    Freeze.at(0),
                    Seal.at(2),
                    Prepare.at(0),
                    Copy.at(0),
                    Copy.at(2),
                    Recheck.at(0),
                    Recheck.at(2),
                    Publish.at(0)
                ]
            )
        );
        assert_eq!(
            backup(&[]),
            (0, vec![Freeze.at(0), Prepare.at(0), Publish.at(0)])
        );
    }

    #[test]
    fn full_backup_cannot_degrade_to_an_incomplete_archive() {
        let live = Volume {
            count: 1,
            available: true,
            ..Volume::default()
        };
        let external = Volume {
            external: true,
            ..live
        };
        let offline = Volume {
            available: false,
            ..live
        };
        assert_eq!(
            backup(&[external, live, offline]),
            (UNAVAILABLE, vec![Missing.at(0), Missing.at(2)])
        );
        assert_eq!(backup(&[Volume { busy: true, ..live }]), (BUSY, vec![]));
        assert_eq!(
            backup(&[Volume {
                sealed: true,
                ..live
            }]),
            (UNSEALED, vec![])
        );
    }

    #[test]
    fn restore_preserves_healthy_neighbors_and_ignores_unrelated_adjacent_files() {
        let good = Volume {
            count: 1,
            sealed: true,
            checksum: true,
            available: true,
            ..Volume::default()
        };
        let volumes = [
            good,
            Volume {
                checksum: false,
                ..good
            },
            Volume {
                available: false,
                ..good
            },
            good,
        ];
        assert_eq!(
            restore(true, &volumes),
            [Restore.at(0), Rejected.at(1), Missing.at(2), Restore.at(3)]
        );
        assert!(
            restore(false, &volumes)
                .iter()
                .all(|step| step.action == Missing)
        );
    }
}
