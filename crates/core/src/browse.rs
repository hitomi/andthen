//! Library cursors refer to row indices, never to localized dates, rendered
//! labels or database rowids.
pub mod batch;
pub mod drafts;
pub mod navigation;
pub mod query;
pub mod workflow;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
#[repr(C)]
pub struct GridStep {
    pub offset: usize,
    pub column: usize,
    pub crossed: bool,
    pub moved: bool,
}

pub fn andthen_grid_columns(width: f64, minimum: f64, spacing: f64) -> usize {
    if !width.is_finite() || minimum <= 0. || spacing < 0. {
        return 1;
    }
    (((width + spacing) / (minimum + spacing)) as usize).max(1)
}

/// A short row does not reset the preferred column, even when the entire
/// next day consists of one item. An adjacent length of zero means end.
pub fn andthen_grid_step(
    offset: usize,
    count: usize,
    adjacent: usize,
    columns: usize,
    preferred: usize,
    continuing: bool,
    down: bool,
) -> GridStep {
    let mut step = GridStep {
        offset,
        column: preferred,
        crossed: false,
        moved: false,
    };
    if columns == 0 || offset >= count {
        return step;
    }
    let row = offset - offset % columns;
    if !continuing {
        step.column = offset % columns;
    }
    let next = if down {
        row.checked_add(columns)
    } else {
        row.checked_sub(columns)
    };
    let (start, len) = if let Some(start) = next.filter(|i| *i < count) {
        (start, count)
    } else {
        if adjacent == 0 {
            return step;
        }
        step.crossed = true;
        (
            if down {
                0
            } else {
                (adjacent - 1) / columns * columns
            },
            adjacent,
        )
    };
    step.offset = start.saturating_add(step.column).min(len - 1);
    step.moved = true;
    step
}

/// Keep an existing selection when new copies push the focus off page one.
fn page_start(total: usize, limit: usize, first: usize, last: usize) -> usize {
    if limit == 0 || last < limit || last >= total || first > last {
        return 0;
    }
    let centered = (last - limit / 2).min(total - limit);
    first.min((last - limit + 1).max(centered))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PageRange {
    pub start: usize,
    pub end: usize,
}

/// Fetch one lookahead after a full page. When filtering after lookup,
/// scan bounded groups so sparse favorites do not issue a query per row.
fn page_batch(
    total: usize,
    cursor: usize,
    limit: usize,
    loaded: usize,
    filtered: bool,
    backwards: bool,
) -> PageRange {
    let batch = if filtered {
        100
    } else {
        limit.saturating_sub(loaded).clamp(1, 100)
    };
    let cursor = cursor.min(total);
    if backwards {
        PageRange {
            start: cursor.saturating_sub(batch),
            end: cursor,
        }
    } else {
        PageRange {
            start: cursor,
            end: cursor.saturating_add(batch).min(total),
        }
    }
}

const ANY: i32 = 0;
const CLIPBOARD: i32 = 2;
const NOTE: i32 = 3;
const RECORDING: i32 = 4;

#[repr(C)]
pub struct FilterFields {
    pub availability: bool,
    pub source: bool,
    pub tags: bool,
    pub clipboard: bool,
}

pub fn andthen_browse_fields(kind: i32) -> FilterFields {
    FilterFields {
        availability: !matches!(kind, NOTE | RECORDING),
        source: !matches!(kind, NOTE | RECORDING),
        tags: kind != RECORDING,
        clipboard: matches!(kind, ANY | CLIPBOARD),
    }
}

#[repr(i32)]
pub enum BatchIssue {
    Ready,
    NoTags,
    NoText,
    NoImage,
}

pub fn andthen_batch_check(
    mode: i32,
    kind: i32,
    image: bool,
    usable_image: bool,
    has_text: bool,
    has_files: bool,
) -> BatchIssue {
    match mode {
        0 if kind == RECORDING => BatchIssue::NoTags,
        0 => BatchIssue::Ready,
        1 if kind == RECORDING || image || has_files || !has_text => BatchIssue::NoText,
        1 => BatchIssue::Ready,
        2 if image && usable_image => BatchIssue::Ready,
        _ => BatchIssue::NoImage,
    }
}

const NONE: usize = usize::MAX;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Cursor {
    pub focus: usize,
    pub anchor: usize,
}
impl Cursor {
    fn at(focus: usize) -> Self {
        Self {
            focus,
            anchor: focus,
        }
    }
    pub fn select(self, chosen: &mut [u8], action: SelectionAction) -> Self {
        let count = chosen.len();
        let page = action.page.min(count);
        let first = |rows: &[u8]| rows.iter().position(|&x| x != 0);
        if action.refresh {
            if self.focus < count || action.gallery && !action.had_focus {
                return Self {
                    focus: self.focus,
                    anchor: if chosen.get(self.anchor) == Some(&1) {
                        self.anchor
                    } else {
                        self.focus
                    },
                };
            }
            let focus = first(&chosen[..page]).unwrap_or(if count == 0 { NONE } else { 0 });
            if focus < count && first(chosen).is_none() {
                chosen[focus] = 1
            }
            return Self::at(focus);
        }
        let target = action.target;
        if target >= count {
            return self;
        }
        if !action.draft && target < page {
            if action.shift && self.anchor < page {
                if !action.toggle {
                    chosen.fill(0)
                }
                chosen[target.min(self.anchor)..=target.max(self.anchor)].fill(1);
                return Self {
                    focus: target,
                    anchor: self.anchor,
                };
            }
            if action.toggle {
                if chosen[target] == 0 {
                    chosen[target] = 1;
                    return Self::at(target);
                }
                chosen[target] = 0;
                let focus = if chosen.get(self.focus) == Some(&1) {
                    self.focus
                } else {
                    first(&chosen[..page]).unwrap_or(NONE)
                };
                return Self::at(focus);
            }
        }
        chosen.fill(0);
        chosen[target] = 1;
        Self::at(target)
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct SelectionAction {
    pub page: usize,
    pub target: usize,
    pub refresh: bool,
    pub gallery: bool,
    pub had_focus: bool,
    pub draft: bool,
    pub shift: bool,
    pub toggle: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_survive_reflow_and_abnormally_large_dimensions() {
        assert!(!andthen_grid_step(0, 1, 0, 4, 2, true, true).moved);
        assert_eq!(
            andthen_grid_step(0, 1, 5, 3, usize::MAX, true, false).offset,
            4
        );
        assert_eq!(page_start(501, 100, 203, 204), 154);
        assert_eq!(page_start(501, 100, 4, 103), 4);
        assert_eq!(page_start(501, 100, 500, 500), 401);
        assert_eq!(
            page_batch(500, 130, 50, 50, false, false),
            PageRange {
                start: 130,
                end: 131
            }
        );
        assert_eq!(
            page_batch(500, 90, 50, 49, true, true),
            PageRange { start: 0, end: 90 }
        );
    }
}
