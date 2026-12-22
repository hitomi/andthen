//! One bounded, cancellable read for a library page or an adjacent image.
//! Candidate indices stay stable even when records disappear between batches.
//! The source owns the decoded payloads and only hydrates requested metadata.
use andthen_core::browse::{
    query::{Decision, Preview, Query, Row, placement},
    workflow::scan,
};
pub(crate) mod catalog;
pub mod delivery;
mod detail;
pub use detail::{Detail, DraftRow, Inspection, SavedNote};
mod frame;
mod navigation;
pub mod preview;
pub mod probe;
pub(crate) mod queue;
use catalog::{Adapter, PageSource};
pub use catalog::{Card, Frame, Title};
pub use navigation::Library;
use std::sync::Arc;
#[cfg(test)]
mod tests;

const BATCH: usize = 100;
type Id = [u8; 16];

trait Source {
    fn cancelled(&self) -> bool;
    fn load(&mut self, indices: &[usize], images: bool, rows: &mut [Row]) -> bool;
    fn detail(&mut self, slot: usize, need: Decision, row: &mut Row) -> bool;
    fn accept(&mut self, slots: &[usize], prepend: bool) -> bool;
}

struct Reader<'a, S> {
    source: S,
    query: Query,
    candidates: &'a [Id],
    loaded: usize,
    visible: &'a [Id],
    anchors: &'a [Id],
    limit: usize,
    filtered: bool,
}
struct Output {
    start: usize,
    end: usize,
    preview: usize,
    reset: bool,
}

impl<S: Source> Reader<'_, S> {
    fn matches(&mut self, slot: usize, mut row: Row) -> Option<bool> {
        if row.kind == 0 {
            return Some(false);
        }
        // No query can require more than one detail, timeline and volume
        // lookup. A broken adapter must not cause an endless hydration loop.
        for _ in 0..4 {
            if self.source.cancelled() {
                return None;
            }
            match self.query.evaluate(row) {
                Decision::Keep => return Some(true),
                Decision::Skip => return Some(false),
                need => {
                    if !self.source.detail(slot, need, &mut row) {
                        return None;
                    }
                }
            }
        }
        None
    }
    fn load(&mut self, indices: &[usize], images: bool, rows: &mut [Row]) -> Option<()> {
        rows.fill(Row::default());
        (!self.source.cancelled() && self.source.load(indices, images, rows)).then_some(())
    }
    fn adjacent(&mut self, current: usize, backwards: bool) -> Option<usize> {
        let total = self.candidates.len();
        let mut walk = Preview {
            total,
            cursor: current,
            remaining: total - 1,
            backwards,
            can_wrap: true,
            needs_page: false,
        };
        let mut indices = [0; BATCH];
        let mut rows = [Row::default(); BATCH];
        loop {
            let n = walk.advance(&mut indices);
            if n == 0 {
                return Some(current);
            }
            self.load(&indices[..n], true, &mut rows[..n])?;
            for (slot, &row) in rows[..n].iter().enumerate() {
                if row.image && self.matches(slot, row)? {
                    return Some(indices[slot]);
                }
            }
        }
    }
    fn read(
        &mut self,
        start: usize,
        end: usize,
        newer: bool,
        preview: usize,
        backwards: bool,
    ) -> Option<Output> {
        let total = self.candidates.len();
        if self.source.cancelled() || self.limit == 0 || end > total || start > end {
            return None;
        }
        let mut out = Output {
            start,
            end,
            preview: total,
            reset: false,
        };
        if preview < total {
            out.preview = self.adjacent(preview, backwards)?;
            if self.visible.contains(&self.candidates[out.preview]) {
                return Some(out);
            }
            out.reset = true;
            out.start = 0;
            out.end = 0;
        }
        let loaded = if out.reset { 0 } else { self.loaded };
        if loaded == 0 {
            let anchors = if out.reset {
                std::slice::from_ref(&self.candidates[out.preview])
            } else {
                self.anchors
            };
            let position = placement(self.candidates, self.limit, anchors, || {
                self.source.cancelled()
            });
            if position.start > 0 {
                let mut row = Row::default();
                self.load(&[position.verify], false, std::slice::from_mut(&mut row))?;
                if self.matches(0, row)? {
                    out.start = position.start;
                    out.end = position.start;
                }
            }
        }
        let mut scan = scan(
            total,
            self.limit,
            loaded,
            out.start,
            out.end,
            self.filtered,
            newer,
        );
        let mut indices = [0; BATCH];
        let mut accepted = [0; BATCH];
        let mut rows = [Row::default(); BATCH];
        loop {
            if self.source.cancelled() {
                return None;
            }
            let range = scan.next_batch();
            let n = range.end.checked_sub(range.start)?;
            if n == 0 {
                break;
            }
            for (slot, index) in indices.get_mut(..n)?.iter_mut().enumerate() {
                *index = range.start + slot;
            }
            self.load(&indices[..n], false, &mut rows[..n])?;
            let mut count = 0;
            for offset in 0..n {
                let slot = if scan.backwards() {
                    n - 1 - offset
                } else {
                    offset
                };
                if !self.matches(slot, rows[slot])? {
                    continue;
                }
                if !scan.hit(indices[slot]) {
                    break;
                }
                accepted[count] = slot;
                count += 1;
            }
            if count > 0 && !self.source.accept(&accepted[..count], scan.backwards()) {
                return None;
            }
        }
        let range = scan.range();
        out.start = range.start;
        out.end = range.end;
        Some(out)
    }
}

struct Read {
    query: Query,
    anchors: Vec<Id>,
    target: Option<Id>,
    custom: Option<Vec<Id>>,
    needle: String,
    retained: bool,
    status: String,
    limit: usize,
    filtered: bool,
    newer: bool,
    preview: bool,
    backwards: bool,
    conversations: bool,
}

struct Page {
    destination: Option<Id>,
    reset: bool,
    frame: Arc<Frame>,
}

impl Read {
    fn run(mut self, port: Adapter, previous: Option<&Frame>) -> Option<Page> {
        if self.limit == 0 || port.cancelled() {
            return None;
        }
        let (candidates, matches) = if let Some(page) = previous {
            (page.candidates.clone(), page.matches.clone())
        } else if let Some(custom) = self.custom {
            (Arc::new(custom), Default::default())
        } else {
            let (keys, matches) =
                port.search(self.query, &self.needle, self.conversations, self.retained)?;
            (Arc::new(keys), Arc::new(matches))
        };
        self.anchors.extend(self.target);
        let mut visible = Vec::new();
        let preview = if self.preview
            && let Some(key) = self.target.as_ref()
        {
            if let Some(page) = previous {
                visible.extend(page.cards.iter().map(|c| c.key));
            }
            let mut index = candidates.len();
            for (i, id) in candidates.iter().enumerate() {
                if i % 1024 == 0 && port.cancelled() {
                    return None;
                }
                if id == key {
                    index = i;
                    break;
                }
            }
            index
        } else {
            candidates.len()
        };
        let mut reader = Reader {
            source: PageSource::new(
                port,
                &candidates,
                (!self.needle.is_empty()
                    && !andthen_core::search::normalize(&self.needle).is_empty())
                .then_some(matches.as_ref()),
                self.query,
                self.status,
                self.conversations,
            ),
            query: self.query,
            candidates: &candidates,
            anchors: &self.anchors,
            visible: &visible,
            loaded: previous.map_or(0, |p| p.cards.len()),
            limit: self.limit,
            filtered: self.filtered,
        };
        let (start, end) = previous.map_or((0, 0), |p| (p.start, p.end));
        let result = reader.read(start, end, self.newer, preview, self.backwards)?;
        let prior = if result.reset { None } else { previous };
        let destination = candidates.get(result.preview).copied();
        let cards = reader.source.finish(prior);
        let mut frame = Frame::new(cards, candidates, result.start, result.end);
        frame.matches = matches;
        Some(Page {
            destination,
            reset: result.reset,
            frame: Arc::new(frame),
        })
    }
}
