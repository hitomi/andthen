//! One bounded, cancellable read for a library page or an adjacent image.
//! Storage orders each batch by its boundary key. Missing rows do not move
//! the continuation point or change which records have already been visited.
use andthen_core::browse::query::Query;
pub(crate) mod catalog;
pub mod delivery;
mod detail;
pub use detail::{Detail, DraftRow, Inspection, SavedNote};
mod frame;
mod navigation;
pub mod preview;
pub mod probe;
pub(crate) mod queue;
use catalog::Adapter;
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
// Leave room for positions, first hits and five expanded groups.
const PAGE_BYTES: usize = 8 * 1024 * 1024 - 128 * 1024;
type Id = [u8; 16];

struct Read {
    query: Query,
    anchor: Option<Id>,
    target: Option<Id>,
    needle: String,
    retained: bool,
    status: String,
    limit: usize,
    newer: bool,
    preview: bool,
    backwards: bool,
    conversations: bool,
}

struct Page {
    destination: Option<Id>,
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
        let mut budget = PAGE_BYTES;
        let mut capped = false;
        let n = limit.checked_add(1)?;
        while cards.len() < n {
            let size = if budget == 0 {
                1
            } else {
                (n - cards.len()).min(BATCH)
            };
            let (keys, mut hits) = port.page(self, edge, size)?;
            if keys.is_empty() {
                break;
            }
            let (batch, consumed) = port.cards(self, &keys, &hits, &mut volumes)?;
            for card in batch {
                // An escaped 4 MiB import can exceed the whole page budget.
                // Keep its exact payload on a page of its own and look ahead
                // for a real match before offering another page.
                let bytes = card.metadata_bytes();
                if bytes > budget && !cards.is_empty() {
                    capped = true;
                    break;
                }
                budget = budget.saturating_sub(bytes);
                if let Some(matched) = hits.remove(&card.key) {
                    found.insert(card.key, matched);
                }
                cards.push(card);
            }
            if capped || (consumed == keys.len() && keys.len() < size) {
                break;
            }
            let last = Uuid::from_bytes(keys[consumed - 1]);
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

    fn run(mut self, port: &Adapter, previous: Option<&Frame>) -> Option<Page> {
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
            let mut next = self.collect(port, edge, 1)?;
            if next.cards.is_empty() {
                next = self.collect(port, wrap, 1)?;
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
            self.collect(port, edge, self.limit)?
        } else {
            let anchor = destination.or(self.anchor).or(self.target);
            let first = self.collect(port, Boundary::First, self.limit)?;
            if let Some(id) = anchor
                && first.more
                && !first.positions.contains_key(&id)
            {
                let anchored =
                    self.collect(port, Boundary::At(Uuid::from_bytes(id)), self.limit)?;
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
            frame: Arc::new(frame),
        })
    }
}
