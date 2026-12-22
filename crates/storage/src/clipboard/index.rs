//! One query plan for paging and destructive snapshots. A menu opens a
//! read-only snapshot for the fast first page and releases it after indexing.
use super::*;
use crate::{
    catalog,
    connection::{Connection, File, Mode},
    documents::Catalog,
    media::hex,
};
use sha2::{Digest, Sha256};
use std::ffi::CStr;

pub(super) const RECENT: &CStr =
    c"SELECT r.id,k.used,r.rowid FROM ranking k CROSS JOIN records r ON r.id=k.item
             WHERE k.pinned IS NULL AND r.kind='clipboard'
             UNION ALL
             SELECT r.id,k.used,r.rowid FROM ranking k CROSS JOIN records r ON r.id=k.item
             WHERE k.pinned IS NOT NULL AND r.kind='clipboard'
             ORDER BY 2 DESC,3 DESC LIMIT ?";
pub(super) const ORDER:&CStr=c"SELECT r.id FROM records r JOIN ranking k ON k.item=r.id WHERE r.kind='clipboard' ORDER BY k.used DESC,r.rowid DESC";

#[derive(PartialEq, Debug)]
pub struct Entry {
    pub id: [u8; 16],
    pub favorite: bool,
    pub pinned: bool,
    pub version: i64,
    pub used: f64,
    pub events: i64,
    pub observations: Vec<HistoryEvent>,
    incarnation: i64,
    change: i64,
}
impl Entry {
    fn read(row: &mut crate::sqlite::Row) -> Result<Self> {
        Ok(Entry {
            id: id(row)?,
            version: row.integer(1),
            used: row.real(2),
            favorite: row.integer(3) != 0,
            pinned: row.integer(6) != 0,
            events: row.integer(5),
            observations: vec![],
            incarnation: row.integer(7),
            change: row.integer(8),
        })
    }
}
fn id(row: &mut crate::sqlite::Row) -> Result<[u8; 16]> {
    let bytes = row.bytes(0)?;
    let id = uuid::Uuid::try_parse_ascii(bytes).map_err(|_| INVALID_ARGUMENT)?;
    if !andthen_core::storage::valid_uuid(bytes) {
        return Err(INVALID_ARGUMENT);
    }
    Ok(*id.as_bytes())
}
pub struct Order(Connection);
// SAFETY: order owns a dedicated read-only connection. The single owner
// moves it from the first-page thread to the worker, never shared access.
unsafe impl Send for Order {}
impl Order {
    pub fn open(root: &std::path::Path, limit: i64) -> Result<(Self, Vec<[u8; 16]>)> {
        let conn = Connection::open(&root.join("AndThen.sqlite"), File::Catalog, Mode::Read)
            .map_err(|e| e.code)?;
        conn.0.run(c"BEGIN", &[])?;
        let mut rows = vec![];
        conn.0.query(RECENT, &[Value::Integer(limit)], |row| {
            rows.push(id(row)?);
            Ok(())
        })?;
        Ok((Order(conn), rows))
    }
    pub fn all(self) -> Result<Vec<[u8; 16]>> {
        let mut rows = vec![];
        self.0.0.query(ORDER, &[], |row| {
            rows.push(id(row)?);
            Ok(())
        })?;
        Ok(rows)
    }
}

fn selection<'a>(
    needle: &'a str,
    category: &'a str,
    mode: &'a str,
    history: bool,
    limit: i64,
) -> [Value<'a>; 5] {
    [
        Value::Text(needle),
        Value::Text(mode),
        Value::Text(category),
        Value::Integer(history.into()),
        Value::Integer(limit),
    ]
}
type ClipboardMatch = ([u8; 16], Option<Vec<u8>>);
impl Catalog<'_> {
    /// Freeze the matching observation alongside the entry. The caller
    /// must not fetch the latest event a second time when it hydrates a page.
    pub fn clipboard_hits(
        &self,
        needle: &str,
        category: &str,
        history: bool,
    ) -> Result<Vec<([u8; 16], [u8; 16])>> {
        let mut rows = vec![];
        catalog::search_with(
            self.0,
            &selection(needle, category, "hits", history, -1),
            |row| {
                let event =
                    uuid::Uuid::try_parse_ascii(row.bytes(1)?).map_err(|_| INVALID_ARGUMENT)?;
                rows.push((id(row)?, event.into_bytes()));
                Ok(())
            },
        )?;
        Ok(rows)
    }
    pub fn clipboard_order(
        &self,
        needle: &str,
        category: &str,
        history: bool,
        limit: i64,
    ) -> Result<Vec<[u8; 16]>> {
        let mut rows = vec![];
        let mut append = |row: &mut crate::sqlite::Row| {
            rows.push(id(row)?);
            Ok(())
        };
        if !history && limit >= 0 && needle.is_empty() && category == "all" {
            self.0.query(RECENT, &[Integer(limit)], &mut append)?;
        } else {
            catalog::search_with(
                self.0,
                &selection(needle, category, "clipboard", history, limit),
                append,
            )?;
        }
        Ok(rows)
    }
    /// Preserve queue order. A missing or reclassified row leaves a gap
    /// that the command must reject, never a smaller implicit selection.
    pub fn clipboard_selection(&self, ids: &[[u8; 16]]) -> Result<Vec<Entry>> {
        let ids: Vec<_> = ids
            .iter()
            .map(|id| uuid::Uuid::from_bytes(*id).to_string().to_ascii_uppercase())
            .collect();
        let encoded = serde_json::to_string(&ids).map_err(|_| INVALID_ARGUMENT)?;
        let mut rows = Vec::with_capacity(ids.len());
        self.0.query(c"SELECT r.id,json_extract(CAST(r.body AS TEXT),'$.version'),k.used,
                     json_extract(CAST(r.body AS TEXT),'$.favorite'),k.pinned,
                     (SELECT count(*) FROM events WHERE item=r.id),k.pinned IS NOT NULL,r.rowid,k.change
                     FROM json_each(?) list CROSS JOIN records r ON r.id=list.value
                     CROSS JOIN ranking k ON k.item=r.id WHERE r.kind='clipboard' ORDER BY list.key",
                     &[Text(&encoded)], |row| { rows.push(Entry::read(row)?); Ok(()) })?;
        Ok(rows)
    }
    pub fn clipboard_snapshot(
        &self,
        needle: &str,
        category: &str,
        all: bool,
    ) -> Result<(Vec<Entry>, usize)> {
        let scope = if all { ("", "all") } else { (needle, category) };
        let mut rows = vec![];
        catalog::search_with(
            self.0,
            &selection(scope.0, scope.1, "snapshot", false, -1),
            |row| {
                rows.push(Entry::read(row)?);
                Ok(())
            },
        )?;
        for entry in &mut rows {
            entry.observations =
                self.history_matches(uuid::Uuid::from_bytes(entry.id), scope.0, scope.1)?;
        }
        let mut outside = 0;
        if all && (!needle.is_empty() || category != "all") {
            catalog::search_with(
                self.0,
                &selection(needle, category, "count", false, -1),
                |row| {
                    outside = rows
                        .len()
                        .checked_sub(row.integer(0) as usize)
                        .ok_or(INVALID_ARGUMENT)?;
                    Ok(())
                },
            )?;
        }
        Ok((rows, outside))
    }
    pub fn clipboard_owner(&self, event: &str) -> Result<Option<[u8; 16]>> {
        let mut owner = None;
        self.0.query(c"SELECT e.item FROM events e JOIN records r ON r.id=e.item
            WHERE e.id=? AND r.kind='clipboard' AND json_extract(CAST(e.body AS TEXT),'$.action')='copy'",
            &[Text(event)],|row|{owner=Some(id(row)?);Ok(())})?;
        Ok(owner)
    }
    pub fn is_current_delivery(&self, id: &str, version: i64, kind: &str) -> Result<bool> {
        Ok(self.0.scalar(
            c"SELECT EXISTS(SELECT 1 FROM records WHERE id=? AND kind=?
                AND json_extract(CAST(body AS TEXT),'$.version')=?)",
            &[Text(id), Text(kind), Integer(version)],
        )? != 0)
    }
    pub fn clipboard_match(&self, key: &str) -> Result<Option<ClipboardMatch>> {
        let mut value = None;
        self.0.query(
            c"SELECT r.id,a.bytes,a.item IS NOT NULL FROM records r
          LEFT JOIN attachments a ON a.item=r.id AND a.slot=1
          WHERE r.fingerprint=? AND r.kind='clipboard'",
            &[Text(key)],
            |row| {
                value = Some((
                    id(row)?,
                    if row.integer(2) != 0 {
                        Some(row.bytes(1)?.to_vec())
                    } else {
                        None
                    },
                ));
                Ok(())
            },
        )?;
        Ok(value)
    }
}
pub fn match_key(text: &str, image: Option<&[u8]>, paths: Option<&[u8]>) -> Result<String> {
    match (image, paths) {
        (Some(image), None) => fingerprint(Text(&hex(&Sha256::digest(image))), Null),
        (None, Some(paths)) => fingerprint(Null, Blob(paths)),
        (None, None) => fingerprint(Null, Text(text)),
        _ => Err(INVALID_ARGUMENT),
    }
}
