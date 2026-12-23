//! A deletion proof or preview belongs to exactly one workspace.
//! The native window never receives a read handle or can alter the proof.
use super::{INVALID, Result, masks};
use crate::{
    library::{Error, Mutation},
    workspace::CatalogSession,
};
use andthen_core::input::clipboard::history::{Focus, History};
use andthen_storage::clipboard::index::{Entry, match_key};
use andthen_storage::documents::Catalog;
use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use uuid::Uuid;
const CONFLICT: i32 = -603;
const MISSING: i32 = -14;

struct Clear {
    needle: String,
    category: String,
    all: bool,
    rows: Vec<Entry>,
    outside: usize,
}
enum Snapshot {
    Clear(Clear),
    Selected {
        frame: u64,
        revision: u64,
        rows: Vec<Entry>,
    },
}
struct Task {
    review: super::order::Review,
    session: u64,
    snapshot: Snapshot,
}
impl Snapshot {
    fn rows(&self) -> &[Entry] {
        match self {
            Self::Clear(clear) => &clear.rows,
            Self::Selected { rows, .. } => rows,
        }
    }
}

fn inspect<T>(session: u64, ticket: u64, read: impl FnOnce(&Snapshot) -> T) -> Option<T> {
    let tasks = TASKS.lock().ok()?;
    let task = tasks.get(&ticket)?;
    (task.session == session).then(|| read(&task.snapshot))
}

impl crate::input::DeletionReview {
    pub(crate) fn english_copy_counts(events: usize, positions: usize) -> String {
        let event = if events == 1 { "event" } else { "events" };
        let position = if positions == 1 {
            "position"
        } else {
            "positions"
        };
        format!("{events} copy {event} containing {positions} {position}")
    }
}

impl super::load::ClipboardFrame {
    pub fn deletion(ticket: u64, en: bool) -> Option<crate::input::DeletionReview> {
        use crate::workspace::DesktopWorkspace;
        let session = DesktopWorkspace::worker_token()?;
        let app = DesktopWorkspace::application()?;
        let (owners, members, clear) = inspect(session, ticket, |snapshot| {
            let rows = snapshot.rows();
            let owners: Vec<_> = rows.iter().map(|row| key(row.id)).collect();
            let members = rows.iter().map(|row| row.id).collect();
            let clear = match snapshot {
                Snapshot::Selected { .. } => None,
                Snapshot::Clear(c) => Some((
                    c.all,
                    c.outside,
                    rows.iter().filter(|r| r.favorite).count(),
                    rows.iter().filter(|r| r.pinned).count(),
                    rows.iter().map(|r| r.observations.len()).sum::<usize>(),
                    rows.iter()
                        .flat_map(|r| &r.observations)
                        .map(|o| o.members.len())
                        .sum::<usize>(),
                )),
            };
            (owners, members, clear)
        })?;
        let count = owners.len();
        let pins = app.pins.borrow().linked_count(&members);
        let queued = app
            .paste
            .borrow()
            .upgrade()
            .is_some_and(|p| p.affected(&members, false));
        let mut lines = Vec::new();
        let all = clear.is_some_and(|c| c.0);
        let title = if let Some((all, outside, favorites, pinned, events, positions)) = clear {
            if all && outside > 0 {
                lines.push(if en {
                    let event = if outside == 1 { "event" } else { "events" };
                    format!("Includes {outside} copy {event} outside the current filter.")
                } else {
                    format!("包含当前筛选以外的 {outside} 次复制事件。")
                });
            } else if !all {
                lines.push(
                    if en {
                        "All matches, including items not shown yet, will be deleted."
                    } else {
                        "删除全部匹配项，包含尚未显示的记录。"
                    }
                    .into(),
                );
            }
            lines.push(if en {
                format!("Includes {favorites} favorites and {pinned} pinned items.")
            } else {
                format!("待删除记录中，收藏 {favorites} 条，置顶 {pinned} 条。")
            });
            lines.push(if en {
                let counts = crate::input::DeletionReview::english_copy_counts(events, positions);
                if all {
                    format!("Delete {counts}. Source files will be kept.")
                } else {
                    format!("Delete {counts}. Other events and source files will be kept.")
                }
            } else if all {
                format!("将移除 {events} 次复制事件中的全部 {positions} 个成员位置，源文件将保留。")
            } else {
                format!(
                    "将移除 {events} 次复制事件中的全部 {positions} 个成员位置，未命中事件和源文件将保留。"
                )
            });
            match (en, all) {
                (true, true) => format!("Clear all {count} clipboard items?"),
                (true, false) => format!("Clear matching events in {count} items?"),
                (false, true) => format!("清空全部 {count} 条剪贴板历史？"),
                (false, false) => format!("清空 {count} 条记录中命中的复制事件？"),
            }
        } else {
            lines.push(
                if en {
                    "Other items and original files will be kept."
                } else {
                    "其他记录和源文件将保留。"
                }
                .into(),
            );
            if en {
                format!("Delete {count} items and their usage timelines?")
            } else {
                format!("删除 {count} 条历史及使用时间线？")
            }
        };
        if pins > 0 {
            lines.push(if en {
                format!("{pins} linked pins will stay open until closed individually.")
            } else {
                format!("关联的 {pins} 个贴窗将继续显示，需单独关闭。")
            });
        }
        if queued {
            lines.push(
                if en {
                    "The paste queue will pause at deleted items."
                } else {
                    "粘贴队列将在已删除项暂停。"
                }
                .into(),
            );
        }
        Some(crate::input::DeletionReview {
            title,
            details: lines.join("\n"),
            owners,
            all,
        })
    }
}

static TASKS: LazyLock<Mutex<HashMap<u64, Task>>> = LazyLock::new(Default::default);
fn retain(session: u64, review: super::order::Review, snapshot: Snapshot) -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = NEXT
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| INVALID)?;
    TASKS.lock().map_err(|_| INVALID)?.insert(
        key,
        Task {
            session,
            review,
            snapshot,
        },
    );
    Ok(key)
}
fn consume(session: u64, ticket: u64) -> Result<Task> {
    let mut tasks = TASKS.lock().map_err(|_| INVALID)?;
    if tasks.get(&ticket).is_none_or(|v| v.session != session) {
        return Err(CONFLICT);
    }
    tasks.remove(&ticket).ok_or(CONFLICT)
}
fn discard_review(ticket: u64) {
    let retired = TASKS.lock().ok().and_then(|mut all| all.remove(&ticket));
    drop(retired);
}

impl super::load::ClipboardFrame {
    /// Keep the exact event member with the pixels. Closing the history
    /// window may retire the token while a reader still offers a retry.
    pub fn picture_job(
        token: u64,
    ) -> Result<impl FnOnce() -> Result<crate::capture::recognition::Still> + Send> {
        let frame = Self::get(token).ok_or(MISSING)?;
        if frame.ephemeral || frame.image.is_none() {
            return Err(MISSING);
        }
        let read = Self::selection_job(token).map_err(|_| MISSING)?;
        Ok(move || {
            let selection = read().map_err(|_| MISSING)?;
            let item = selection.single().ok_or(MISSING)?;
            let digest = &item.asset().ok_or(MISSING)?.digest;
            let live = CatalogSession::resolve(frame.session).ok_or(MISSING)?;
            let pixels = live.read(|db, reserved| {
                frame.validate_pixels(&db, item)?;
                if let Some(mask) = &frame.markup {
                    masks::validate(mask)?;
                }
                db.original_for_paste(live.root(), digest, reserved)?
                    .ok_or(-601)
            })?;
            Ok(crate::capture::recognition::Still::history(
                pixels.into(),
                frame.markup.clone().map(Arc::from),
                frame,
                selection,
            ))
        })
    }
}

#[derive(Default)]
struct Query<'a> {
    orders: super::order::Orders,
    session: u64,
    ticket: u64,
    category: &'a str,
    query: &'a str,
    operation: i32,
    all: bool,
    book: Option<&'a History>,
    revision: u64,
}
#[derive(Default)]
struct Reply {
    ticket: u64,
    ids: Vec<[u8; 16]>,
    outside: usize,
}
fn key(bytes: [u8; 16]) -> String {
    Uuid::from_bytes(bytes).to_string().to_ascii_uppercase()
}

pub(crate) fn pending(
    live: &andthen_storage::live::Live,
    owner: &str,
    event: Uuid,
) -> Result<Option<super::commit::Recognition>> {
    live.read(|db, _| {
        let mut target = None;
        db.browse(&[owner.to_owned()], false, |_, row| {
            let doc: serde_json::Value = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if doc["kind"] != "clipboard" || doc["id"] != owner {
                return Err(MISSING);
            }
            if doc["ocr"].is_string() {
                return Ok(());
            }
            if let Some(masks) = row.markup {
                masks::validate(masks)?;
            }
            target = Some(
                super::commit::Recognition::new(
                    Uuid::parse_str(owner).map_err(|_| INVALID)?,
                    doc["version"].as_i64().ok_or(INVALID)?,
                    doc["imageID"].as_str().ok_or(INVALID)?,
                    row.markup,
                )
                .history(event),
            );
            Ok(())
        })?;
        Ok(target)
    })
}

fn active(db: &Catalog<'_>, focus: Focus) -> Result<Entry> {
    let mut rows = db.clipboard_selection(&[focus.id])?;
    rows.pop()
        .filter(|row| {
            row.id == focus.id
                && row.version == focus.version
                && row.used == focus.used
                && row.events == focus.events
                && row.favorite == focus.favorite
                && row.pinned == focus.pinned
        })
        .ok_or(MISSING)
}

fn freeze(db: &Catalog<'_>, book: &History, focus: Focus) -> Result<Vec<Entry>> {
    let current = active(db, focus)?;
    let Some(queue) = book.selection() else {
        return Ok(vec![current]);
    };
    let ids = queue.iter().map(|choice| choice.id).collect::<Vec<_>>();
    if ids.is_empty() {
        return Err(CONFLICT);
    }
    let rows = db.clipboard_selection(&ids)?;
    if rows.len() != queue.len() {
        return Err(CONFLICT);
    }
    for (row, choice) in rows.iter().zip(queue) {
        if row.id != choice.id
            || row.version != choice.version
            || (choice.has_event && db.clipboard_owner(&key(choice.event))? != Some(choice.id))
        {
            return Err(CONFLICT);
        }
    }
    Ok(rows)
}

pub(super) fn match_sample(
    live: &andthen_storage::live::Live,
    text: &str,
    image: Option<&[u8]>,
    paths: Option<&[String]>,
) -> Result<[u8; 16]> {
    let paths = paths
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|_| INVALID)?;
    let fingerprint = match_key(text, image, paths.as_deref())?;
    let (id, _) = live
        .read(|db, _| db.clipboard_match(&fingerprint))?
        .unwrap_or_default();
    Ok(id)
}

impl Query<'_> {
    fn focused(&self, frame: u64) -> Result<(&History, Focus)> {
        // The main-thread history book is borrowed only until run() returns.
        // No callbacks run under this borrow or while holding the store lock.
        let book = self.book.ok_or(CONFLICT)?;
        let focus = book
            .focus(self.session, frame, self.revision)
            .ok_or(CONFLICT)?;
        if super::load::ClipboardFrame::get(frame).is_none() {
            return Err(CONFLICT);
        }
        Ok((book, focus))
    }

    fn run(&self) -> Result<Reply> {
        let live = CatalogSession::resolve(self.session).ok_or(MISSING)?;
        live.check()?;
        let category = self.category;
        let mut result = Reply::default();
        match self.operation {
            4 => {
                let review = self.orders.review()?;
                let needle = andthen_core::search::normalize(self.query);
                if !self.all && category == "all" && needle.is_empty() {
                    return Err(CONFLICT);
                }
                let (rows, outside) =
                    live.read(|db, _| db.clipboard_snapshot(&needle, category, self.all))?;
                result.ids = rows.iter().rev().map(|r| r.id).collect();
                result.outside = outside;
                result.ticket = retain(
                    self.session,
                    review,
                    Snapshot::Clear(Clear {
                        needle,
                        category: category.into(),
                        all: self.all,
                        rows,
                        outside,
                    }),
                )?;
            }
            5 => {
                let task = consume(self.session, self.ticket)?;
                let _clearing = task.review.begin()?;
                let proof = task.snapshot;
                result.ids = proof.rows().iter().map(|row| row.id).collect();
                let ids = proof.rows().iter().map(|e| key(e.id)).collect::<Vec<_>>();
                // BEGIN IMMEDIATE must precede verification, including for a
                // second catalog connection in another process.
                live.publish_record(false, |repo| match proof {
                    Snapshot::Clear(proof) => repo.clear_history(&proof.rows, |db| {
                        let (rows, outside) =
                            db.clipboard_snapshot(&proof.needle, &proof.category, proof.all)?;
                        if rows != proof.rows || proof.outside != outside {
                            return Err(CONFLICT);
                        }
                        Ok(())
                    }),
                    Snapshot::Selected {
                        frame,
                        revision,
                        rows,
                    } => repo.remove_checked(&ids, |db| {
                        let (book, focus) = self.focused(frame)?;
                        if revision != self.revision
                            || freeze(&db, book, focus)
                                .map_err(|e| if e == MISSING { CONFLICT } else { e })?
                                != rows
                        {
                            return Err(CONFLICT);
                        }
                        Ok(())
                    }),
                })?;
            }
            11 | 12 => {
                let (_, focus) = self.focused(self.ticket)?;
                live.publish_record(false, |repo| {
                    let db = repo.catalog();
                    let id = key(active(&db, focus)?.id);
                    let change = if self.operation == 11 {
                        Mutation::ToggleFavorite { id }
                    } else {
                        Mutation::TogglePinned { id }
                    };
                    change.run(db).map_err(|e| match e {
                        Error::Missing => MISSING,
                        Error::Damaged => INVALID,
                        Error::Database(code) => code,
                    })
                })?;
            }
            13 => {
                let review = self.orders.review()?;
                let (book, focus) = self.focused(self.ticket)?;
                let rows = live.read(|db, _| freeze(&db, book, focus))?;
                result.ids = rows.iter().map(|r| r.id).collect();
                result.ticket = retain(
                    self.session,
                    review,
                    Snapshot::Selected {
                        frame: self.ticket,
                        revision: self.revision,
                        rows,
                    },
                )?;
            }
            _ => return Err(INVALID),
        }
        Ok(result)
    }
}

/// A live proof is consumed exactly once. Dismissing a panel also retires its snapshot.
pub(in crate::input) struct Review(pub(in crate::input) u64);
impl Drop for Review {
    fn drop(&mut self) {
        discard_review(self.0);
    }
}

pub(in crate::input) enum Request {
    Remove(u64),
    Favorite(u64),
    Pin(u64),
    ReviewSelection(u64),
    Clear(bool),
}
pub(in crate::input) fn apply(request: Request) -> Result<Option<Review>> {
    let (operation, ticket, all) = match request {
        Request::Remove(token) => (5, token, false),
        Request::Favorite(token) => (11, token, false),
        Request::Pin(token) => (12, token, false),
        Request::ReviewSelection(token) => (13, token, false),
        Request::Clear(all) => (14, 0, all),
    };
    use crate::workspace::DesktopWorkspace;
    let evaluate = || {
        if !matches!(operation, 5 | 11..=14) {
            return Err(INVALID);
        }
        let session = DesktopWorkspace::worker_token().ok_or(MISSING)?;
        let app = DesktopWorkspace::application().ok_or(MISSING)?;
        let _deletion = if operation == 5 {
            // Native pin checkpoints can re-enter the application. Hold
            // neither the history nor the proof lock across that boundary.
            let owners = inspect(session, ticket, |proof| {
                proof.rows().iter().map(|r| r.id).collect()
            })
            .ok_or(CONFLICT)?;
            if !crate::pins::registry::managed::preserve(&app.pins, &owners) {
                return Err(-604);
            }
            if DesktopWorkspace::worker_token() != Some(session) || app.tasks.history.busy() {
                return Err(CONFLICT);
            }
            let ids = owners.into_iter().map(Uuid::from_bytes).collect::<Vec<_>>();
            Some(app.tasks.before_delete(&ids).map_err(|_| CONFLICT)?)
        } else {
            None
        };
        crate::input::history::browser::bind(session, |book, needle, category| {
            Query {
                orders: app.tasks.history.clone(),
                session,
                ticket,
                book: Some(book),
                revision: book.revision(),
                query: needle,
                category,
                all,
                operation: if operation == 14 { 4 } else { operation },
            }
            .run()
        })
    };
    let result = evaluate()?;
    if matches!(operation, 5 | 11 | 12)
        && let Some(app) = DesktopWorkspace::application()
    {
        if operation == 5 {
            let owners = result.ids.iter().copied().collect();
            crate::pins::registry::managed::unlink(&app.pins, &owners);
            if let Some(queue) = app.paste.borrow().upgrade() {
                queue.affected(&owners, true);
            }
        }
        app.library.notify_commit();
    }
    if result.ticket == 0 {
        return Ok(None);
    }
    let review = Review(result.ticket);
    Ok((!result.ids.is_empty()).then_some(review))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::archive::{Content, new_record_id, tests::setup};

    #[test]
    fn history_confirmation_counts_nonmatching_copies_in_the_same_entry() {
        use crate::{
            input::{
                ClipboardFrame,
                archive::{Details, REFERENCE},
                history::browser,
            },
            workspace::DesktopWorkspace,
        };
        use andthen_storage::live::Live;

        for all in [false, true] {
            let (root, db) = setup();
            let mut events = vec![];
            for source in ["Alpha", "Beta"] {
                let event = new_record_id();
                Content {
                    text: "same",
                    details: Details {
                        source: Some(source.into()),
                        ..Default::default()
                    },
                    rich: (source == "Alpha").then_some(br"{\rtf1 same}"),
                    ..Default::default()
                }
                .save(&db, event.clone(), REFERENCE + 1. + events.len() as f64)
                .unwrap();
                events.push(Uuid::parse_str(&event).unwrap());
            }
            {
                let _workspace = DesktopWorkspace::isolated(db.clone());
                browser::history(
                    DesktopWorkspace::worker_token().unwrap(),
                    None,
                    None,
                    false,
                    false,
                );
                let frame = browser::current().unwrap();
                assert_eq!(frame.rows.len(), 1);
                browser::command(
                    "query",
                    &frame.focus.to_string(),
                    &format!("{}:Alpha", frame.serial + 1),
                );
                assert_eq!(browser::active().unwrap().1.event, events[0].into_bytes());
                let review = apply(Request::Clear(all)).unwrap().unwrap();
                let en = ClipboardFrame::deletion(review.0, true).unwrap();
                let zh = ClipboardFrame::deletion(review.0, false).unwrap();
                assert_eq!(en.all, all);
                assert_eq!(en.owners.len(), 1);
                assert_eq!(en.details.contains("Other events"), !all);
                assert_eq!(zh.details.contains("未命中事件"), !all);
                if all {
                    assert!(en.details.contains("2 copy events containing 2 positions"));
                    assert!(
                        en.details
                            .contains("1 copy event outside the current filter")
                    );
                    assert!(zh.details.contains("筛选以外的 1 次复制事件"));
                } else {
                    assert!(en.details.contains("1 copy event containing 1 position."));
                    assert!(zh.details.contains("1 次复制事件中的全部 1 个成员位置"));
                }
                assert!(apply(Request::Remove(review.0)).unwrap().is_none());
                assert!(ClipboardFrame::deletion(review.0, true).is_none());
                browser::close();
            }
            drop(db);
            let reopened = Live::open(&root.0, true, 4096).unwrap();
            reopened
                .read(|db, _| {
                    db.rebuild_search(andthen_core::search::fields)?;
                    assert!(db.history_event(events[0])?.is_empty());
                    assert_eq!(db.history_event(events[1])?.len(), usize::from(!all));
                    let remaining =
                        db.clipboard_page("beta", "all", true, Default::default(), 2)?;
                    assert_eq!(remaining.len(), usize::from(!all));
                    if !all {
                        assert_eq!(remaining[0].event, events[1].into_bytes());
                    }
                    Ok(())
                })
                .unwrap();
        }
    }

    #[test]
    fn clearing_all_matching_pages_rechecks_repeat_without_deleting_notes() {
        use crate::input::archive::{Details, REFERENCE};
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/history.json")).unwrap();
        let (_root, db) = setup();
        let lease = CatalogSession::new(db.clone());
        let query = fixture["query"].as_str().unwrap();
        let count = fixture["count"].as_u64().unwrap() as usize;
        let repeat = fixture["repeatIndex"].as_u64().unwrap() as usize;
        let copy = |i: usize, event: usize| {
            let ctx = &fixture["events"][event];
            Content {
                text: &format!("{query} {i}"),
                details: Details {
                    source: Some(ctx["app"].as_str().unwrap().into()),
                    url: ctx["url"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    ..Default::default()
                },
                ..Default::default()
            }
            .save(
                &db,
                new_record_id(),
                REFERENCE + (1 + event * count + i) as f64,
            )
            .unwrap()
        };
        let ids = (0..count).map(|i| copy(i, 0)).collect::<Vec<_>>();
        let remaining = &fixture["remainingAfterRefresh"];
        let note = new_record_id();
        let text = remaining[0].as_str().unwrap();
        db.repository(|repo| repo.catalog().create_note(&note, REFERENCE, text))
            .unwrap();
        let other = Content {
            text: remaining[1].as_str().unwrap(),
            ..Default::default()
        }
        .save(&db, new_record_id(), REFERENCE)
        .unwrap();
        let review = || {
            Query {
                session: lease.token(),
                operation: 4,
                query,
                category: "text",
                ..Default::default()
            }
            .run()
            .unwrap()
        };
        let delete = |ticket| {
            Query {
                session: lease.token(),
                operation: 5,
                ticket,
                ..Default::default()
            }
            .run()
        };
        let read = |id: &str| db.repository(|repo| repo.body(id)).unwrap();
        let body = read(&note).unwrap();
        let created = || {
            serde_json::from_slice::<serde_json::Value>(&read(&ids[repeat]).unwrap()).unwrap()["created"].clone()
        };
        let first = review();
        assert_eq!(first.ids.len(), count);
        let initial = created();
        assert_eq!(copy(repeat, 1), ids[repeat]);
        assert_eq!(created(), initial);
        let events = super::super::tests::timeline(&db, &ids[repeat]);
        assert_eq!(events[0]["app"], fixture["events"][1]["app"]);
        assert!(events[0].get("url").is_none());
        assert_eq!(events[1]["url"], fixture["events"][0]["url"]);
        assert_eq!(delete(first.ticket).err(), Some(CONFLICT));
        assert!(ids.iter().all(|id| read(id).is_some()));
        delete(review().ticket).unwrap();
        assert!(ids.iter().all(|id| read(id).is_none()));
        assert!(read(&other).is_some());
        assert_eq!(read(&note), Some(body));
    }

    #[test]
    fn order_is_frozen_and_clear_rechecks_equal_timestamp_copies() {
        let (_root, db) = setup();
        let lease = CatalogSession::new(db.clone());
        let session = lease.token();
        let add = |text: &str, time: f64| {
            Content {
                text,
                ..Default::default()
            }
            .save(&db, new_record_id(), time)
            .unwrap()
        };
        let first = add("中文 Ａ", 100.);
        let second = add("中文 b", 101.);
        let req = |operation| Query {
            session,
            operation,
            query: "中文 a",
            category: "text",
            ..Default::default()
        };
        let menu = andthen_storage::clipboard::index::Order::open(db.root()).unwrap();
        let rows = menu.page("", Default::default(), 1).unwrap();
        assert_eq!(key(rows[0].entry), second);
        let initial = req(4).run().unwrap();
        assert_eq!(
            initial.ids,
            db.read(|db, _| db
                .clipboard_page("中文 a", "text", false, Default::default(), 5)
                .map(|rows| rows.into_iter().map(|o| o.entry).collect::<Vec<_>>()))
                .unwrap()
        );
        assert_eq!(initial.ids.len(), 1);
        assert_eq!(key(initial.ids[0]), first);
        let erase = |ticket| Query { ticket, ..req(5) }.run();
        add("中文 Ａ", 100.);
        assert_eq!(erase(initial.ticket).err(), Some(CONFLICT));
        add("中文 Ａ", 102.);
        let frozen = menu.page("", Default::default(), 2).unwrap();
        assert_eq!(key(frozen[0].entry), second);
        assert_eq!(key(frozen[1].entry), first);
        let all = Query {
            all: true,
            ..req(4)
        }
        .run()
        .unwrap();
        assert_eq!(all.outside, 1);
        discard_review(all.ticket);
        let next = req(4).run().unwrap();
        erase(next.ticket).unwrap();
        assert_eq!(erase(next.ticket).err(), Some(CONFLICT));
        assert!(db.repository(|r| r.body(&first)).unwrap().is_none());
        assert!(db.repository(|r| r.body(&second)).unwrap().is_some());
        drop(lease);
        assert_eq!(req(4).run().err(), Some(MISSING));
    }

    #[test]
    fn only_live_detail_and_frozen_queue_can_update_history() {
        use crate::input::archive::load::{ClipboardFrame, display};
        use andthen_core::input::clipboard::{control::Entry as Choice, history::QueueRequest};

        let (_root, db) = setup();
        let lease = CatalogSession::new(db.clone());
        let session = lease.token();
        let add = |text: &str| {
            let event = new_record_id();
            let owner = Content {
                text,
                ..Default::default()
            }
            .save(&db, event.clone(), 100.)
            .unwrap();
            Choice {
                id: Uuid::parse_str(&owner).unwrap().into_bytes(),
                event: Uuid::parse_str(&event).unwrap().into_bytes(),
                version: 1,
                has_event: true,
                original: false,
                plain: false,
            }
        };
        let rows = [add("one"), add("two"), add("three")];
        let ids = rows.map(|r| r.id);
        let mut book = History::default();
        book.show(true, ids);
        let show = |book: &mut History, i: usize| {
            let (_, frame) = display(session, &[rows[i]], true).unwrap().pop().unwrap();
            let token = frame.bind_preview(book);
            assert_ne!(token, 0);
            token
        };
        let run = |book: &History, operation, ticket, revision| {
            Query {
                session,
                operation,
                ticket,
                book: Some(book),
                revision,
                ..Default::default()
            }
            .run()
        };
        let first = show(&mut book, 0);
        run(&book, 11, first, 0).unwrap();
        assert_eq!(run(&book, 11, first, 0).err(), Some(MISSING));
        let second = show(&mut book, 1);
        assert_eq!(run(&book, 12, first, 0).err(), Some(CONFLICT));
        run(&book, 12, second, 0).unwrap();
        let marks = db.read(|db, _| db.clipboard_selection(&ids)).unwrap();
        assert!(marks[0].favorite && marks[1].pinned);
        assert!(!marks[2].favorite && !marks[2].pinned);
        let current = show(&mut book, 0);
        let single = run(&book, 13, current, 0).unwrap();
        assert_eq!(single.ids, vec![ids[0]]);
        let sync = |book: &mut History, revision, count, enabled| {
            let input = QueueRequest {
                revision,
                source: rows[0],
                target: rows[1],
                operation: 3,
                enabled,
                prior: false,
                shift: false,
                command: false,
            };
            assert!(book.revise(input, &rows[..count]));
            book.revision()
        };
        let version = sync(&mut book, 0, 2, true);
        assert_eq!(run(&book, 5, single.ticket, version).err(), Some(CONFLICT));
        let selection = run(&book, 13, current, version).unwrap();
        assert_eq!(selection.ids, ids[..2]);
        add("two");
        assert_eq!(
            run(&book, 5, selection.ticket, version).err(),
            Some(CONFLICT)
        );
        assert_eq!(
            db.read(|db, _| db.clipboard_selection(&ids)).unwrap().len(),
            3
        );
        let selection = run(&book, 13, current, version).unwrap();
        run(&book, 5, selection.ticket, version).unwrap();
        assert_eq!(
            run(&book, 5, selection.ticket, version).err(),
            Some(CONFLICT)
        );
        assert_eq!(
            db.read(|db, _| db.clipboard_selection(&ids)).unwrap(),
            marks[2..]
        );
        let empty = sync(&mut book, version, 0, true);
        let last = show(&mut book, 2);
        assert_eq!(run(&book, 13, last, empty).err(), Some(CONFLICT));
        let single = sync(&mut book, empty, 0, false);
        let final_proof = run(&book, 13, last, single).unwrap();
        assert_eq!(final_proof.ids, vec![ids[2]]);
        run(&book, 5, final_proof.ticket, single).unwrap();
        assert!(
            db.read(|db, _| db.clipboard_selection(&ids))
                .unwrap()
                .is_empty()
        );
        book.show(true, []);
        assert_eq!(run(&book, 11, last, single).err(), Some(CONFLICT));
        for token in [first, second, current, last] {
            ClipboardFrame::retire(token);
        }
    }
}

#[cfg(test)]
mod ordering;
