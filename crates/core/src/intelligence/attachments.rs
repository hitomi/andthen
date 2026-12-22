//! Plan the full request before opening or writing a volume. Rows list the
//! frozen context first and then the new prompt, in wire order. Native image
//! codecs and the volume adapter execute the plan after the borrow ends.
use std::collections::HashMap;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RequestImage {
    pub source: usize,
    pub inline_bytes: bool,
    pub snapshot: usize,
    pub action: u32,
}

pub const HISTORY: u32 = 0;
pub const ORIGINAL: u32 = 1;
pub const NEW: u32 = 2;

pub fn plan(rows: &mut [RequestImage], history: usize) -> bool {
    if history > rows.len() || rows[..history].iter().any(|r| r.source == 0) {
        return false;
    }
    let mut decoded = HashMap::new();
    for (i, row) in rows.iter_mut().enumerate() {
        // Edits can retain the original ID alongside newer in-memory bytes.
        // Never fold those into an old snapshot, even for the same source.
        let from_volume = row.source != 0 && !row.inline_bytes;
        row.snapshot = if from_volume {
            *decoded.entry(row.source).or_insert(i)
        } else {
            i
        };
        row.action = if i < history {
            HISTORY
        } else if from_volume {
            ORIGINAL
        } else {
            NEW
        };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(source: usize, inline_bytes: bool) -> RequestImage {
        RequestImage {
            source,
            inline_bytes,
            snapshot: 0,
            action: 0,
        }
    }

    #[test]
    fn volume_snapshots_are_shared_but_edits_are_isolated() {
        let mut rows = [
            image(1, false),
            image(1, false),
            image(1, true),
            image(1, false),
            image(0, true),
        ];
        assert!(plan(&mut rows, 2));
        assert_eq!(rows.map(|r| r.snapshot), [0, 0, 2, 0, 4]);
        assert_eq!(
            rows.map(|r| r.action),
            [HISTORY, HISTORY, NEW, ORIGINAL, NEW]
        );
        assert!(!plan(&mut rows, 5));
        assert!(!plan(&mut rows, 6));
    }
}
