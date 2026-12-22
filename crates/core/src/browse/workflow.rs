//! Search generations, incremental scans, and mutation plans. Files, image
//! payloads and database locks stay with the adapter.
use super::{PageRange, page_batch};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Scan {
    total: usize,
    limit: usize,
    loaded: usize,
    start: usize,
    end: usize,
    filtered: bool,
    backwards: bool,
    backfill: bool,
    stopped: bool,
}

pub fn scan(
    total: usize,
    limit: usize,
    loaded: usize,
    start: usize,
    end: usize,
    filtered: bool,
    newer: bool,
) -> Scan {
    Scan {
        total,
        limit,
        loaded,
        start: start.min(total),
        end: end.min(total),
        filtered,
        backwards: newer && loaded != 0,
        backfill: loaded == 0 && start > 0,
        stopped: start > end || limit == 0,
    }
}

impl Scan {
    pub fn range(&self) -> PageRange {
        PageRange {
            start: self.start,
            end: self.end,
        }
    }
    pub fn backwards(&self) -> bool {
        self.backwards
    }

    /// Advance across every candidate, even if a deleted record did not
    /// return from storage. A lookahead hit puts the cursor back on that row.
    pub fn next_batch(&mut self) -> PageRange {
        if self.stopped || (!self.backwards && self.end == self.total) {
            if !self.backfill || (self.loaded >= self.limit && !self.filtered) {
                return PageRange { start: 0, end: 0 };
            }
            self.backwards = true;
            self.backfill = false;
            self.stopped = false;
        }
        let cursor = if self.backwards { self.start } else { self.end };
        let range = page_batch(
            self.total,
            cursor,
            self.limit,
            self.loaded,
            self.filtered,
            self.backwards,
        );
        if self.backwards {
            self.start = range.start
        } else {
            self.end = range.end
        }
        range
    }
    pub fn hit(&mut self, index: usize) -> bool {
        if self.stopped || index >= self.total {
            return false;
        }
        if self.loaded < self.limit {
            self.loaded += 1;
            return true;
        }
        if self.backwards {
            self.start = index + 1
        } else {
            self.end = index
        }
        self.stopped = true;
        false
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Request {
    pub(super) generation: u64,
    pub(super) limit: usize,
    pub(super) running: bool,
    preview: bool,
    pub(super) reuse: bool,
    pub(super) preserve: bool,
}

pub(super) fn request(
    previous: Request,
    limit: usize,
    active: bool,
    preview: bool,
    refresh: bool,
    same_filter: bool,
    delayed: bool,
) -> Request {
    Request {
        generation: previous.generation.wrapping_add(1),
        limit,
        running: active,
        preview,
        reuse: !refresh && same_filter,
        preserve: same_filter && !delayed,
    }
}
pub(super) fn finish(
    state: &mut Request,
    generation: u64,
    same_target: bool,
    success: bool,
) -> bool {
    if !state.running || state.generation != generation {
        return false;
    }
    state.running = false;
    !success || !state.preview || same_target
}

#[derive(Clone)]
pub struct Edit {
    pub(super) base: String,
    pub(super) text: String,
}
#[derive(Serialize)]
pub struct Changes {
    pub conflict: bool,
    pub comment: Option<String>,
    pub tags: Option<Vec<String>>,
}

pub fn reconcile(
    comment: Option<Edit>,
    tags: Option<Edit>,
    saved: &str,
    existing: Vec<String>,
) -> Changes {
    if let Some(edit) = &comment
        && edit.base != saved
        && edit.text != saved
    {
        return Changes {
            conflict: true,
            comment: None,
            tags: None,
        };
    }
    // Keep user spelling unchanged in the result and compare only NFC keys.
    let tags = tags.map(|edit| {
        let normalized = |s: &str| s.nfc().collect::<String>();
        let base: HashSet<_> = edit.base.split('，').map(normalized).collect();
        let mut seen = HashSet::new();
        let mut proposed = Vec::new();
        for name in edit
            .text
            .split([',', '，'])
            .map(|s| s.trim_matches(crate::whitespace))
        {
            if !name.is_empty() && seen.insert(normalized(name)) {
                proposed.push(name.to_owned())
            }
        }
        for name in existing {
            let key = normalized(&name);
            if !base.contains(&key) && seen.insert(key) {
                proposed.push(name)
            }
        }
        proposed
    });
    Changes {
        conflict: false,
        comment: comment.map(|e| e.text),
        tags,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
    pub(super) mode: String,
    pub(super) command: String,
    pub(super) frozen: Vec<Uuid>,
    pub(super) requested: Vec<Uuid>,
    pub(super) invalid: HashSet<Uuid>,
    pub(super) completed: HashSet<Uuid>,
    pub(super) tags: Vec<String>,
    pub(super) submitted: Option<Vec<String>>,
    pub(super) separator: String,
}
#[derive(Serialize)]
pub struct Writes {
    pub(super) ordered: Vec<usize>,
    pub(super) pending: Vec<usize>,
    pub(super) tags: Vec<String>,
    pub(super) initial: usize,
}
impl Batch {
    pub fn plan(self) -> Option<Writes> {
        if !super::batch::SEPARATORS.contains(&self.separator.as_str()) {
            return None;
        }
        let by_id: HashMap<_, _> = self
            .frozen
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        if by_id.len() != self.frozen.len() {
            return None;
        }
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();
        let mut pending = Vec::new();
        let mut initial = 0;
        for id in self.requested {
            if !seen.insert(id) {
                return None;
            }
            let index = *by_id.get(&id)?;
            ordered.push(index);
            if self.completed.contains(&id) {
                initial += 1
            } else if !self.invalid.contains(&id) {
                pending.push(index)
            }
        }
        let tags: Vec<_> = self
            .tags
            .iter()
            .map(|s| s.trim_matches(crate::whitespace))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let full = !pending.is_empty() && pending.len() == ordered.len();
        match (self.mode.as_str(), self.command.as_str()) {
            ("tag", "batch.tag")
                if !pending.is_empty()
                    && !tags.is_empty()
                    && self.submitted.is_none_or(|s| s == tags) => {}
            ("export", "batch.export") if !pending.is_empty() => (),
            ("export", "batch.directory") | ("export" | "ai", "batch.inspect") => (),
            ("ai", "batch.ai")
            | ("merge", "batch.copy" | "batch.note" | "batch.follow" | "batch.manage")
                if full => {}
            _ => return None,
        }
        Some(Writes {
            ordered,
            pending,
            tags,
            initial,
        })
    }
}

#[cfg(test)]
#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
enum Plan {
    Batch(Batch),
    ExportName(super::batch::ExportName),
    Freeze {
        items: Vec<Uuid>,
        chosen: HashSet<Uuid>,
        unsaved: HashSet<Uuid>,
    },
    AppendTags {
        existing: Vec<String>,
        tags: Vec<String>,
    },
}
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    Stale,
    Busy,
    Clipboard,
    Records,
}

/// Direct commands have no confirmation token. Once a sheet exists, even
/// those commands must match its complete, ordered selection.
pub fn deletion(
    requested: &[[u8; 16]],
    frozen: Option<&[[u8; 16]]>,
    request_matches: Option<bool>,
    running: bool,
    clipboard: bool,
) -> Removal {
    if requested.is_empty()
        || request_matches.is_some_and(|same| !same || frozen.is_none())
        || clipboard && frozen.is_none()
        || frozen.is_some_and(|ids| ids != requested)
    {
        Removal::Stale
    } else if running {
        Removal::Busy
    } else if clipboard {
        Removal::Clipboard
    } else {
        Removal::Records
    }
}

#[cfg(test)]
impl Plan {
    fn evaluate(self) -> Option<Vec<u8>> {
        match self {
            Self::Batch(b) => serde_json::to_vec(&b.plan()?),
            Self::Freeze {
                items,
                chosen,
                unsaved,
            } => {
                let status = if !unsaved.is_disjoint(&chosen) {
                    "unsaved"
                } else if items.is_empty()
                    || items.len() != chosen.len()
                    || items.into_iter().collect::<HashSet<_>>() != chosen
                {
                    "stale"
                } else {
                    "ready"
                };
                serde_json::to_vec(status)
            }
            Self::ExportName(name) => serde_json::to_vec(&name.plan()?),
            Self::AppendTags { mut existing, tags } => {
                let mut keys: HashSet<String> =
                    existing.iter().map(|s| s.nfc().collect()).collect();
                existing.extend(
                    tags.into_iter()
                        .filter(|tag| keys.insert(tag.nfc().collect())),
                );
                serde_json::to_vec(&existing)
            }
        }
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sparse_scan_keeps_both_lookahead_rows_for_subsequent_requests() {
        let mut scan = scan(500, 2, 0, 240, 240, true, false);
        assert_eq!(
            scan.next_batch(),
            PageRange {
                start: 240,
                end: 340
            }
        );
        assert!(scan.hit(311));
        assert_eq!(
            scan.next_batch(),
            PageRange {
                start: 340,
                end: 440
            }
        );
        assert!(scan.hit(360));
        assert!(!scan.hit(367));
        assert_eq!(
            scan.next_batch(),
            PageRange {
                start: 140,
                end: 240
            }
        );
        assert!(!scan.hit(216));
        assert_eq!(scan.next_batch(), PageRange { start: 0, end: 0 });
        assert_eq!((scan.start, scan.end), (217, 367));
    }

    #[test]
    fn superseded_request_cannot_clear_loading_or_move_preview() {
        let old = request(Request::default(), 100, true, false, true, true, true);
        let mut new = request(old, 100, true, true, false, true, false);
        let current = new.generation;
        assert!(!finish(&mut new, old.generation, true, true));
        assert!(new.running);
        assert!(!finish(&mut new, current, false, true));
        assert!(!new.running);
        assert!(!finish(&mut new, current, true, true));
    }

    #[test]
    fn retry_uses_only_frozen_pending_rows_and_original_tags() {
        let id = |n| Uuid::from_u128(n).to_string();
        let mut input = json!({"operation":"batch","command":"batch.tag","mode":"tag","frozen":[id(1),id(2),id(3),id(4)],
            "requested":[id(4),id(3),id(1)],"completed":[id(1),id(2)],"invalid":[id(3)],
            "separator":"","tags":["海岸"],"submitted":["海岸"]});
        let evaluate = |v: &serde_json::Value| {
            serde_json::from_value::<Plan>(v.clone())
                .unwrap()
                .evaluate()
                .map(|b| serde_json::from_slice::<serde_json::Value>(&b).unwrap())
        };
        let plan = evaluate(&input).unwrap();
        assert_eq!(
            plan,
            json!({"ordered":[3,2,0],"pending":[3],"tags":["海岸"],"initial":1})
        );
        input["tags"] = json!(["不同标签"]);
        assert!(evaluate(&input).is_none());
        input["tags"] = json!(["海岸"]);
        input["requested"] = json!([id(4), id(4)]);
        assert!(evaluate(&input).is_none());
        input["requested"] = json!([id(6)]);
        assert!(evaluate(&input).is_none());
    }

    #[test]
    fn rejected_comment_keeps_the_tag_update_atomic() {
        let change = || Edit {
            base: "A，B".into(),
            text: "A, C,C".into(),
        };
        let tags = || vec!["A".into(), "B".into(), "D".into()];
        let conflict = reconcile(Some(change()), Some(change()), "new", tags());
        assert!(conflict.conflict && conflict.tags.is_none());
        let merged = reconcile(None, Some(change()), "new", tags());
        assert_eq!(merged.tags.unwrap(), ["A", "C", "D"]);
    }
}
