//! One frozen menu or searchable history belongs to the current input session.
//! The editor, timeline and paste sequence share exact record+event revisions.
//! No projection cycle through a native collection or a serialized page.
use super::{Action, CYCLE, Focus, HISTORY, INDEXED, Input, LOADED, OPEN, REFRESH, SETTLED, STEP};
use crate::{
    input::{ClipboardFrame, archive::load},
    workspace::CatalogSession,
};
use andthen_core::input::clipboard::{
    control::Entry,
    history::{self as book, History, QueueRequest},
};
use andthen_storage::{clipboard::index::Order, live::Live};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

type Id = [u8; 16];
type Result<T> = std::result::Result<T, i32>;
const MISSING: i32 = -14;
const QUICK: i32 = 1;

mod actions;
mod port;
mod projection;
pub use actions::Effect;
pub(in crate::input) use port::{
    active, bind, close, committed, count, focused, freeze, history, image_token, key, queued,
    quick, reload, reviewing, settle, step,
};
pub use port::{command, current};
pub use projection::{Item, Projection};

struct Card {
    entry: Entry,
    token: u64,
}
impl Card {
    fn new((entry, frame): (Entry, Arc<ClipboardFrame>)) -> Self {
        Self {
            entry,
            token: frame.retain(),
        }
    }
}
impl Drop for Card {
    fn drop(&mut self) {
        ClipboardFrame::retire(self.token);
    }
}

pub struct Browser {
    session: u64,
    owner: Uuid,
    mode: i32,
    frozen: Option<Order>,
    expanded: Vec<Id>,
    book: History,
    focus: Focus,
    selected: Option<Id>,
    preview: Option<Card>,
    cards: Vec<Card>,
    captions: HashMap<Id, Card>,
    events: HashMap<Id, Id>,
    plain: HashSet<Id>,
    more: bool,
    previous: bool,
    query: String,
    category: String,
    searching: bool,
    serial: usize,
    editor: usize,
    issue: i32,
    removing: bool,
}
impl Browser {
    pub fn new(session: u64) -> Self {
        Self {
            session,
            owner: Uuid::new_v4(),
            mode: 0,
            frozen: None,
            expanded: Vec::new(),
            book: History::default(),
            focus: Focus::default(),
            selected: None,
            preview: None,
            cards: Vec::new(),
            captions: HashMap::new(),
            events: HashMap::new(),
            plain: HashSet::new(),
            more: false,
            previous: false,
            query: String::new(),
            category: "all".into(),
            searching: false,
            serial: 0,
            editor: 0,
            issue: 0,
            removing: false,
        }
    }
    fn live(&self) -> Result<Arc<Live>> {
        let live = CatalogSession::resolve(self.session).ok_or(MISSING)?;
        live.check()?;
        Ok(live)
    }
    pub fn menu(&mut self, cycle: bool) -> Result<()> {
        *self = Self::new(self.session);
        self.mode = if cycle { CYCLE } else { QUICK };
        let live = self.live()?;
        let ids = if cycle {
            live.read(|db, _| db.clipboard_order("", "all", false, 5))?
        } else {
            let (order, ids) = Order::open(live.root(), 13)?;
            if ids.len() == 13 {
                self.frozen = Some(order);
            } else {
                self.expanded = ids.clone();
            }
            ids
        };
        self.materialize(book::OPEN, &ids, None)?;
        self.selected = self.cards.first().map(|item| item.entry.id);
        Ok(())
    }
    fn preserve(&mut self) {
        if let Some(e) = self.active().filter(|e| e.has_event) {
            self.events.entry(e.id).or_insert(e.event);
        }
    }
    pub fn history(
        &mut self,
        focus: Option<Id>,
        event: Option<Id>,
        pending: bool,
        preserve: bool,
    ) -> Result<()> {
        if preserve {
            self.preserve();
        }
        self.mode = HISTORY;
        self.searching = false;
        self.frozen = None;
        self.expanded.clear();
        if let (Some(owner), Some(id)) = (focus, event) {
            self.events.insert(owner, id);
        }
        self.focus.advance(Input {
            op: OPEN,
            pending,
            event: event.unwrap_or_default(),
            selected: focus.is_some(),
            ..Input::default()
        });
        self.selected = if pending {
            None
        } else {
            focus.or(self.selected)
        };
        self.reset();
        self.refresh(true)
    }
    fn reset(&mut self) {
        self.book
            .navigate(book::RESET, self.mode, None, &[], None, false);
        self.cards.clear();
        self.preview = None;
        self.previous = false;
        self.more = false;
    }
    fn expand(&mut self) -> Result<()> {
        if let Some(frozen) = self.frozen.take() {
            self.expanded = frozen.all()?;
        }
        Ok(())
    }
    fn materialize(&mut self, operation: i32, ids: &[Id], hits: Option<&[Id]>) -> Result<()> {
        let mut op = operation;
        let mut empty = false;
        loop {
            let ids = if op == book::EXPANDED {
                &self.expanded[..]
            } else {
                ids
            };
            let (page, range) = self
                .book
                .navigate(op, self.mode, self.selected, ids, hits, empty);
            self.more = page.more;
            self.previous = page.previous;
            match page.action {
                book::Action::Done => return Ok(()),
                book::Action::Expand => {
                    self.expand()?;
                    op = book::EXPANDED;
                    continue;
                }
                _ => {}
            }
            let requests = range
                .iter()
                .map(|&id| {
                    let chosen = self.events.get(&id).copied();
                    Entry {
                        id,
                        event: chosen.unwrap_or_default(),
                        has_event: chosen.is_some(),
                        ..Entry::default()
                    }
                })
                .collect::<Vec<_>>();
            let mut records = load::display(self.session, &requests, false)?
                .into_iter()
                .map(Card::new)
                .collect::<Vec<_>>();
            empty = records.is_empty();
            match page.action {
                book::Action::Replace => self.cards = records,
                book::Action::Append => self.cards.append(&mut records),
                book::Action::Prepend => {
                    records.append(&mut self.cards);
                    self.cards = records;
                }
                _ => unreachable!(),
            }
            op = book::LOADED;
        }
    }
    fn settle(&mut self, op: i32) -> Action {
        self.focus
            .advance(Input {
                op,
                mode: self.mode,
                ticket: self.focus.ticket,
                event: self.focus.event,
                ..Default::default()
            })
            .action
    }
    fn fetch(&mut self, preserve: bool) -> Result<()> {
        self.preserve();
        let live = self.live()?;
        let query = andthen_core::search::normalize(&self.query);
        if self.mode == HISTORY {
            if self.focus.waiting {
                let event = self.focus.event;
                let key = Uuid::from_bytes(event).to_string().to_ascii_uppercase();
                if let Some(id) = live.read(|db, _| db.clipboard_owner(&key))?
                    && self.settle(INDEXED) == Action::Adopt
                {
                    self.events.insert(id, event);
                    self.selected = Some(id);
                }
            }
            let hits = live.read(|db, _| db.clipboard_hits(&query, &self.category, true))?;
            let ids = hits
                .into_iter()
                .map(|(id, event)| {
                    if !query.is_empty() || !matches!(self.category.as_str(), "all" | "favorites") {
                        self.events.insert(id, event);
                    } else {
                        self.events.entry(id).or_insert(event);
                    }
                    id
                })
                .collect::<Vec<_>>();
            self.materialize(book::REFRESH, &ids, None)?;
            self.captions.clear();
        } else if self.mode == QUICK {
            self.expand()?;
            let hits = (!query.is_empty())
                .then(|| live.read(|db, _| db.clipboard_hits(&query, "all", false)))
                .transpose()?
                .map(|hits| {
                    hits.into_iter()
                        .map(|(id, event)| {
                            self.events.insert(id, event);
                            id
                        })
                        .collect::<Vec<_>>()
                });
            let ids = std::mem::take(&mut self.expanded);
            let page = self.materialize(book::REFRESH, &ids, hits.as_deref());
            self.expanded = ids;
            page?;
        }
        self.reconcile(preserve, false)?;
        self.cache_captions();
        Ok(())
    }
    pub fn refresh(&mut self, preserve: bool) -> Result<()> {
        self.issue = 0;
        let result = self.fetch(preserve);
        if let Err(e) = result {
            self.reset();
            self.issue = e;
        }
        result
    }
    fn reconcile(&mut self, preserve: bool, deleted: bool) -> Result<bool> {
        let present = self.index().is_some();
        let action = self
            .focus
            .advance(Input {
                op: REFRESH,
                mode: self.mode,
                preserve,
                deleted,
                present,
                selected: self.selected.is_some(),
                ..Default::default()
            })
            .action;
        match action {
            Action::Close => return Ok(false),
            Action::Reselect => self.selected = None,
            Action::First => self.selected = self.cards.first().map(|c| c.entry.id),
            _ => {}
        }
        self.load_preview()?;
        Ok(true)
    }
    pub fn reload(&mut self, deleted: &[Id]) -> Result<bool> {
        if self.mode == HISTORY {
            self.refresh(true)?;
        } else if !deleted.is_empty() {
            let removed: HashSet<_> = deleted.iter().copied().collect();
            if self.selected.is_some_and(|id| removed.contains(&id))
                && !self.reconcile(true, true)?
            {
                return Ok(false);
            }
            self.cards.retain(|c| !removed.contains(&c.entry.id));
            if self.cards.is_empty() {
                self.materialize(book::REFILL, &[], None)?;
            }
        }
        Ok(true)
    }
    fn index(&self) -> Option<usize> {
        let id = self.selected?;
        self.cards.iter().position(|c| c.entry.id == id)
    }
    fn plan(&self, card: &Card) -> Entry {
        let mut entry = card.entry;
        if let Some(&event) = self.events.get(&entry.id)
            && (!entry.has_event || entry.event != event)
        {
            entry.has_event = true;
            entry.event = event;
            entry.original = false;
        }
        entry.plain = self.plain.contains(&entry.id);
        entry
    }
    fn detail(&self) -> Option<&Card> {
        if self.mode == HISTORY {
            self.preview.as_ref()
        } else {
            self.cards.get(self.index()?)
        }
    }
    pub fn active(&self) -> Option<Entry> {
        self.detail().map(|card| self.plan(card))
    }
    fn load_preview(&mut self) -> Result<()> {
        self.preview = None;
        self.book.bind(None);
        if self.mode != HISTORY {
            return Ok(());
        }
        let Some(i) = self.index() else {
            return Ok(());
        };
        let entry = self.plan(&self.cards[i]);
        let (actual, frame) = load::display(self.session, &[entry], true)?
            .pop()
            .ok_or(MISSING)?;
        let token = frame.bind_preview(&mut self.book);
        self.preview = Some(Card {
            entry: actual,
            token,
        });
        Ok(())
    }
    pub fn step(&mut self, delta: i64) -> Result<()> {
        let mut op = STEP;
        loop {
            let pos = self.index();
            let decision = self.focus.advance(Input {
                op,
                mode: self.mode,
                delta,
                count: self.cards.len(),
                index: pos.unwrap_or_default(),
                present: pos.is_some(),
                previous: self.previous,
                more: self.more,
                ..Default::default()
            });
            match decision.action {
                Action::Previous | Action::Next => {
                    self.materialize(
                        if decision.action == Action::Next {
                            book::NEXT
                        } else {
                            book::BACK
                        },
                        &[],
                        None,
                    )?;
                    op = LOADED;
                }
                Action::Select => {
                    self.issue = 0;
                    self.selected = Some(self.cards[decision.index].entry.id);
                    return self.load_preview();
                }
                _ => return Ok(()),
            }
        }
    }
}
