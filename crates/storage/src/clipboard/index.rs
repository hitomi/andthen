//! One query plan for paging and destructive snapshots. A menu opens a
//! read-only snapshot for the fast first page and releases it on close.
use super::*;
use crate::{
    catalog,
    connection::{Connection, File, Mode},
    documents::Catalog,
    media::hex,
};
use sha2::{Digest, Sha256};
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
#[derive(Clone, Copy, Default)]
pub enum Position {
    #[default]
    Start,
    At([u8; 16]),
    After([u8; 16]),
    Before([u8; 16]),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Observation {
    pub entry: [u8; 16],
    pub event: [u8; 16],
}

impl Order {
    pub fn open(root: &std::path::Path) -> Result<Self> {
        let conn = Connection::open(&root.join("AndThen.sqlite"), File::Catalog, Mode::Read)
            .map_err(|e| e.code)?;
        conn.0.run(c"BEGIN", &[])?;
        // BEGIN is deferred. Acquire the WAL read mark before handing this
        // order to the UI, even for an empty or a single-page menu.
        conn.0
            .scalar(c"SELECT EXISTS(SELECT 1 FROM ranking)", &[])?;
        Ok(Self(conn))
    }
    pub fn page(&self, needle: &str, position: Position, limit: usize) -> Result<Vec<Observation>> {
        Catalog(&self.0.0).clipboard_page(needle, "all", false, position, limit)
    }
    pub fn count(&self, excluded: [u8; 16]) -> Result<usize> {
        let id = crate::content::key(uuid::Uuid::from_bytes(excluded));
        Ok(self.0.0.scalar(
            c"SELECT count(*) FROM records r WHERE r.kind='clipboard' AND r.id<>?
              AND EXISTS(SELECT 1 FROM history_fields h WHERE h.entry=r.id)",
            &[Text(&id)],
        )? as usize)
    }
    pub fn at(&self, excluded: [u8; 16], offset: usize) -> Result<Observation> {
        Catalog(&self.0.0)
            .observations(
                "",
                "all",
                false,
                Position::Start,
                1,
                Some((excluded, offset)),
            )?
            .pop()
            .ok_or(crate::VOLUME_STALE)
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
fn valid_category(category: &str) -> bool {
    matches!(category, "all" | "favorites" | "text" | "image" | "files")
}
impl Catalog<'_> {
    /// Freeze the matching observation alongside the entry. The caller
    /// must not fetch the latest event a second time when it hydrates a page.
    pub fn clipboard_page(
        &self,
        needle: &str,
        category: &str,
        history: bool,
        position: Position,
        limit: usize,
    ) -> Result<Vec<Observation>> {
        self.observations(needle, category, history, position, limit, None)
    }
    fn observations(
        &self,
        needle: &str,
        category: &str,
        history: bool,
        position: Position,
        limit: usize,
        peek: Option<([u8; 16], usize)>,
    ) -> Result<Vec<Observation>> {
        if !valid_category(category) || limit == 0 {
            return Err(INVALID_ARGUMENT);
        }
        let mut params = vec![Text(category), Blob(needle.as_bytes())];
        let mut sql = String::from(
            "SELECT r.id,
            (SELECT h.event FROM history_fields h WHERE h.entry=r.id
              AND (?1 IN ('all','favorites') OR h.kind=?1)
              AND (length(?2)=0 OR instr(h.fields,?2)>0 OR instr(h.provenance,?2)>0)
              ORDER BY h.stamp DESC,h.serial DESC LIMIT 1) AS matched
            FROM ranking k CROSS JOIN records r ON r.id=k.item
            WHERE r.kind='clipboard' AND matched IS NOT NULL",
        );
        if category == "favorites" {
            sql.push_str(" AND json_extract(CAST(r.body AS TEXT),'$.favorite')=1");
        }
        let columns = if history {
            "ifnull(k.pinned,-1e300),k.used,r.rowid"
        } else {
            "k.used,r.rowid"
        };
        let backwards = matches!(position, Position::Before(_));
        let key;
        if let Position::At(id) | Position::After(id) | Position::Before(id) = position {
            let op = match position {
                Position::At(_) => "<=",
                Position::Before(_) => ">",
                _ => "<",
            };
            key = crate::content::key(uuid::Uuid::from_bytes(id));
            sql.push_str(&format!(" AND ({columns}) {op} (SELECT {columns} FROM records r JOIN ranking k ON k.item=r.id WHERE r.id=?)"));
            params.push(Text(&key));
        }
        let excluded;
        let mut offset = 0;
        if let Some((id, n)) = peek {
            excluded = crate::content::key(uuid::Uuid::from_bytes(id));
            sql.push_str(" AND r.id<>?");
            params.push(Text(&excluded));
            offset = n;
        }
        let dir = if backwards { " ASC" } else { " DESC" };
        sql.push_str(" ORDER BY ");
        if history {
            sql.push_str(&format!("ifnull(k.pinned,-1e300){dir},"));
        }
        sql.push_str(&format!("k.used{dir},r.rowid{dir} LIMIT ? OFFSET ?"));
        params.push(Integer(limit.try_into().map_err(|_| INVALID_ARGUMENT)?));
        params.push(Integer(offset.try_into().map_err(|_| INVALID_ARGUMENT)?));
        let sql = std::ffi::CString::new(sql).map_err(|_| INVALID_ARGUMENT)?;
        let mut rows = vec![];
        self.0.query(&sql, &params, |row| {
            let event = uuid::Uuid::try_parse_ascii(row.bytes(1)?).map_err(|_| INVALID_ARGUMENT)?;
            rows.push(Observation {
                entry: id(row)?,
                event: event.into_bytes(),
            });
            Ok(())
        })?;
        Ok(rows)
    }
    pub fn clipboard_count(&self, needle: &str, category: &str) -> Result<usize> {
        let mut count = 0;
        catalog::search_with(
            self.0,
            &selection(needle, category, "count", false, -1),
            |row| {
                count = row.integer(0) as usize;
                Ok(())
            },
        )?;
        Ok(count)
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
    /// The second result counts copy events outside the filter included by
    /// a clear-all request, including those in otherwise matching entries.
    pub fn clipboard_snapshot(
        &self,
        needle: &str,
        category: &str,
        all: bool,
    ) -> Result<(Vec<Entry>, usize)> {
        if !valid_category(category) {
            return Err(INVALID_ARGUMENT);
        }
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
        let mut outside = 0;
        for entry in &mut rows {
            outside += self.history_matches(entry, needle, category, all)?;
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
