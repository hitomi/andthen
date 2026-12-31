use super::{DeletedCopy, History, Kind, Source};
use anyhow::Result;
use rusqlite::{TransactionBehavior, params, params_from_iter, types::Value};
use std::ops::Range;

/// Order by copy id even when several copies share a timestamp.
#[derive(Clone, Copy)]
pub struct Cursor {
    pinned: bool,
    event: i64,
}

pub struct Item {
    pub id: i64,
    pub kind: Kind,
    pub preview: String,
    pub created_ms: i64,
    pub copied_ms: i64,
    pub source: Source,
    pub favorite: bool,
    pub pinned: bool,
    pub last_copy: i64,
}

impl Item {
    pub fn cursor(&self) -> Cursor {
        Cursor {
            pinned: self.pinned,
            event: self.last_copy,
        }
    }
}

pub struct Moment {
    pub id: i64,
    pub item: i64,
    pub time_ms: i64,
    pub has_rich_text: bool,
    pub multiple: bool,
    pub source: Source,
    pub kind: Kind,
    pub preview: String,
    pub favorite: bool,
    pub pinned: bool,
}

fn kind(value: i64) -> Result<Kind> {
    Ok(match value {
        0 => Kind::Text,
        1 => Kind::Image,
        2 => Kind::Video,
        3 => Kind::Audio,
        4 => Kind::Files,
        5 => Kind::Mixed,
        _ => anyhow::bail!("Unknown clipboard content type"),
    })
}

#[derive(Default, Clone, PartialEq, Eq)]
pub struct Filter {
    pub item: Option<i64>,
    pub selected_events: Option<Vec<i64>>,
    pub keyword: String,
    /// Application identifiers whose display names contain the keyword.
    pub matching_apps: Vec<String>,
    pub kind: Option<Kind>,
    pub favorites: bool,
    pub pinned: bool,
    pub source: Option<String>,
    /// Inclusive start and exclusive end in Unix milliseconds.
    pub copied_ms: Option<Range<i64>>,
    /// Show the latest matching copy of each item on the timeline.
    pub grouped: bool,
}

#[derive(Default)]
pub struct Query {
    pub filter: Filter,
    pub after: Option<Cursor>,
    pub limit: Option<usize>,
}

/// The exact copies included when the user requested deletion.
pub struct Deletion {
    events: Vec<i64>,
    undo: Option<DeletedCopy>,
}

impl Deletion {
    pub fn count(&self) -> usize {
        self.events.len()
    }

    pub fn can_undo(&self) -> bool {
        self.undo.is_some()
    }
}

struct Predicate {
    items: String,
    copies: String,
    args: Vec<Value>,
}

impl Predicate {
    fn latest_copy(&self) -> String {
        if self.copies.is_empty() {
            return "items.last_event".into();
        }
        format!(
            "(SELECT max(e.id) FROM events e WHERE e.item=items.id{})",
            self.copies
        )
    }

    fn scope(&self) -> String {
        if self.copies.is_empty() {
            return self.items.clone();
        }
        format!(
            "{} AND EXISTS (SELECT 1 FROM events e WHERE e.item=items.id{})",
            self.items, self.copies
        )
    }
}

impl Filter {
    // Content is shared, but the source, date and URL belong to a single copy.
    fn predicate(&self) -> Result<Predicate> {
        let mut sql = String::from(
            "(?1 IS NULL OR kind=?1) AND (NOT ?2 OR favorite) AND (?3 IS NULL OR items.id=?3)",
        );
        if self.pinned {
            sql.push_str(" AND pinned=1");
        }
        let mut args = vec![
            Value::from(self.kind.map(|k| k as i64)),
            self.favorites.into(),
            self.item.into(),
        ];
        let mut copies = String::new();
        if let Some(events) = &self.selected_events {
            args.push(serde_json::to_string(events)?.into());
            copies.push_str(" AND e.id IN (SELECT value FROM json_each(?4))");
        }
        if !self.keyword.is_empty() {
            // Whitespace is literal too. A whitespace-only filter must never clear everything.
            let mut keyword = self.keyword.to_lowercase();
            let arg = args.len() + 1;
            let (body, source) = if keyword.chars().nth(2).is_none() || keyword.contains('\0') {
                (
                    format!("instr(body,?{arg})>0"),
                    format!("instr(app,?{arg})>0 OR instr(url,?{arg})>0"),
                )
            } else {
                keyword = format!("\"{}\"", keyword.replace('"', "\"\""));
                (
                    format!("body MATCH ?{arg}"),
                    format!("search MATCH ('{{app url}} : ' || ?{arg})"),
                )
            };
            args.push(keyword.into());
            copies.push_str(&format!(
                " AND (items.id IN (SELECT item FROM search WHERE {body})
                    OR e.id IN (SELECT rowid FROM search WHERE {source})"
            ));
            if !self.matching_apps.is_empty() {
                args.push(serde_json::to_string(&self.matching_apps)?.into());
                copies.push_str(&format!(
                    " OR e.app IN (SELECT value FROM json_each(?{}))",
                    args.len()
                ));
            }
            copies.push(')');
        }
        if let Some(app) = &self.source {
            args.push(app.clone().into());
            copies.push_str(&format!(" AND e.app=?{}", args.len()));
        }
        if let Some(range) = &self.copied_ms {
            args.push(range.start.into());
            args.push(range.end.into());
            copies.push_str(&format!(
                " AND e.time_ms>=?{} AND e.time_ms<?{}",
                args.len() - 1,
                args.len()
            ));
        }
        Ok(Predicate {
            items: sql,
            copies,
            args,
        })
    }
}

impl History {
    pub fn copy_sources(&self) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut stmt = db.prepare_cached(
            "SELECT DISTINCT app FROM events WHERE app<>'' ORDER BY app COLLATE NOCASE",
        )?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Neighbors across the whole filtered history, independent of loaded pages.
    pub fn image_neighbors(
        &self,
        filter: &Filter,
        item: i64,
    ) -> Result<(Option<i64>, Option<i64>)> {
        let mut predicate = filter.predicate()?;
        let order = predicate.latest_copy();
        let sql = predicate.items;
        predicate.args.push(item.into());
        let query = format!(
            "WITH matching AS (
                 SELECT id, {order} AS latest FROM items WHERE kind=1 AND {sql}
             ), images AS (
                 SELECT id, lag(id) OVER newest AS newer, lead(id) OVER newest AS older
                 FROM matching WHERE latest IS NOT NULL WINDOW newest AS (ORDER BY latest DESC)
             ) SELECT newer,older FROM images WHERE id=?"
        );
        let db = self.db.lock();
        let mut stmt = db.prepare_cached(&query)?;
        let mut rows = stmt.query(params_from_iter(predicate.args))?;
        Ok(match rows.next()? {
            Some(row) => (row.get(0)?, row.get(1)?),
            None => (None, None),
        })
    }

    /// List only summaries. Load full text, paths and rich formats on demand.
    pub fn query(&self, query: &Query) -> Result<Vec<Item>> {
        let predicate = query.filter.predicate()?;
        let copy = predicate.latest_copy();
        let order = if predicate.copies.is_empty() {
            "items.last_event"
        } else {
            "e.id"
        };
        let Predicate {
            items, mut args, ..
        } = predicate;
        let mut seek = String::new();
        if let Some(cursor) = query.after {
            seek = format!(" AND (pinned,{order})<(?,?)");
            args.extend([Value::from(cursor.pinned), cursor.event.into()]);
        }
        args.push(i64::try_from(query.limit.unwrap_or(100))?.into());
        let db = self.db.lock();
        let mut stmt = db.prepare_cached(&format!(
            "SELECT items.id,kind,preview,created_ms,e.time_ms,e.app,e.url,favorite,pinned,e.id
             FROM items JOIN events e ON e.id={copy}
             WHERE {items}{seek} ORDER BY pinned DESC,{order} DESC LIMIT ?"
        ))?;
        let mut rows = stmt.query(params_from_iter(args))?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(Item {
                id: row.get(0)?,
                kind: kind(row.get(1)?)?,
                preview: row.get(2)?,
                created_ms: row.get(3)?,
                copied_ms: row.get(4)?,
                source: Source {
                    app: row.get(5)?,
                    url: row.get(6)?,
                },
                favorite: row.get(7)?,
                pinned: row.get(8)?,
                last_copy: row.get(9)?,
            });
        }
        Ok(items)
    }

    /// Newest first. Source and date narrow the timeline to matching copy events.
    pub fn timeline(
        &self,
        filter: &Filter,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<Moment>> {
        let mut predicate = filter.predicate()?;
        if filter.grouped {
            let latest = predicate.latest_copy();
            predicate.items.push_str(&format!(" AND e.id={latest}"));
        } else {
            predicate.items.push_str(&predicate.copies);
        }
        let Predicate {
            items: mut sql,
            mut args,
            ..
        } = predicate;
        if let Some(event) = before {
            sql.push_str(" AND e.id<?");
            args.push(event.into());
        }
        args.push(i64::try_from(limit)?.into());
        let db = self.db.lock();
        let mut stmt = db.prepare_cached(&format!(
            "SELECT e.id,e.item,e.time_ms,e.app,e.url,kind,preview,favorite,pinned,
                    e.formats IS NOT NULL, json_array_length(items.content)>1
             FROM events e JOIN items ON items.id=e.item
             WHERE {sql} ORDER BY e.id DESC LIMIT ?"
        ))?;
        let mut rows = stmt.query(params_from_iter(args))?;
        let mut moments = Vec::new();
        while let Some(row) = rows.next()? {
            moments.push(Moment {
                id: row.get(0)?,
                item: row.get(1)?,
                time_ms: row.get(2)?,
                source: Source {
                    app: row.get(3)?,
                    url: row.get(4)?,
                },
                kind: kind(row.get(5)?)?,
                preview: row.get(6)?,
                favorite: row.get(7)?,
                pinned: row.get(8)?,
                has_rich_text: row.get(9)?,
                multiple: row.get(10)?,
            });
        }
        Ok(moments)
    }

    pub fn count(&self, filter: &Filter) -> Result<usize> {
        let predicate = filter.predicate()?;
        let sql = predicate.scope();
        Ok(self.db.lock().query_row(
            &format!("SELECT count(*) FROM items WHERE {sql}"),
            params_from_iter(predicate.args),
            |row| row.get(0),
        )?)
    }

    pub fn set_favorite(&self, ids: &[i64], value: bool) -> Result<usize> {
        self.set_flag(ids, "favorite", value)
    }

    pub fn set_pinned(&self, ids: &[i64], value: bool) -> Result<usize> {
        self.set_flag(ids, "pinned", value)
    }

    fn set_flag(&self, ids: &[i64], flag: &str, value: bool) -> Result<usize> {
        Ok(self.db.lock().execute(
            &format!(
                "UPDATE items SET {flag}=?1
                WHERE {flag}<>?1 AND id IN (SELECT value FROM json_each(?2))"
            ),
            params![value, serde_json::to_string(ids)?],
        )?)
    }

    pub fn review_delete(&self, filter: &Filter) -> Result<Deletion> {
        let predicate = filter.predicate()?;
        let events = {
            let db = self.db.lock();
            let mut stmt = db.prepare_cached(&format!(
                "SELECT e.id FROM events e JOIN items ON items.id=e.item WHERE {}{}",
                predicate.items, predicate.copies
            ))?;
            stmt.query_map(params_from_iter(predicate.args), |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut undo = None;
        if let &[event] = events.as_slice() {
            let (item, time, favorite, pinned) = self.db.lock().query_row(
                "SELECT item,time_ms,favorite,pinned FROM events JOIN items ON items.id=item WHERE events.id=?",
                [event],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            if let Ok(Some(record)) = self.replay(item, event, true) {
                undo = Some(DeletedCopy {
                    item,
                    event,
                    time,
                    favorite,
                    pinned,
                    record,
                });
            }
        }
        Ok(Deletion { events, undo })
    }

    pub fn delete_reviewed(&self, deletion: Deletion) -> Result<Option<DeletedCopy>> {
        let mut db = self.db.lock();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TEMP TABLE removing(id INTEGER PRIMARY KEY, item INTEGER)")?;
        let count = tx.execute(
            "INSERT INTO removing SELECT id,item FROM events WHERE id IN (SELECT value FROM json_each(?))",
            [serde_json::to_string(&deletion.events)?],
        )?;
        // Only one copy indexes the shared text. Start with the selected rowids
        // to avoid scanning the entire FTS table for a one-row delete.
        tx.execute_batch(
            "WITH owners AS MATERIALIZED (
                 SELECT r.id,r.item FROM removing r CROSS JOIN search s ON s.rowid=r.id
                 WHERE s.body IS NOT NULL
             )
             UPDATE search SET body=(SELECT body FROM search WHERE rowid=r.id)
             FROM owners r WHERE search.rowid=(
                 SELECT min(id) FROM events WHERE item=r.item AND id NOT IN (SELECT id FROM removing)
             );
             DELETE FROM events WHERE id IN (SELECT id FROM removing);
             DELETE FROM items WHERE id IN (SELECT item FROM removing)
               AND NOT EXISTS (SELECT 1 FROM events WHERE item=items.id);
             UPDATE items SET
                 created_ms=(SELECT time_ms FROM events WHERE item=items.id ORDER BY id LIMIT 1),
                 last_event=(SELECT max(id) FROM events WHERE item=items.id)
             WHERE id IN (SELECT item FROM removing);
             DROP TABLE removing;"
        )?;
        tx.commit()?;
        Ok(if count == 0 { None } else { deletion.undo })
    }

    pub fn undo_delete(&self, deleted: DeletedCopy) -> Result<()> {
        self.insert(&deleted.record, deleted.time, Some(&deleted), || true)?;
        Ok(())
    }
}
