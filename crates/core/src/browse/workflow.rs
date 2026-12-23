//! Search generations and mutation plans. Files, image
//! payloads and database locks stay with the adapter.
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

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
mod tests {
    use super::*;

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
