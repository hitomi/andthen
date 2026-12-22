//! One filter for regular pages, verified anchors, and adjacent previews.
//! Rows are hydrated on demand. The adapter only supplies calendar bounds,
//! localized comparisons, and the requested data from storage.
use super::{ANY, CLIPBOARD, page_start};
use std::collections::HashSet;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Query {
    pub lower: f64,
    pub upper: f64,
    pub expected: i32,
    pub online: i32,
    pub favorites_only: bool,
    pub images_only: bool,
    pub by_date: bool,
    pub source: bool,
    pub tag: bool,
    pub status: bool,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Stamp {
    pub time: f64,
    pub copy: bool,
    pub source_match: bool,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Row {
    /// Creation stamp initially; replaced by the matched copy if one exists.
    pub stamp: Stamp,
    pub kind: i32,
    pub timeline: i32,
    pub volumes: i32,
    pub favorite: bool,
    pub image: bool,
    pub attachments: bool,
    pub details_loaded: bool,
    pub tag_match: bool,
    pub status_match: bool,
}

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Skip,
    Keep,
    Details,
    Latest,
    Matching,
    Volumes,
}

const UNREAD: i32 = 0;
const LEGACY: i32 = 1;
const FOUND: i32 = 2;
const UNMATCHED: i32 = 3;
const UNKNOWN: i32 = 0;
const READY: i32 = 1;
const MISSING: i32 = 2;

impl Row {
    pub fn set_copy(&mut self, stamp: Option<Stamp>, has_history: bool) {
        if let Some(stamp) = stamp {
            self.timeline = FOUND;
            self.stamp = stamp;
        } else {
            self.timeline = if has_history { UNMATCHED } else { LEGACY };
        }
    }
    pub fn set_missing(&mut self, missing: bool) {
        self.volumes = if missing { MISSING } else { READY };
    }
}

impl Query {
    fn matches(&self, stamp: Stamp) -> bool {
        (!self.source || stamp.source_match)
            && (!self.by_date || (self.lower <= stamp.time && stamp.time < self.upper))
    }

    pub fn first_copy(&self, events: &[Stamp]) -> Option<usize> {
        events
            .iter()
            .position(|event| event.copy && self.matches(*event))
    }

    pub fn evaluate(&self, row: Row) -> Decision {
        use Decision::*;
        let assets = row.image || row.attachments;
        if (self.expected != ANY && self.expected != row.kind)
            || (self.favorites_only && !row.favorite)
            || (self.images_only && !row.image)
            || (self.online != 0 && !assets)
            || (self.by_date && self.lower >= self.upper)
        {
            return Skip;
        }
        if self.tag || self.status {
            if !row.details_loaded {
                return Details;
            }
            if (self.tag && !row.tag_match) || (self.status && !row.status_match) {
                return Skip;
            }
        }
        if row.kind == CLIPBOARD {
            // A timeline without a matching copy is not a legacy record.
            // Never substitute creation data or a paste from another app.
            match row.timeline {
                UNREAD if self.source || self.by_date => return Matching,
                UNREAD => return Latest,
                LEGACY => {}
                FOUND if row.stamp.copy => {}
                _ => return Skip,
            }
        }
        if !self.matches(row.stamp) {
            return Skip;
        }
        if !assets {
            return Keep;
        }
        match row.volumes {
            UNKNOWN => Volumes,
            READY if self.online != 2 => Keep,
            MISSING if self.online != 1 => Keep,
            _ => Skip,
        }
    }
}

#[repr(C)]
pub struct Preview {
    pub total: usize,
    pub cursor: usize,
    pub remaining: usize,
    pub backwards: bool,
    pub can_wrap: bool,
    pub needs_page: bool,
}

impl Preview {
    pub fn advance(&mut self, indices: &mut [usize]) -> usize {
        if self.needs_page || self.cursor >= self.total || self.remaining >= self.total {
            return 0;
        }
        let limit = self.remaining.min(indices.len());
        for (index, slot) in indices[..limit].iter_mut().enumerate() {
            let boundary = if self.backwards {
                self.cursor == 0
            } else {
                self.cursor + 1 == self.total
            };
            if boundary && !self.can_wrap {
                self.needs_page = true;
                return index;
            }
            self.cursor = match (self.backwards, boundary) {
                (true, true) => self.total - 1,
                (true, false) => self.cursor - 1,
                (false, true) => 0,
                (false, false) => self.cursor + 1,
            };
            *slot = self.cursor;
            self.remaining -= 1;
        }
        // A partially loaded page with a single image must still fetch.
        if !self.can_wrap && self.total == 1 {
            self.needs_page = true;
        }
        limit
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Placement {
    pub start: usize,
    pub verify: usize,
}

type Id = [u8; 16];

pub fn placement(
    ids: &[Id],
    limit: usize,
    selected: &[Id],
    cancelled: impl Fn() -> bool,
) -> Placement {
    if selected.is_empty() || ids.len() <= limit {
        return Placement::default();
    }
    let mut anchors: HashSet<_> = selected.iter().copied().collect();
    let (mut first, mut last) = (ids.len(), 0);
    for (index, id) in ids.iter().enumerate() {
        if index.is_multiple_of(1024) && cancelled() {
            return Placement::default();
        }
        if anchors.remove(id) {
            first = first.min(index);
            last = index;
            if anchors.is_empty() {
                break;
            }
        }
    }
    Placement {
        start: page_start(ids.len(), limit, first, last),
        verify: last,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    #[test]
    fn matching_requires_one_copy_with_both_source_and_date() {
        let query = Query {
            lower: 10.,
            upper: 20.,
            by_date: true,
            source: true,
            ..Query::default()
        };
        let matching = Stamp {
            time: 10.,
            copy: true,
            source_match: true,
        };
        let stamps = [
            Stamp {
                copy: false,
                ..matching
            },
            Stamp {
                time: 20.,
                ..matching
            },
            Stamp {
                source_match: false,
                ..matching
            },
            matching,
        ];
        assert_eq!(query.first_copy(&stamps), Some(3));
        let mut row = Row {
            kind: CLIPBOARD,
            stamp: stamps[0],
            ..Row::default()
        };
        assert_eq!(query.evaluate(row), Matching);
        row.timeline = LEGACY;
        assert_eq!(query.evaluate(row), Keep);
        row.timeline = 3;
        assert_eq!(query.evaluate(row), Skip);
        row.timeline = FOUND;
        for (index, stamp) in stamps.into_iter().enumerate() {
            row.stamp = stamp;
            assert_eq!(query.evaluate(row), if index == 3 { Keep } else { Skip });
        }
    }

    #[test]
    fn reject_before_fetching_expensive_details_and_history() {
        let query = Query {
            favorites_only: true,
            online: 2,
            tag: true,
            status: true,
            ..Query::default()
        };
        let mut row = Row {
            kind: CLIPBOARD,
            attachments: true,
            ..Row::default()
        };
        assert_eq!(query.evaluate(row), Skip);
        row.favorite = true;
        assert_eq!(query.evaluate(row), Details);
        row.details_loaded = true;
        row.tag_match = true;
        assert_eq!(query.evaluate(row), Skip);
        row.status_match = true;
        assert_eq!(query.evaluate(row), Latest);
        row.timeline = LEGACY;
        assert_eq!(query.evaluate(row), Volumes);
        row.volumes = READY;
        assert_eq!(query.evaluate(row), Skip);
        row.volumes = MISSING;
        assert_eq!(query.evaluate(row), Keep);
        assert_eq!(
            Query {
                images_only: true,
                ..query
            }
            .evaluate(row),
            Skip
        );
    }

    #[test]
    fn adjacent_preview_batches_wrap_once_and_never_revisit_the_start() {
        for backwards in [false, true] {
            let mut walk = Preview {
                total: 202,
                cursor: 5,
                remaining: 201,
                backwards,
                can_wrap: true,
                needs_page: false,
            };
            let mut indices = [0; 100];
            let mut out = vec![];
            loop {
                let n = walk.advance(&mut indices);
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&indices[..n]);
            }
            assert_eq!(out.len(), 201);
            for (step, index) in out.iter().enumerate() {
                assert_eq!(
                    *index,
                    if backwards {
                        (206 - step) % 202
                    } else {
                        (6 + step) % 202
                    }
                );
            }
            for total in [1, 10] {
                let mut partial = Preview {
                    total,
                    cursor: if backwards { 0 } else { total - 1 },
                    remaining: total - 1,
                    can_wrap: false,
                    ..walk
                };
                assert_eq!(partial.advance(&mut indices[..1]), 0);
                assert!(partial.needs_page);
            }
        }
    }

    #[test]
    fn preserve_anchors_but_ignore_missing_records_and_cancelled_scans() {
        let ids: Vec<_> = (0u128..500).map(u128::to_be_bytes).collect();
        let anchors = [ids[4], ids[103], [255; 16]];
        assert_eq!(
            placement(&ids, 100, &anchors, || false),
            Placement {
                start: 4,
                verify: 103
            }
        );
        assert_eq!(
            placement(&ids, 100, &anchors, || true),
            Placement::default()
        );
        assert_eq!(
            placement(&ids, 100, &anchors[2..], || false),
            Placement::default()
        );
    }
}
