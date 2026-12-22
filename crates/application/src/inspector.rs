//! Per-inspector clipboard provenance. A generation owns its inbox, cursor
//! and displayed rows. Replacing it detaches every old worker result, even
//! when the same record is quickly selected again.
mod edit;
use crate::pages::queue::Queue;
use andthen_core::browse::navigation::{CopyRef, DateBits};
use andthen_storage::{documents::Catalog, live::Live};
pub(crate) use edit::{append_tags, save};
use serde::Deserialize;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

const PAGE: usize = 32;
type Cursor = Option<(f64, i64)>;
type Inbox = Arc<Mutex<Option<Result<Batch, ()>>>>;

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Copy,
    Paste,
}

#[derive(Deserialize)]
struct Metadata {
    id: String,
    action: Action,
    date: f64,
    app: Option<String>,
    url: Option<String>,
    format: Option<String>,
}

pub struct Controls {
    pub events: Arc<Vec<Arc<Event>>>,
    pub revision: String,
    pub requested: bool,
    pub loading: bool,
    pub failed: bool,
    pub more: bool,
    pub editable: bool,
}

pub struct Event {
    event: Metadata,
    pub label: String,
}
impl Event {
    pub fn id(&self) -> &str {
        &self.event.id
    }
    pub fn app(&self) -> &str {
        self.event.app.as_deref().unwrap_or_default()
    }
    pub fn url(&self) -> &str {
        self.event.url.as_deref().unwrap_or_default()
    }
    pub fn paste(&self) -> bool {
        self.event.action == Action::Paste
    }
}
#[derive(Default)]
struct Batch {
    next: Cursor,
    rows: Vec<Arc<Event>>,
}
impl Batch {
    fn read(
        catalog: Catalog<'_>,
        item: &str,
        before: Cursor,
        cancelled: &AtomicBool,
    ) -> Result<Self, i32> {
        let mut rows = Vec::with_capacity(PAGE);
        let next = catalog.usage_page(item, before, PAGE, |key, bytes| {
            if cancelled.load(Ordering::Acquire) {
                return Err(9);
            }
            let mut event: Metadata = serde_json::from_slice(bytes).map_err(|_| -2)?;
            if !key.eq_ignore_ascii_case(event.id.as_bytes()) || !event.date.is_finite() {
                return Err(-2);
            }
            event.id = Uuid::parse_str(&event.id)
                .map_err(|_| -2)?
                .hyphenated()
                .to_string()
                .to_ascii_uppercase();
            rows.push(Arc::new(Event {
                event,
                label: String::new(),
            }));
            Ok(())
        })?;
        Ok(Self { next, rows })
    }
}

#[derive(Default)]
pub(crate) struct Timeline {
    queue: Queue,
    inbox: Inbox,
    rows: Arc<Vec<Arc<Event>>>,
    cursor: Cursor,
    pub(crate) requested: bool,
    pub(crate) loading: bool,
    pub(crate) failed: bool,
}
impl Timeline {
    pub(crate) fn reset(&mut self, active: bool) {
        self.queue.cancel();
        self.inbox = Inbox::default();
        self.rows = Arc::default();
        self.cursor = None;
        self.requested = active;
        self.loading = active;
        self.failed = false;
    }
    pub(crate) fn more(&self) -> bool {
        self.cursor.is_some() && !self.loading && !self.failed
    }
    pub(crate) fn advance(&mut self) -> bool {
        if !self.more() {
            return false;
        }
        self.loading = true;
        self.requested = true;
        true
    }
    pub(crate) fn collect(&mut self) {
        let Some(outcome) = self.inbox.lock().unwrap().take() else {
            return;
        };
        self.loading = false;
        self.failed = outcome.is_err();
        if let Ok(batch) = outcome {
            self.cursor = batch.next;
            Arc::make_mut(&mut self.rows).extend(batch.rows);
        }
    }
    pub(crate) fn select(&self, item: Uuid, id: &str) -> Option<CopyRef> {
        let row = self.rows.iter().find(|r| !r.paste() && r.id() == id)?;
        let copy = &row.event;
        Some(CopyRef {
            id: item,
            event: Uuid::parse_str(&copy.id).ok()?,
            date: DateBits(copy.date.to_bits()),
            app: copy.app.clone(),
            url: copy.url.clone(),
            format: copy.format.clone(),
        })
    }
    pub(crate) fn rows(&self) -> Arc<Vec<Arc<Event>>> {
        self.rows.clone()
    }

    pub(crate) fn start(
        &mut self,
        item: String,
        store: Arc<Live>,
        label: fn(f64) -> String,
        wake: impl FnOnce() + Send + 'static,
    ) {
        if !std::mem::take(&mut self.requested) {
            return;
        }
        let inbox = self.inbox.clone();
        let before = self.cursor;
        let launched = self.queue.submit(Duration::ZERO, move |cancelled| {
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let mut result = store
                .read(|db, _| Batch::read(db, &item, before, &cancelled))
                .map_err(|_| ());
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            if let Ok(batch) = &mut result {
                for row in &mut batch.rows {
                    let entry = Arc::get_mut(row).expect("new timeline page is private");
                    entry.label = label(entry.event.date);
                }
            }
            if !cancelled.load(Ordering::Acquire) {
                *inbox.lock().unwrap() = Some(result);
                wake();
            }
        });
        if !launched {
            *self.inbox.lock().unwrap() = Some(Err(()));
        }
    }
}
/// Commands which need a new library page or a native image reader.
#[derive(Debug, PartialEq, Eq)]
pub enum Update {
    Project,
    Reload,
    Recognize(Uuid),
}
pub struct Projection {
    pub created: f64,
    pub used: f64,
    pub controls: Controls,
    pub offline: String,
    pub issue: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: &str, action: &str) -> Arc<Event> {
        let data = serde_json::json!({"id":id,"date":456.75,"action":action,
            "app":"访达","url":"https://example.org/","format":"rtf","payload":"AA=="});
        Arc::new(Event {
            event: serde_json::from_value(data).unwrap(),
            label: String::new(),
        })
    }

    #[test]
    fn detached_completion_cannot_install_after_switching_or_retrying() {
        let mut timeline = Timeline::default();
        timeline.reset(true);
        let stale = timeline.inbox.clone();
        timeline.reset(true);
        *stale.lock().unwrap() = Some(Ok(Batch {
            next: None,
            rows: vec![event("a", "copy")],
        }));
        timeline.collect();
        assert!(timeline.loading && timeline.rows().is_empty());
        *timeline.inbox.lock().unwrap() = Some(Err(()));
        timeline.collect();
        assert!(timeline.failed && !timeline.loading && !timeline.more());
        timeline.reset(true);
        assert!(!timeline.failed && timeline.loading && timeline.requested);
    }

    #[test]
    fn paging_preserves_visible_metadata_and_only_visible_copies_can_supply_context() {
        let item = Uuid::from_u128(8);
        let (a, b, c) = (
            "00000000-0000-0000-0000-00000000000A",
            "00000000-0000-0000-0000-00000000000B",
            "00000000-0000-0000-0000-00000000000C",
        );
        let mut timeline = Timeline::default();
        timeline.reset(true);
        *timeline.inbox.lock().unwrap() = Some(Ok(Batch {
            next: Some((3., 1)),
            rows: vec![event(a, "paste"), event(b, "copy")],
        }));
        timeline.collect();
        let old = timeline.rows();
        assert!(timeline.select(item, a).is_none());
        assert!(timeline.select(item, c).is_none());
        assert!(timeline.advance());
        assert!(!timeline.advance());
        let copy = timeline.select(item, b).unwrap();
        assert_eq!(copy.id, item);
        let copy = serde_json::to_value(copy).unwrap();
        assert_eq!(copy["format"], "rtf");
        assert_eq!(copy["app"], "访达");
        assert_eq!(copy["url"], "https://example.org/");
        assert!(copy.get("payload").is_none());
        *timeline.inbox.lock().unwrap() = Some(Ok(Batch {
            next: None,
            rows: vec![event(c, "copy")],
        }));
        timeline.collect();
        timeline.collect();
        assert_eq!(timeline.rows().len(), 3);
        assert_eq!(old.len(), 2);
        assert!(Arc::ptr_eq(&old[0], &timeline.rows()[0]));
        assert!(timeline.select(item, c).is_some());
        assert!(!timeline.more());
        timeline.reset(false);
        assert!(timeline.select(item, b).is_none());
    }
}
