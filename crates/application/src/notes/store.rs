//! A pending note is identified by (book, record, revision). The store lease
//! covers resolving that revision, replacing the body and index in one
//! transaction, and advancing the baseline before a later writer can enter.
use super::{DraftBook, Write, write};
use andthen_storage::documents::Catalog;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MISSING: i32 = -1;
pub(super) const INVALID: i32 = -2;
const CONFLICT: i32 = -3;
pub(super) const STALE: i32 = -4;

pub(crate) fn create_note(
    catalog: &Catalog<'_>,
    id: &str,
    now: f64,
    text: &str,
) -> Result<(), i32> {
    catalog.create_note(id, now, text)
}

#[derive(Deserialize)]
struct Body<'a> {
    id: String,
    kind: String,
    #[serde(borrow)]
    version: &'a RawValue,
    #[serde(borrow)]
    text: &'a RawValue,
}
impl Body<'_> {
    fn version(&self) -> Result<i64, i32> {
        serde_json::from_str::<i64>(self.version.get())
            .ok()
            .filter(|v| *v > 0)
            .ok_or(INVALID)
    }
}

pub(super) fn read_note(
    catalog: &Catalog<'_>,
    id: Uuid,
    body: bool,
) -> Result<Option<(i64, String)>, i32> {
    let key = id.to_string().to_ascii_uppercase();
    let Some(data) = catalog.note_body(&key)? else {
        return Ok(None);
    };
    let note: Body<'_> = serde_json::from_slice(&data).map_err(|_| INVALID)?;
    if note.kind != "note" || note.id != key {
        return Err(INVALID);
    }
    if !body {
        return Ok(Some((note.version()?, String::new())));
    }
    Ok(Some((
        note.version()?,
        serde_json::from_str(note.text.get()).map_err(|_| INVALID)?,
    )))
}

fn save(
    catalog: &Catalog<'_>,
    book: &DraftBook,
    id: Uuid,
    revision: u64,
    text: &str,
) -> Result<bool, i32> {
    let key = id.to_string().to_ascii_uppercase();
    let raw = catalog.note_body(&key)?.ok_or(MISSING)?;
    let note: Body<'_> = serde_json::from_slice(&raw).map_err(|_| INVALID)?;
    if note.kind != "note" || note.id != key {
        return Err(MISSING);
    }
    let current: String = serde_json::from_str(note.text.get()).map_err(|_| INVALID)?;
    let mut result = Ok(false);
    let status = write(
        book,
        id,
        revision,
        note.version()?,
        &current,
        text,
        |expected| {
            let Some(expected) = expected else {
                return true;
            };
            result = (|| {
                if current != expected {
                    return Err(CONFLICT);
                }
                if !catalog.replace_note(&key, &raw, text)? {
                    return Err(CONFLICT);
                }
                Ok(true)
            })();
            result.is_ok()
        },
    );
    match status {
        Write::Conflict => Err(CONFLICT),
        Write::Stale => Err(STALE),
        Write::RolledBack | Write::Written => result,
    }
}

#[derive(Default)]
#[repr(C)]
pub(super) struct Receipt {
    pub(super) id: [u8; 16],
    pub(super) code: i32,
    pub(super) changed: bool,
}
pub(super) fn submit(
    catalog: Catalog<'_>,
    book: Option<&DraftBook>,
    op: u32,
    id: Uuid,
    revision: u64,
    supplied: &str,
) -> Result<Receipt, i32> {
    let draft;
    let text = if op == 1 || revision == 0 {
        supplied
    } else {
        draft = book
            .and_then(|b| b.note(id))
            .filter(|n| n.revision == revision)
            .ok_or(STALE)?;
        &draft.text
    };
    let (id, changed) = match op {
        1 | 3 => {
            let new = Uuid::new_v4();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| INVALID)?
                .as_secs_f64();
            create_note(&catalog, &new.to_string().to_ascii_uppercase(), now, text)?;
            (new, true)
        }
        2 => (id, save(&catalog, book.ok_or(STALE)?, id, revision, text)?),
        _ => return Err(INVALID),
    };
    Ok(Receipt {
        id: *id.as_bytes(),
        changed,
        code: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use andthen_storage::live::Live;

    fn session(run: impl FnOnce(&Live)) {
        let folder = std::env::temp_dir().join(format!("AndThen-notes-{}", Uuid::new_v4()));
        let live = Live::open(&folder, false, 1 << 20).unwrap();
        run(&live);
        drop(live);
        std::fs::remove_dir_all(folder).unwrap();
    }

    fn create(live: &Live, text: &str) -> Uuid {
        let saved = live
            .write(|db| submit(db, None, 1, Uuid::nil(), 0, text))
            .unwrap();
        assert!(saved.changed);
        Uuid::from_bytes(saved.id)
    }

    fn matching(live: &Live, text: &str) -> Vec<Uuid> {
        let mut result = Vec::new();
        live.read(|db, _| {
            db.matching_ids(text, Some("note"), false, false, |id| {
                result.push(Uuid::parse_str(id).unwrap());
                Ok(())
            })
        })
        .unwrap();
        result
    }

    #[test]
    fn live_edits_reuse_the_draft_and_replace_the_index_atomically() {
        session(|live| {
            let id = create(live, "中文初稿");
            let book = DraftBook::default();
            let text = "海岸\0Cafe\u{301}\r\n第二行";
            let (_, first, _) = book.edit(id, 1, "中文初稿", "过期版本", false).unwrap();
            let (_, next, _) = book.edit(id, 1, "中文初稿", text, false).unwrap();
            let update = |rev| live.write(|db| submit(db, Some(&book), 2, id, rev, ""));
            assert!(matches!(update(first), Err(STALE)));
            assert_eq!(matching(live, "初稿"), [id]);
            assert!(update(next).unwrap().changed);
            assert!(!update(next).unwrap().changed);
            assert!(matching(live, "初稿").is_empty());
            assert_eq!(matching(live, "第二行"), [id]);
            let saved = live
                .write(|db| db.note_body(&id.to_string().to_ascii_uppercase()))
                .unwrap()
                .unwrap();
            let row: serde_json::Value = serde_json::from_slice(&saved).unwrap();
            assert_eq!(row["version"], 2);
            assert_eq!(row["text"], text);
            assert_eq!(row["title"], "海岸\0Cafe\u{301}");
        });
    }

    #[test]
    fn checking_then_unchecking_a_task_invalidates_an_older_draft() {
        session(|live| {
            let id = create(live, "- [ ] A");
            let stale = DraftBook::default();
            let (_, rev, _) = stale.edit(id, 1, "- [ ] A", "uncommitted", true).unwrap();
            let other = DraftBook::default();
            for (version, before, text) in [(1, "- [ ] A", "- [x] A"), (2, "- [x] A", "- [ ] A")] {
                let (_, ticket, _) = other.edit(id, version, before, text, true).unwrap();
                assert!(
                    live.write(|db| submit(db, Some(&other), 2, id, ticket, ""))
                        .unwrap()
                        .changed
                );
                assert_eq!(other.note(id).unwrap().version, version + 1);
            }
            assert!(matches!(
                live.write(|db| submit(db, Some(&stale), 2, id, rev, "")),
                Err(CONFLICT)
            ));
            assert_eq!(stale.note(id).unwrap().text.as_ref(), "uncommitted");
            assert_eq!(
                live.read(|db, _| read_note(&db, id, true)).unwrap(),
                Some((3, "- [ ] A".into()))
            );
        });
    }

    #[test]
    fn conflicting_changes_stay_in_the_book_and_can_be_copied() {
        session(|live| {
            let id = create(live, "别人已保存");
            let book = DraftBook::default();
            let (_, rev, _) = book.edit(id, 1, "本地基线", "待恢复的草稿", false).unwrap();
            assert!(matches!(
                live.write(|db| submit(db, Some(&book), 2, id, rev, "")),
                Err(CONFLICT)
            ));
            let saved = live
                .write(|db| submit(db, Some(&book), 3, id, rev, ""))
                .unwrap();
            assert_ne!(saved.id, *id.as_bytes());
            assert_eq!(matching(live, "别人"), [id]);
            assert_eq!(matching(live, "恢复"), [Uuid::from_bytes(saved.id)]);
        });
    }
}
