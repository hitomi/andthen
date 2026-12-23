//! One filter for regular pages, verified anchors, and adjacent previews.
//! Rows are hydrated on demand. The adapter only supplies calendar bounds,
//! localized comparisons, and the requested data from storage.
use super::{ANY, CLIPBOARD};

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
}
