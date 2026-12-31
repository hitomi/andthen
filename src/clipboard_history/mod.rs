//! Local clipboard history. All operations are blocking. Files are references
//! and never owned by the history database, even after the last reference goes.
mod query;

use crate::Content;
use anyhow::{Context, Result, ensure};
use once_cell::sync::OnceCell;
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};

pub use query::{Cursor, Deletion, Filter, Item, Moment, Query};

pub struct DeletedCopy {
    item: i64,
    event: i64,
    time: i64,
    favorite: bool,
    pinned: bool,
    record: CopyRecord,
}

pub struct History {
    db: Mutex<Connection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i64)]
pub enum Kind {
    Text = 0,
    Image = 1,
    Video = 2,
    Audio = 3,
    Files = 4,
    Mixed = 5,
}

impl Kind {
    pub fn of(parts: &[Content]) -> Self {
        if let [part] = parts {
            return match part {
                Content::Text(_) => Self::Text,
                Content::Image { .. } => Self::Image,
                Content::Path(_) => match part.mime().split_once('/') {
                    Some(("image", _)) => Self::Image,
                    Some(("video", _)) => Self::Video,
                    Some(("audio", _)) => Self::Audio,
                    _ => Self::Files,
                },
            };
        }
        if parts.iter().all(|part| matches!(part, Content::Text(_))) {
            Self::Text
        } else if parts.iter().all(|part| matches!(part, Content::Path(_))) {
            Self::Files
        } else {
            Self::Mixed
        }
    }
}

#[derive(Default, Clone)]
pub struct Source {
    pub app: Option<String>,
    pub url: Option<String>,
}

/// Rich representations belong to a specific text part of one copy.
#[derive(Clone, Serialize, Deserialize)]
pub struct RichText {
    part: usize,
    rtf: Option<String>,
    html: Option<String>,
}

impl RichText {
    pub fn part(&self) -> usize {
        self.part
    }

    pub fn rtf(&self) -> Option<&str> {
        self.rtf.as_deref()
    }

    pub fn html(&self) -> Option<&str> {
        self.html.as_deref()
    }

    /// Discard binary and media-bearing alternatives. Retained markup is still
    /// untrusted clipboard text, never a document to render or load.
    pub fn from_bytes(part: usize, rtf: Option<Vec<u8>>, html: Option<Vec<u8>>) -> Option<Self> {
        let text = |bytes: Vec<u8>, excluded: &[&str]| {
            let value = String::from_utf8(bytes).ok()?;
            let lower = value.to_ascii_lowercase();
            (!value.is_empty()
                && !value.contains('\0')
                && !excluded.iter().any(|s| lower.contains(s)))
            .then_some(value)
        };
        let rtf = rtf
            .and_then(|b| text(b, &[r"\pict", r"\object", r"\objdata", r"\bin"]))
            .filter(|s| s.starts_with(r"{\rtf") && s.trim_end().ends_with('}'));
        let html = html.and_then(|b| {
            text(
                b,
                &[
                    "data:", "url(", "@import", "<img", "<svg", "<object", "<video", "<audio",
                    "<embed", "<iframe", "<picture", "<source", "<script", "<link",
                ],
            )
        });
        (rtf.is_some() || html.is_some()).then_some(Self { part, rtf, html })
    }

    fn into_bytes(self) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
        (
            self.rtf.map(String::into_bytes),
            self.html.map(String::into_bytes),
        )
    }

    /// Never publish unchecked alternatives from a previous database version.
    fn restore(json: &str) -> Result<Vec<Self>> {
        let formats: Vec<Self> = serde_json::from_str(json)?;
        ensure!(!formats.is_empty(), "Missing clipboard formatting");
        formats
            .into_iter()
            .map(|format| {
                let part = format.part;
                let (rtf, html) = format.into_bytes();
                Self::from_bytes(part, rtf, html).context("Invalid clipboard formatting")
            })
            .collect()
    }
}

/// Ordered content identifies an entry. Formatting and provenance belong to one copy.
#[derive(Default, Clone)]
pub struct CopyRecord {
    pub parts: Vec<Content>,
    pub source: Source,
    pub formats: Vec<RichText>,
    /// Paths which originally contained image data, not file references.
    pub image_parts: Vec<usize>,
}

impl From<Content> for CopyRecord {
    fn from(content: Content) -> Self {
        Self {
            parts: vec![content],
            ..Self::default()
        }
    }
}

impl CopyRecord {
    fn body(&self) -> Result<String> {
        ensure!(!self.parts.is_empty(), "Empty clipboard content");
        let mut body = String::new();
        for part in &self.parts {
            let text = match part {
                Content::Text(text) => text.as_ref(),
                Content::Image { .. } => anyhow::bail!("Save clipboard images before indexing"),
                Content::Path(path) => {
                    ensure!(path.is_absolute(), "Expected an absolute clipboard path");
                    path.to_str().context("Clipboard path is not valid UTF-8")?
                }
            };
            ensure!(
                !text.is_empty() && !text.contains('\0'),
                "Invalid clipboard content"
            );
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(text);
        }
        for format in &self.formats {
            ensure!(
                matches!(self.parts.get(format.part), Some(Content::Text(_))),
                "Invalid text part"
            );
        }
        for &index in &self.image_parts {
            ensure!(
                matches!(self.parts.get(index), Some(Content::Path(_))),
                "Invalid image part"
            );
        }
        Ok(body)
    }
}

impl History {
    pub fn local() -> Result<&'static Self> {
        static LOCAL: OnceCell<History> = OnceCell::new();
        LOCAL.get_or_try_init(|| Self::open(&crate::library::local_dir()?))
    }

    pub fn open(local: &Path) -> Result<Self> {
        fs::create_dir_all(local)?;
        let mut db = Connection::open(local.join("Clipboard.sqlite"))?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("schema.sql"))?;
        if !tx.column_exists(None, "events", "image_parts")? {
            tx.execute("ALTER TABLE events ADD COLUMN image_parts TEXT", [])?;
        }
        if tx.column_exists(None, "events", "source_copy")? {
            tx.execute_batch(
                "DROP INDEX IF EXISTS paste_sources;
                 ALTER TABLE events DROP COLUMN source_copy;",
            )?;
        }
        if tx.column_exists(None, "events", "pasted")? {
            // Keep every copy and its formats. The delete trigger also removes
            // the old paste destinations from search.
            tx.execute_batch(
                "DELETE FROM events WHERE pasted;
                 UPDATE items SET last_event=(SELECT max(id) FROM events WHERE item=items.id);
                 ALTER TABLE events DROP COLUMN pasted;",
            )?;
        }
        tx.commit()?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Returns the stable item id, including for a repeat copy.
    pub fn record_copy(&self, copy: &CopyRecord) -> Result<i64> {
        self.record_copy_if(copy, || true)
    }

    /// The caller can revoke a pending write while it waits for SQLite or
    /// indexes a large copy. Roll back the item, event and search row together.
    pub fn record_copy_if(&self, copy: &CopyRecord, current: impl Fn() -> bool) -> Result<i64> {
        self.record_copy_at_if(copy, jiff::Timestamp::now().as_millisecond(), current)
    }

    pub fn record_copy_at_if(
        &self,
        copy: &CopyRecord,
        time_ms: i64,
        current: impl Fn() -> bool,
    ) -> Result<i64> {
        self.insert(copy, time_ms, None, current)
    }

    fn insert(
        &self,
        copy: &CopyRecord,
        time_ms: i64,
        restore: Option<&DeletedCopy>,
        current: impl Fn() -> bool,
    ) -> Result<i64> {
        let body = copy.body()?;
        let content = serde_json::to_string(&copy.parts)?;
        let digest = Sha256::digest(content.as_bytes());
        let formats = (!copy.formats.is_empty())
            .then(|| serde_json::to_string(&copy.formats))
            .transpose()?;
        // An empty list distinguishes a copied image file from a legacy row
        // that predates the distinction between files and image data.
        let images = copy
            .parts
            .iter()
            .any(|p| matches!(p, Content::Path(_)))
            .then(|| serde_json::to_string(&copy.image_parts))
            .transpose()?;
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(current(), "Clipboard write cancelled");
        // Index a fixed-size key, then verify the complete, lossless identity.
        let existing = tx
            .query_row(
                "SELECT id FROM items WHERE digest=? AND content=?",
                params![digest.as_slice(), content],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let id = match existing {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO items(id,digest,content,kind,preview,created_ms)
                     VALUES(?,?,?,?,?,?)",
                    params![
                        restore.map(|copy| copy.item),
                        digest.as_slice(),
                        content,
                        Kind::of(&copy.parts) as i64,
                        body.chars().take(160).collect::<String>(),
                        time_ms,
                    ],
                )?;
                tx.last_insert_rowid()
            }
        };
        let source = &copy.source;
        tx.execute(
            "INSERT INTO events(id,item,time_ms,app,url,formats,image_parts) VALUES(?,?,?,?,?,?,?)",
            params![
                restore.map(|copy| copy.event),
                id,
                time_ms,
                source.app,
                source.url,
                formats,
                images
            ],
        )?;
        let event = tx.last_insert_rowid();
        // A new copy can recreate the deleted item before undo. Combine the
        // flags only then, preserving later edits to an item that never went away.
        let flags = restore.filter(|copy| existing != Some(copy.item));
        tx.execute(
            "UPDATE items SET last_event=max(coalesce(last_event,0),?), created_ms=min(created_ms,?),
             favorite=favorite OR ?, pinned=pinned OR ? WHERE id=?",
            params![event, time_ms, flags.is_some_and(|d| d.favorite), flags.is_some_and(|d| d.pinned), id],
        )?;
        tx.execute(
            "INSERT INTO search(rowid,item,body,app,url) VALUES(?,?,?,?,?)",
            params![
                event,
                id,
                existing.is_none().then(|| body.to_lowercase()),
                source.app.as_deref().map(str::to_lowercase),
                source.url.as_deref().map(str::to_lowercase)
            ],
        )?;
        ensure!(current(), "Clipboard write cancelled");
        tx.commit()?;
        Ok(id)
    }

    pub fn content(&self, id: i64) -> Result<Vec<Content>> {
        let json: String =
            self.db
                .lock()
                .query_row("SELECT content FROM items WHERE id=?", [id], |r| r.get(0))?;
        Ok(serde_json::from_str(&json)?)
    }

    /// Include mixed entries and files copied directly, even if the original image event is gone.
    pub fn referenced_paths(&self) -> Result<HashSet<String>> {
        let db = self.db.lock();
        let mut statement = db.prepare(
            "SELECT part.value->>'$.Path' FROM items, json_each(items.content) part
             WHERE items.kind != 0 AND part.value->>'$.Path' IS NOT NULL",
        )?;
        let paths = statement.query_map([], |row| row.get::<_, String>(0))?;
        paths.map(|path| Ok(path?.to_ascii_lowercase())).collect()
    }

    /// Fetch a specific copy and its shared content in one snapshot.
    /// Explicit text/path exports must still work if the original format is damaged.
    pub fn replay(&self, item: i64, event: i64, original: bool) -> Result<Option<CopyRecord>> {
        let row = self
            .db
            .lock()
            .query_row(
                "SELECT i.content,e.app,e.url,
                        CASE WHEN ?3 THEN e.formats END, CASE WHEN ?3 THEN e.image_parts END
                 FROM events e JOIN items i ON i.id=e.item
                 WHERE e.item=?1 AND e.id=?2",
                params![item, event, original],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        Source {
                            app: row.get(1)?,
                            url: row.get(2)?,
                        },
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((content, source, formats, images)) = row else {
            return Ok(None);
        };
        let parts: Vec<Content> = serde_json::from_str(&content)?;
        let image_parts = match images {
            Some(json) => serde_json::from_str(&json)?,
            // Older databases treated a lone image path as pixels. The
            // multi-item reader grouped files separately from mixed media.
            None if original && matches!(Kind::of(&parts), Kind::Image | Kind::Mixed) => parts
                .iter()
                .enumerate()
                .filter_map(|(i, p)| matches!(p, Content::Path(_)).then_some(i))
                .collect(),
            None => Vec::new(),
        };
        Ok(Some(CopyRecord {
            parts,
            source,
            image_parts,
            formats: formats
                .as_deref()
                .map(RichText::restore)
                .transpose()?
                .unwrap_or_default(),
        }))
    }
}
