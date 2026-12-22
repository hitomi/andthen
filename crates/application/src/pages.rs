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
mod a7_regression;
#[cfg(test)]
mod tests;
use andthen_storage::content::Boundary;
pub use andthen_storage::content::Hit;
use uuid::Uuid;
const HITS: usize = 20;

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
    /// Each batch is bounded by the number of remaining slots plus one
    /// lookahead. A sparse post-filter can advance the edge many times.
    fn collect(&self, port: &Adapter, mut edge: Boundary, limit: usize) -> Option<Frame> {
        let back = matches!(edge, Boundary::Before(_) | Boundary::Last);
        let other = matches!(
            edge,
            Boundary::Before(_) | Boundary::After(_) | Boundary::At(_)
        );
        let mut cards = Vec::new();
        let mut found = catalog::Matches::new();
        let mut volumes = std::collections::HashMap::new();
        // Reserve metadata for the positions, first hits and five expanded
        // groups. Encoded thumbnail assets have a separate lifetime.
        let mut budget = 8 * 1024 * 1024usize - 128 * 1024;
        let mut capped = false;
        let n = limit.checked_add(1)?;
        while cards.len() < n {
            let size = (n - cards.len()).min(BATCH);
            let (keys, mut hits) = port.page(self, edge, size)?;
            let Some(last) = keys.last() else { break };
            let mut reader = Reader {
                source: PageSource::new(
                    port,
                    &keys,
                    (!self.needle.is_empty()).then_some(&hits),
                    self.query,
                    self.status.clone(),
                    self.conversations,
                ),
                query: self.query,
                candidates: &keys,
                anchors: &[],
                visible: &[],
                loaded: 0,
                limit: keys.len(),
                filtered: self.filtered,
            };
            reader.read(0, 0, false, keys.len(), false)?;
            for card in reader.source.finish(&mut volumes) {
                let Some(remaining) = budget.checked_sub(card.metadata_bytes()) else {
                    if cards.is_empty() {
                        return None;
                    }
                    capped = true;
                    break;
                };
                budget = remaining;
                if let Some(matched) = hits.remove(&card.key) {
                    found.insert(card.key, matched);
                }
                cards.push(card);
            }
            if capped || keys.len() < size {
                break;
            }
            let last = Uuid::from_bytes(*last);
            edge = if back {
                Boundary::Before(last)
            } else {
                Boundary::After(last)
            };
        }
        let extra = capped || cards.len() > limit;
        if cards.len() > limit {
            found.remove(&cards.pop()?.key);
        }
        if back {
            cards.reverse()
        }
        let mut frame = Frame::new(
            cards,
            if back { other } else { extra },
            if back { extra } else { other },
        );
        frame.matches = Arc::new(found);
        frame.volumes = volumes;
        Some(frame)
    }

    fn run(mut self, port: Adapter, previous: Option<&Frame>) -> Option<Page> {
        if self.limit == 0 || port.cancelled() {
            return None;
        }
        let mut destination = None;
        if self.preview
            && let Some(key) = self.target
        {
            let images = self.query.images_only;
            self.query.images_only = true;
            let id = Uuid::from_bytes(key);
            let (edge, wrap) = if self.backwards {
                (Boundary::Before(id), Boundary::Last)
            } else {
                (Boundary::After(id), Boundary::First)
            };
            let mut next = self.collect(&port, edge, 1)?;
            if next.cards.is_empty() {
                next = self.collect(&port, wrap, 1)?;
            }
            destination = next.cards.first().map(|c| c.key);
            self.query.images_only = images;
        }
        let frame = if !self.preview
            && let Some(previous) = previous
        {
            let edge = if self.newer {
                Boundary::Before(Uuid::from_bytes(previous.cards.first()?.key))
            } else {
                Boundary::After(Uuid::from_bytes(previous.cards.last()?.key))
            };
            self.collect(&port, edge, self.limit)?
        } else {
            let anchor = destination
                .or_else(|| self.anchors.first().copied())
                .or(self.target);
            let first = self.collect(&port, Boundary::First, self.limit)?;
            if let Some(id) = anchor
                && first.more
                && !first.positions.contains_key(&id)
            {
                let anchored =
                    self.collect(&port, Boundary::At(Uuid::from_bytes(id)), self.limit)?;
                if anchored.positions.contains_key(&id) {
                    anchored
                } else {
                    first
                }
            } else {
                first
            }
        };
        Some(Page {
            destination,
            reset: true,
            frame: Arc::new(frame),
        })
    }
}
