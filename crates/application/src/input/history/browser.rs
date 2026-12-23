//! One frozen menu or searchable history belongs to the current input session.
//! The editor, timeline and paste sequence share exact record+event revisions.
//! No projection cycle through a native collection or a serialized page.
use super::{Action, CYCLE, Focus, HISTORY, INDEXED, Input, OPEN, REFRESH, SETTLED, STEP};
use crate::{
    input::{ClipboardFrame, archive::load},
    workspace::CatalogSession,
};
use andthen_core::input::clipboard::{
    control::Entry,
    history::{self as book, History, QueueRequest},
};
use andthen_storage::{
    clipboard::index::{Order, Position},
    live::Live,
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

type Id = [u8; 16];
type Result<T> = std::result::Result<T, i32>;
const MISSING: i32 = -14;
const QUICK: i32 = 1;
const QUICK_PAGE: usize = 12;
const HISTORY_PAGE: usize = 60;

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
    revision: Option<(Uuid, u64)>,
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
            revision: None,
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
        self.frozen = Some(Order::open(live.root())?);
        self.materialize(Position::Start)?;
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
        self.revision = None;
        if !preserve {
            self.events.clear();
        }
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
        self.book.show(self.mode == HISTORY, []);
        self.cards.clear();
        self.preview = None;
        self.previous = false;
        self.more = false;
    }
    fn turn(&mut self, backwards: bool) -> Result<()> {
        let position = if backwards && self.previous {
            Position::Before(self.cards.first().ok_or(MISSING)?.entry.id)
        } else if !backwards && self.more {
            Position::After(self.cards.last().ok_or(MISSING)?.entry.id)
        } else {
            return Ok(());
        };
        let old = self.cards.first().map(|c| c.entry.id);
        self.materialize(position)?;
        if old == self.cards.first().map(|c| c.entry.id) {
            return Ok(());
        }
        self.selected = if backwards {
            self.cards.last()
        } else {
            self.cards.first()
        }
        .map(|c| c.entry.id);
        self.cache_captions();
        self.load_preview()
    }
    fn materialize(&mut self, mut position: Position) -> Result<()> {
        let live = self.live()?;
        let revision = (live.generation(), live.revision());
        let history = self.mode == HISTORY;
        if let Some((generation, old)) = self.revision {
            if generation != revision.0 {
                return Err(-603);
            }
            if history
                && old != revision.1
                && matches!(position, Position::Before(_) | Position::After(_))
            {
                return Err(-603);
            }
        }
        let query = andthen_core::search::normalize(&self.query);
        let size = match self.mode {
            HISTORY => HISTORY_PAGE,
            CYCLE => 5,
            _ => QUICK_PAGE,
        };
        let backwards = matches!(position, Position::Before(_));
        let fetch = |position, limit| {
            if history {
                live.read(|db, _| db.clipboard_page(&query, &self.category, true, position, limit))
            } else {
                self.frozen
                    .as_ref()
                    .ok_or(-603)?
                    .page(&query, position, limit)
                    .map_err(|_| -603)
            }
        };
        let mut opposite = matches!(position, Position::Before(_) | Position::After(_));
        let mut cards = Vec::new();
        let more = loop {
            let mut page = fetch(position, size - cards.len() + 1)?;
            if let Position::At(anchor) = position {
                if page.first().is_none_or(|o| o.entry != anchor) {
                    position = Position::Start;
                    continue;
                }
                opposite = !fetch(Position::Before(anchor), 1)?.is_empty();
            }
            let more = page.len() > size - cards.len();
            if more {
                page.pop();
            }
            let requests = page
                .iter()
                .map(|hit| {
                    let event = if history
                        && query.is_empty()
                        && matches!(self.category.as_str(), "all" | "favorites")
                    {
                        self.events.get(&hit.entry).copied().unwrap_or(hit.event)
                    } else {
                        hit.event
                    };
                    Entry {
                        id: hit.entry,
                        event,
                        has_event: true,
                        ..Default::default()
                    }
                })
                .collect::<Vec<_>>();
            // Always hydrate the exact observation in the live catalog. A
            // removed copy leaves a gap, even if identical text was recopied.
            cards.extend(
                load::display(self.session, &requests, false)?
                    .into_iter()
                    .map(Card::new),
            );
            if cards.len() == size || !more {
                break more;
            }
            let end = page.last().ok_or(MISSING)?.entry;
            position = if backwards {
                Position::Before(end)
            } else {
                Position::After(end)
            };
        };
        if history && live.revision() != revision.1 {
            return Err(-603);
        }
        self.revision = Some(revision);
        if cards.is_empty()
            && !self.cards.is_empty()
            && matches!(position, Position::After(_) | Position::Before(_))
        {
            if backwards {
                self.previous = false;
            } else {
                self.more = false;
            }
            return Ok(());
        }
        if backwards {
            cards.reverse();
        }
        self.previous = if backwards { more } else { opposite };
        self.more = self.mode != CYCLE && if backwards { opposite } else { more };
        self.preview = None;
        self.events.clear();
        self.plain.retain(|id| {
            cards.iter().any(|c| c.entry.id == *id)
                || self
                    .book
                    .selection()
                    .is_some_and(|q| q.iter().any(|e| e.id == *id))
        });
        self.book.show(history, cards.iter().map(|c| c.entry.id));
        self.cards = cards;
        Ok(())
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
            self.captions.clear();
        }
        let position = if preserve {
            self.selected.map(Position::At).unwrap_or_default()
        } else {
            Position::Start
        };
        let previous = self.preview.take().filter(|_| preserve);
        self.materialize(position)?;
        self.preview = previous;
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
        // Only a preserving refresh may reuse the old detail. Explicit
        // commands such as retrying an offline image need a fresh token.
        let previous = self
            .preview
            .take()
            .filter(|card| preserve && self.selected == Some(card.entry.id));
        let offset = previous
            .as_ref()
            .and_then(|card| ClipboardFrame::get(card.token))
            .map_or(0, |frame| frame.event_offset);
        self.load_timeline(offset, previous)?;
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
                self.materialize(Position::Start)?;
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
        self.load_timeline(0, None)
    }
    fn load_timeline(&mut self, offset: usize, previous: Option<Card>) -> Result<()> {
        self.preview = None;
        self.book.bind(None);
        if self.mode != HISTORY {
            return Ok(());
        }
        let Some(i) = self.index() else {
            return Ok(());
        };
        let entry = self.plan(&self.cards[i]);
        let (actual, frame) = load::timeline(self.session, entry, offset)?;
        if offset != 0 && offset >= frame.event_total {
            return self.load_preview();
        }
        if let Some(card) =
            previous.filter(|card| card.entry == actual && frame.unchanged_preview(card.token))
        {
            frame.focus_preview(&mut self.book, card.token);
            self.preview = Some(card);
            return Ok(());
        }
        let token = frame.bind_preview(&mut self.book);
        self.preview = Some(Card {
            entry: actual,
            token,
        });
        Ok(())
    }
    pub fn step(&mut self, delta: i64) -> Result<()> {
        let pos = self.index();
        let decision = self.focus.advance(Input {
            op: STEP,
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
            Action::Previous | Action::Next => self.turn(decision.action == Action::Previous),
            Action::Select => {
                self.issue = 0;
                self.selected = Some(self.cards[decision.index].entry.id);
                self.load_preview()
            }
            _ => Ok(()),
        }
    }
}
