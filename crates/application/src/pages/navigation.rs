//! One workspace owns section history, the current immutable page and a
//! cancellable reader. A native completion is only a wake-up. It carries no
//! rows and cannot install a result for another generation.
mod criteria;
mod driver;
use super::{Adapter, Frame, Page, Read, catalog::LocalizeDate, queue::Queue};
#[cfg(test)]
use andthen_core::browse::navigation::Change;
use andthen_core::browse::navigation::Mode;
use andthen_core::browse::navigation::{Finished, Navigation, Selection, Start};
use andthen_storage::live::Live;
use criteria::{Criteria, Intent};
#[cfg(test)]
use std::rc::Rc;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};
use uuid::Uuid;

#[derive(Default)]
pub struct Library {
    navigation_hit: RefCell<Option<andthen_storage::content::Hit>>,
    pub(crate) writer: crate::library::Writer,
    pub(crate) notes: crate::notes::Hub,
    pub(super) probe: RefCell<Option<super::probe::Probe>>,
    pub(super) gallery: RefCell<super::preview::Gallery>,
    pub(crate) inspector: RefCell<Option<crate::LibraryPanels>>,
    pub(super) state: RefCell<Navigation>,
    pub(super) details: RefCell<super::detail::Details>,
    pub(super) rows: RefCell<super::detail::Rows>,
    pub(crate) opening: RefCell<Option<andthen_core::browse::navigation::CopyRef>>,
    pub(super) transfers: Arc<()>,
    pub(super) import_picker: RefCell<std::rc::Weak<super::delivery::media::Picker>>,
    reload_after_page: std::cell::Cell<bool>,
    committed: std::cell::Cell<Option<fn()>>,
    media_updated: std::cell::Cell<Option<fn()>>,
    queue: Queue,
    driver: driver::Driver,
    localizer: std::cell::Cell<Option<LocalizeDate>>,
    refresh_epoch: std::cell::Cell<u64>,
    visible: RefCell<Option<Visible>>,
    pending: Arc<Mutex<Pending>>,
}

struct Visible {
    store: std::sync::Weak<Live>,
    revision: u64,
    frame: Arc<Frame>,
    filter: Arc<Criteria>,
}

#[derive(Default)]
struct Pending {
    store: std::sync::Weak<Live>,
    filter: Option<Arc<Criteria>>,
    generation: Option<u64>,
    revision: u64,
    page: Option<Page>,
}

impl Library {
    /// Freeze an entire selection in visual order. Never silently narrow a
    /// destructive operation when a stale ID no longer has a card.
    pub(crate) fn chosen_ids(&self) -> Option<Vec<[u8; 16]>> {
        let frame = self.frame()?;
        let state = self.state.borrow();
        let chosen = &state.selection().chosen;
        if chosen.is_empty() {
            return None;
        }
        let mut order = chosen
            .iter()
            .map(|id| frame.positions.get(id.as_bytes()).copied())
            .collect::<Option<Vec<usize>>>()?;
        order.sort_unstable();
        order.dedup();
        if order.len() != chosen.len() {
            return None;
        }
        order
            .into_iter()
            .map(|position| frame.cards.get(position).map(|card| card.key))
            .collect()
    }

    pub(crate) fn set_query(&self, text: String) -> bool {
        let changed = self.state.borrow_mut().set_query(text);
        if changed && self.section() == "conversations" {
            self.navigation_hit.take();
            self.rows.borrow_mut().dirty = true;
        }
        changed
    }

    pub(crate) fn set_compact(&self, compact: bool) {
        self.state.borrow_mut().set_compact(compact);
    }

    /// Route committed writes to the current desktop window only.
    pub fn observe_changes(&self, notify: fn(), media: fn()) {
        self.media_updated.set(Some(media));
        self.committed.set(Some(notify));
    }
    pub(crate) fn media_changed(&self, id: andthen_core::graphics::recognition::ImageId) {
        if let Some(update) = self.media_updated.get()
            && self.active_card().is_some_and(|c| id == c.key.into())
        {
            update();
        }
    }
    pub(crate) fn notify_commit(&self) {
        if let Some(notify) = self.committed.get() {
            notify()
        }
    }

    pub fn transferring(&self) -> bool {
        Arc::strong_count(&self.transfers) > 1
    }

    /// Commits during a search or page turn share one follow-up read. Do
    /// not cancel the user's request or reuse a filter captured at commit.
    pub(crate) fn request_reload(&self) -> bool {
        let wait = self.state.borrow().running();
        self.reload_after_page.set(wait);
        !wait
    }

    pub fn take_reload(&self) -> bool {
        !self.state.borrow().running() && self.reload_after_page.take()
    }

    pub fn section(&self) -> &'static str {
        self.state.borrow().section().name()
    }

    pub fn compact(&self) -> bool {
        self.state.borrow().compact()
    }
    pub fn restricted(&self) -> bool {
        self.state.borrow().filter().is_some_and(|f| f.restricted())
    }

    pub fn query(&self) -> String {
        self.state
            .borrow()
            .filter()
            .map(|f| f.query.clone())
            .unwrap_or_default()
    }

    fn focused_draft(&self) -> Option<Uuid> {
        if self.section() != "conversations" {
            return None;
        }
        let id = self.state.borrow().selection().focus?;
        crate::workspace::DesktopWorkspace::conversations()?
            .has_draft(id)
            .then_some(id)
    }

    pub(super) fn listed_drafts(&self) -> Vec<Uuid> {
        if self.section() != "conversations" || self.restricted() {
            return vec![];
        }
        crate::workspace::DesktopWorkspace::conversations()
            .map(|dir| dir.draft_ids(&self.query()))
            .unwrap_or_default()
    }

    pub fn browser_context(&self, target: Option<&str>) -> crate::BrowserContext {
        let listed_draft = target
            .and_then(|id| Uuid::parse_str(id).ok())
            .is_some_and(|id| self.listed_drafts().contains(&id));
        crate::BrowserContext {
            section: self.section().to_owned(),
            query: self.query(),
            draft: self
                .focused_draft()
                .map(|id| id.to_string().to_ascii_uppercase()),
            listed_draft,
            ..Default::default()
        }
    }

    pub fn selection(&self) -> Selection {
        self.state.borrow().selection().clone()
    }
    pub fn set_selection(&self, value: Selection) {
        if self
            .preview_id()
            .is_some_and(|id| value.focus != Some(id) || value.chosen != [id])
        {
            self.set_preview_id(None);
        }
        self.state.borrow_mut().set_selection(value);
    }
    pub fn frame(&self) -> Option<Arc<Frame>> {
        self.visible
            .borrow()
            .as_ref()
            .map(|page| page.frame.clone())
    }
    pub(crate) fn visible_revision(&self) -> Option<u64> {
        self.visible.borrow().as_ref().map(|page| page.revision)
    }

    pub(crate) fn batch_version(&self, card: &super::Card) -> i64 {
        self.note_version(card).unwrap_or(card.version)
    }

    pub fn page_status(&self) -> (bool, bool, bool) {
        let visible = self.visible.borrow();
        let frame = visible.as_ref().map(|v| &v.frame);
        (
            self.state.borrow().running(),
            frame.is_some_and(|f| f.more),
            frame.is_some_and(|f| f.newer),
        )
    }

    pub(crate) fn event_filter(&self) -> bool {
        self.visible
            .borrow()
            .as_ref()
            .is_some_and(|p| p.filter.event_filter())
    }

    /// Re-run the actual visible query after a committed write. This never
    /// supersedes a navigation, drops a later selection, or fabricates a
    /// platform completion. The queue also cancels a stale read on close.
    pub async fn refresh_committed(&self, store: Arc<Live>) -> bool {
        if self.state.borrow().running() {
            return false;
        }
        let Some(localize) = self.localizer.get() else {
            return false;
        };
        let Some((prior, criteria)) = self
            .visible
            .borrow()
            .as_ref()
            .filter(|v| v.store.ptr_eq(&Arc::downgrade(&store)))
            .map(|v| (v.frame.clone(), v.filter.clone()))
        else {
            return false;
        };
        let mut read = criteria.read(Mode::Refresh, false);
        read.limit = andthen_core::browse::navigation::PAGE;
        read.anchors = self
            .state
            .borrow()
            .selection()
            .focus
            .map(Uuid::into_bytes)
            .or_else(|| {
                prior
                    .cards
                    .first()
                    .filter(|_| prior.newer)
                    .map(|card| card.key)
            })
            .into_iter()
            .collect();
        let epoch = self.bump_refresh();
        let (tx, rx) = async_channel::bounded(1);
        let current = store.clone();
        let queued = self.queue.submit(Duration::ZERO, move |cancelled| {
            let revision = store.revision();
            let adapter = criteria.adapter(store.clone(), cancelled.clone(), localize);
            if let Some(page) = read.run(adapter, None)
                && !cancelled.load(Ordering::Acquire)
                && store.revision() == revision
            {
                let _ = tx.try_send((page, revision));
            }
        });
        if !queued {
            return false;
        }
        let Ok((page, revision)) = rx.recv().await else {
            return false;
        };
        if self.refresh_epoch.get() != epoch
            || self.state.borrow().running()
            || !current.accepts_revision(revision)
        {
            return false;
        }
        let selection = self.selection();
        if selection
            .chosen
            .iter()
            .any(|id| prior.contains(id) && !page.frame.contains(id))
        {
            return false;
        }
        let mut visible = self.visible.borrow_mut();
        let Some(v) = visible.as_mut().filter(|v| Arc::ptr_eq(&v.frame, &prior)) else {
            return false;
        };
        v.frame = page.frame;
        v.revision = revision;
        true
    }

    pub(crate) fn navigation_epoch(&self) -> u64 {
        self.refresh_epoch.get()
    }

    fn bump_refresh(&self) -> u64 {
        let epoch = self.refresh_epoch.get().wrapping_add(1);
        self.refresh_epoch.set(epoch);
        epoch
    }

    fn cancel(&self) {
        self.reload_after_page.set(false);
        self.bump_refresh();
        self.queue.cancel();
        *self.pending.lock().unwrap() = Pending::default();
    }
}

impl Library {
    fn departed(&self) {
        self.gallery.take();
        self.inspector.take();
        self.cancel();
        self.visible.take();
        self.details.take();
        if let Some(copy) = self.opening.take() {
            let mut nav = self.state.borrow_mut();
            if nav.section() == andthen_core::browse::navigation::Section::Clipboard
                && nav.selection().focus == Some(copy.id)
            {
                nav.set_copy(copy.id, Some(copy));
            }
        }

        self.driver.invalidate();
    }

    fn enqueue(
        &self,
        Intent {
            mut start,
            mut filter,
            lower,
            upper,
            backwards,
        }: Intent,
        store: Option<Arc<Live>>,
        localize: LocalizeDate,
        complete: impl FnOnce(u64) + Send + 'static,
    ) -> Result<bool, i32> {
        if let Some(id) = self.focused_draft() {
            start.drafts.push(id);
        }
        // A native calendar edit cannot overwrite the search field.
        // Both clearing and replacing the query are explicit GPUI commands.
        if let Some(form) = filter.as_mut().filter(|f| f.query.is_empty()) {
            form.query = self.query();
        }
        let top = start.top;
        let mode = start.mode;
        let Some(active) = filter
            .as_ref()
            .cloned()
            .or_else(|| self.state.borrow().filter().cloned())
        else {
            return Err(-1);
        };
        let criteria = Arc::new(Criteria::new(
            self.state.borrow().section(),
            active,
            lower,
            upper,
        ));
        let same = self
            .visible
            .borrow()
            .as_ref()
            .is_none_or(|v| *v.filter == *criteria);
        let (_, more, newer) = self.page_status();
        let plan = self.state.borrow_mut().begin(start, more, newer, same);
        if plan.ignored {
            return Ok(false);
        }
        if let Some(filter) = filter {
            self.state.borrow_mut().set_filter(filter);
            if self.section() == "conversations" {
                self.rows.borrow_mut().dirty = true;
            }
        }
        self.cancel();
        if !plan.running {
            return Ok(false);
        }
        if mode == Mode::Filter {
            self.state
                .borrow_mut()
                .retain_copies(|c| criteria.accepts(c));
        }
        let mut read = criteria.read(mode, backwards);
        read.limit = plan.limit;
        read.target = plan.target.map(|id| *id.as_bytes());
        if plan.preserve {
            read.anchors = self
                .state
                .borrow()
                .selection()
                .focus
                .or(top)
                .map(Uuid::into_bytes)
                .into_iter()
                .collect();
        } else {
            read.anchors.clear();
        }
        let previous = self
            .visible
            .borrow()
            .as_ref()
            .filter(|v| {
                plan.reuse
                    && store
                        .as_ref()
                        .is_some_and(|db| v.store.ptr_eq(&Arc::downgrade(db)))
            })
            .map(|page| (page.revision, page.frame.clone()));
        self.localizer.set(Some(localize));
        let generation = plan.generation;
        let inbox = self.pending.clone();
        *inbox.lock().unwrap() = Pending {
            store: store.as_ref().map(Arc::downgrade).unwrap_or_default(),
            generation: Some(generation),
            revision: 0,
            filter: Some(criteria.clone()),
            page: None,
        };
        let launched =
            self.queue
                .submit(Duration::from_millis(plan.delay as u64), move |cancelled| {
                    // Read the version on the worker. A filter keystroke must
                    // never wait for a writer, even during a long transaction.
                    let mut revision = 0;
                    let result = store.and_then(|store| {
                        revision = store.revision();
                        let previous = previous
                            .filter(|(v, _)| *v == revision)
                            .map(|(_, frame)| frame);
                        let port = criteria.adapter(store.clone(), cancelled.clone(), localize);
                        let previous = previous.filter(|p| port.current_volumes(p));
                        let mut result = read.run(port, previous.as_deref())?;
                        if store.revision() != revision {
                            return None;
                        }
                        result.reset |= previous.is_none();
                        Some(result)
                    });
                    let mut pending = inbox.lock().unwrap();
                    if pending.generation == Some(generation) && !cancelled.load(Ordering::Acquire)
                    {
                        pending.revision = revision;
                        pending.page = result;
                        drop(pending);
                        complete(generation);
                    }
                });
        if !launched {
            self.cancel();
            self.state.borrow_mut().cancel();
            return Err(-1);
        }
        Ok(true)
    }
}

// The synchronous native test reader still lends its own frame and selection.

#[cfg(test)]
mod tests;

impl Library {
    /// None means a collapsed group. Otherwise expose its independent
    /// backward/forward boundaries, even for pure navigation matches.
    pub fn match_status(&self) -> Option<(bool, bool)> {
        let card = self.active_card()?;
        let frame = self.frame()?;
        frame
            .expanded
            .iter()
            .find(|g| g.key == card.key)
            .map(|g| (g.offset > 0, g.more))
    }
    pub async fn read_matches(&self, owner: &str, backwards: bool) -> bool {
        if self.state.borrow().running() {
            return false;
        }
        let Some(card) = self.active_card().filter(|c| c.id == owner) else {
            return false;
        };
        let key = card.key;
        let Some((prior, criteria, revision, Some(store))) =
            self.visible.borrow().as_ref().map(|v| {
                (
                    v.frame.clone(),
                    v.filter.clone(),
                    v.revision,
                    v.store.upgrade(),
                )
            })
        else {
            return false;
        };
        if prior.hits(&key).is_empty() {
            return false;
        }
        let offset = match prior.expanded.iter().find(|g| g.key == key) {
            Some(g) if backwards && g.offset > 0 => g.offset.saturating_sub(super::HITS),
            Some(g) if !backwards && g.more => g.offset + super::HITS,
            None if !backwards => 0,
            _ => return false,
        };
        let Some(localize) = self.localizer.get() else {
            return false;
        };
        let epoch = self.bump_refresh();
        let (tx, rx) = async_channel::bounded(1);
        let db = store.clone();
        let check = prior.clone();
        if !self.queue.submit(Duration::ZERO, move |cancelled| {
            if db.revision() != revision {
                return;
            }
            let port = criteria.adapter(db.clone(), cancelled.clone(), localize);
            if port.current_volumes(&check)
                && let Some(page) = port.group(&criteria.read(Mode::Refresh, false), key, offset)
                && !page.hits.is_empty()
                && db.revision() == revision
                && !cancelled.load(Ordering::Acquire)
            {
                let _ = tx.try_send(page);
            }
        }) {
            return false;
        }
        let Ok(page) = rx.recv().await else {
            return false;
        };
        if self.refresh_epoch.get() != epoch
            || !store.accepts_revision(revision)
            || self
                .active_card()
                .is_none_or(|active| !Arc::ptr_eq(&active, &card))
        {
            return false;
        }
        let mut visible = self.visible.borrow_mut();
        let Some(current) = visible.as_mut().filter(|v| Arc::ptr_eq(&v.frame, &prior)) else {
            return false;
        };
        drop(prior);
        let frame = Arc::make_mut(&mut current.frame);
        frame.expanded.retain(|g| g.key != key);
        if frame.expanded.len() == 5 {
            frame.expanded.remove(0);
        }
        frame.expanded.push(super::catalog::Expanded {
            key,
            offset,
            more: page.more,
            hits: page.hits,
        });
        true
    }
}
