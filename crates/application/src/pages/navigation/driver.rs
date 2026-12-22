//! The desktop owns the event loop. It launches reads on the application's
//! single cancellable queue and receives only a generation when one is ready.
//! The workspace calendar maps civil days through local DST boundaries.
use super::*;
use crate::filters::{Seed, Values};
use andthen_core::browse::navigation::{DateBits, Filter, ItemKind, Receipt, Section};
use std::cell::Cell;

type Calendar = fn(i32, bool) -> f64;

#[derive(Default)]
pub(super) struct Driver {
    scope: Cell<Uuid>,
    revision: Cell<u64>,
    calendar: Cell<Option<Calendar>>,
    preview: Cell<Option<Uuid>>,
}

impl Driver {
    pub(super) fn invalidate(&self) {
        self.scope.set(Uuid::new_v4());
        self.revision.set(0);
        self.preview.set(None);
    }

    fn today(&self) -> u64 {
        self.calendar.get().map_or(0, |day| day(0, false) as u64)
    }

    fn default_filter(&self) -> Filter {
        let today = encode_day(self.today()).unwrap_or(DateBits(0));
        Filter {
            query: String::new(),
            source: String::new(),
            tag: String::new(),
            status: None,
            kind: None,
            online: 0,
            starred: false,
            retained: false,
            by_date: false,
            start: today.clone(),
            end: today,
        }
    }
}

impl Library {
    pub(crate) fn preview_id(&self) -> Option<Uuid> {
        self.driver.preview.get()
    }
    pub(crate) fn set_preview_id(&self, id: Option<Uuid>) {
        if self.driver.preview.replace(id) != id {
            self.gallery.take();
        }
    }
}

fn day_string(n: u64) -> String {
    format!("{:04}-{:02}-{:02}", n / 10000, (n / 100) % 100, n % 100)
}

// A civil date is stored as a UTC-midnight calendar key in the existing
// reference-date format. Query bounds are resolved independently in the
// user's current zone, so a DST day may be 23 or 25 hours long.
const REFERENCE: i64 = 978_307_200;
fn encode_day(day: u64) -> Option<DateBits> {
    let month = time::Month::try_from((day / 100 % 100) as u8).ok()?;
    let date =
        time::Date::from_calendar_date((day / 10000) as i32, month, (day % 100) as u8).ok()?;
    let seconds = date.midnight().assume_utc().unix_timestamp() - REFERENCE;
    Some(DateBits((seconds as f64).to_bits()))
}

fn civil(bits: &DateBits) -> u64 {
    let seconds = (f64::from_bits(bits.0) as i64).saturating_add(REFERENCE);
    let Ok(date) = time::OffsetDateTime::from_unix_timestamp(seconds) else {
        return 0;
    };
    date.year().max(0) as u64 * 10000 + date.month() as u64 * 100 + date.day() as u64
}

fn parse_day(s: &str) -> Option<DateBits> {
    let n = s.replace('-', "").parse().ok()?;
    if !(10101..=99991231).contains(&n) || day_string(n) != s {
        return None;
    }
    encode_day(n)
}

impl Library {
    pub fn navigation_matches(&self) -> Vec<andthen_storage::content::Hit> {
        let Some(card) = self.active_card() else {
            return vec![];
        };
        let Some(frame) = self.frame() else {
            return vec![];
        };
        frame
            .hits(&card.key)
            .iter()
            .filter(|hit| hit.reference().is_none() && hit.turn.is_some())
            .cloned()
            .collect()
    }
    pub fn choose_navigation(&self, hit: &andthen_storage::content::Hit) -> bool {
        if !self.navigation_matches().contains(hit) {
            return false;
        }
        self.navigation_hit.replace(Some(hit.clone()));
        true
    }
    fn current_navigation(&self, id: Uuid) -> Option<andthen_storage::content::Hit> {
        let frame = self.frame()?;
        if self.active_card()?.key != *id.as_bytes() {
            return None;
        }
        if let Some(hit) = self
            .navigation_hit
            .borrow()
            .as_ref()
            .filter(|hit| hit.owner == id && frame.hits(id.as_bytes()).contains(hit))
        {
            return Some(hit.clone());
        }
        frame
            .hits(id.as_bytes())
            .iter()
            .find(|hit| {
                matches!(hit.target,
            andthen_storage::content::Target::Navigation{conversation} if conversation==id)
            })
            .cloned()
    }
    pub fn navigation_hit(&self, id: Uuid) -> Option<andthen_storage::content::Hit> {
        if self.active_card()?.key != *id.as_bytes() {
            return None;
        }
        self.current_navigation(id).or_else(|| {
            self.navigation_hit
                .borrow()
                .as_ref()
                .filter(|hit| hit.owner == id)
                .cloned()
        })
    }
    pub fn visit(&self, section: Section, id: Option<Uuid>) {
        self.navigation_hit
            .replace(if section == Section::Conversations {
                id.and_then(|id| self.current_navigation(id))
            } else {
                None
            });
        self.flush_notes();
        self.state.borrow_mut().visit(section, id);
        self.departed();
        self.rows.borrow_mut().dirty = true;
    }

    pub(crate) fn removed(&self, ids: &[Uuid]) {
        self.state.borrow_mut().prune(ids);
        self.cancel();
        self.rows.borrow_mut().dirty = true;
    }

    pub fn close_page(&self) {
        self.navigation_hit.take();
        self.import_picker.take();
        self.committed.take();
        self.media_updated.take();
        self.probe.take();
        self.set_preview_id(None);
        self.inspector.take();
        self.flush_notes();
        self.cancel();
        self.state.borrow_mut().cancel();
        self.rows.borrow_mut().dirty = true;
    }

    pub fn reset_filter(&self) {
        if !self.query().is_empty() {
            self.navigation_hit.take();
        }
        self.driver.scope.set(Uuid::new_v4());
        self.driver.revision.set(0);
        self.state
            .borrow_mut()
            .set_filter(self.driver.default_filter());
        self.rows.borrow_mut().dirty = true;
    }

    pub fn filter_seed(&self) -> Seed {
        let driver = &self.driver;
        if driver.scope.get().is_nil() {
            driver.scope.set(Uuid::new_v4());
        }
        let state = self.state.borrow();
        let Some(f) = state.filter() else {
            return Seed::default();
        };
        Seed {
            scope: driver.scope.get().to_string(),
            revision: driver.revision.get(),
            today: day_string(driver.today()),
            values: Values {
                source: f.source.clone(),
                tag: f.tag.clone(),
                status: f.status.clone(),
                kind: f.kind.map(|k| {
                    match k {
                        ItemKind::Capture => "capture",
                        ItemKind::Clipboard => "clipboard",
                        ItemKind::Note => "note",
                        ItemKind::Recording => "recording",
                        ItemKind::Conversation => "conversation",
                    }
                    .to_owned()
                }),
                online: f.online as u8,
                starred: f.starred,
                retained: f.retained,
                by_date: f.by_date,
                start: day_string(civil(&f.start)),
                end: day_string(civil(&f.end)),
            },
        }
    }

    pub fn commit_filter(&self, section: &str, scope: &str, revision: u64, values: Values) -> bool {
        let driver = &self.driver;
        if section != self.section()
            || driver.scope.get().is_nil()
            || Uuid::parse_str(scope).ok() != Some(driver.scope.get())
            || driver.revision.get().checked_add(1) != Some(revision)
        {
            return false;
        }
        let (Some(start), Some(end)) = (parse_day(&values.start), parse_day(&values.end)) else {
            return false;
        };
        let kind = match values.kind.as_deref() {
            None => None,
            Some("capture") => Some(ItemKind::Capture),
            Some("clipboard") => Some(ItemKind::Clipboard),
            Some("note") => Some(ItemKind::Note),
            Some("recording") => Some(ItemKind::Recording),
            Some("conversation") => Some(ItemKind::Conversation),
            _ => return false,
        };
        let filter = Filter {
            query: self.query(),
            kind,
            source: values.source,
            tag: values.tag,
            status: values.status,
            online: values.online.into(),
            starred: values.starred,
            retained: values.retained,
            by_date: values.by_date,
            start,
            end,
        };
        self.state.borrow_mut().set_filter(filter);
        self.rows.borrow_mut().dirty = true;
        driver.revision.set(revision);
        true
    }

    pub fn request_page(
        &self,
        store: Arc<Live>,
        mode: Mode,
        backwards: bool,
    ) -> Result<Option<async_channel::Receiver<u64>>, i32> {
        if self.state.borrow().filter().is_none() {
            self.reset_filter();
        }
        let (lower, upper) = {
            let state = self.state.borrow();
            let filter = state.filter().ok_or(-1)?;
            if filter.by_date {
                let day = self.driver.calendar.get().ok_or(-1)?;
                let start = day(civil(&filter.start) as i32, false);
                let end = day(civil(&filter.end) as i32, true);
                if !start.is_finite() || !end.is_finite() {
                    return Err(-1);
                }
                (start, end)
            } else {
                (0., 0.)
            }
        };
        let intent = Intent {
            start: Start::new(mode, self.driver.preview.get().is_some()),
            filter: None,
            lower,
            upper,
            backwards,
        };
        let (tx, rx) = async_channel::bounded(1);
        let localize = self.localizer.get().ok_or(-1)?;
        let running = self.enqueue(intent, Some(store), localize, move |gen_id| {
            let _ = tx.try_send(gen_id);
        })?;
        Ok(running.then_some(rx))
    }

    pub fn accept_page(&self, generation: u64) -> Option<Receipt> {
        let mut ready = self.pending.lock().unwrap();
        if ready.generation != Some(generation) {
            return None;
        }
        let Pending {
            store,
            revision,
            filter,
            page,
            ..
        } = std::mem::take(&mut *ready);
        drop(ready);
        let page = page.filter(|_| {
            store
                .upgrade()
                .is_some_and(|live| live.accepts_revision(revision))
        });
        let mut request = Finished::new(generation, self.driver.preview.get());
        request.old_first = self
            .frame()
            .and_then(|f| f.cards.first().map(|c| Uuid::from_bytes(c.key)));
        request.destination = page
            .as_ref()
            .and_then(|p| p.destination)
            .map(Uuid::from_bytes);
        let draft_ids: Vec<_> = self
            .listed_drafts()
            .into_iter()
            .map(Uuid::into_bytes)
            .collect();
        let keys = page.as_ref().map(|page| {
            page.frame
                .cards
                .iter()
                .map(|card| Uuid::from_bytes_ref(&card.key))
        });
        let mut receipt = self
            .state
            .borrow_mut()
            .finish_current(request, keys, &draft_ids);
        // The reducer acknowledges failures to clear its running flag. A
        // failed worker did not produce a page that the UI may install.
        receipt.accepted &= page.is_some();
        if !receipt.current {
            return None;
        }
        if receipt.accepted
            && let (Some(page), Some(filter)) = (page, filter)
        {
            self.visible.replace(Some(Visible {
                store,
                revision,
                frame: page.frame,
                filter,
            }));
            self.set_preview_id(receipt.preview);
            if page.reset {
                self.details.take();
            }
        }
        Some(receipt)
    }
}

// Each workspace owns its own date and media policy. Queued reads copy the
// function pointers without borrowing a GPUI window or a mutable global.
impl Library {
    pub fn local_dates(&self, format: fn(f64) -> (String, String), calendar: Calendar) {
        self.media_dates(format, calendar, |_| false);
    }

    pub fn media_dates(
        &self,
        format: fn(f64) -> (String, String),
        calendar: Calendar,
        movie: fn(&str) -> bool,
    ) {
        self.driver.calendar.set(Some(calendar));
        self.localizer.set(Some(LocalizeDate { format, movie }));
    }
}
