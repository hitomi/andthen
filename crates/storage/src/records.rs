//! Query shapes and lifecycle of catalog rows. Opaque record bodies, pending
//! property lists, and rich formats stay byte-compatible with earlier builds.
mod timeline;

use crate::{
    Request, catalog,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use std::collections::HashSet;

const SUMMARY: &std::ffi::CStr = c"WITH targets(id) AS (SELECT value FROM json_each(?)),
            selected(owner) AS (SELECT id FROM targets UNION SELECT owner FROM revisions WHERE item IN targets
              UNION SELECT o.item FROM events e JOIN occurrences o ON o.id=e.id WHERE e.item IN targets),
            affected(digest) AS (SELECT DISTINCT digest FROM image_refs WHERE owner IN selected)
            SELECT a.digest,l.volume,EXISTS(
                SELECT 1 FROM image_refs r WHERE r.digest=a.digest AND r.owner NOT IN selected)
            FROM affected a JOIN locations l ON l.digest=a.digest";

// Updating a single field must not hydrate or replay usage events, rebind
// attachments, rewrite image references, or resurrect a deleted record.
// Compare the original byte envelope inside BEGIN IMMEDIATE. The search
// adapter runs before COMMIT, including when it is supplied by a test host.
#[cfg(test)]
pub(super) fn change(db: &Database, args: &[Value], request: &Request) -> Result<()> {
    let [Text(action), params @ ..] = args else {
        return Err(INVALID_ARGUMENT);
    };
    if *action == "usage" {
        let [Text(_), key @ Text(_), ..] = params else {
            return Err(INVALID_ARGUMENT);
        };
        let mut exists = false;
        db.query(c"SELECT 1 FROM records WHERE id=?", &[*key], |row| {
            exists = true;
            request.read(row)
        })?;
        return if exists {
            catalog::event(db, params, request)
        } else {
            Ok(())
        };
    }
    let [
        key @ Text(_),
        original @ Blob(old),
        updated @ Blob(new),
        index @ (Null | Text("body")),
        guard @ ..,
    ] = params
    else {
        return Err(INVALID_ARGUMENT);
    };
    let mut found = None;
    // The SQL version check is repeated here so callers cannot bypass the
    // guard by reading the body through a different catalog entry point.
    match (*action, guard) {
        ("ocr", [version @ Integer(_)]) => {
            db.query(
                c"SELECT rowid FROM records WHERE id=? AND body=? AND
                json_extract(CAST(body AS TEXT),'$.version')=?",
                &[*key, *original, *version],
                |row| {
                    found = Some(row.integer(0));
                    Ok(())
                },
            )?;
        }
        ("note", [Blob(current), Blob(expected)]) => {
            // Avoid json_extract for text. Embedded NUL, composed and
            // decomposed strings must compare byte-for-byte.
            if current != expected {
                return Ok(());
            }
            db.query(
                c"SELECT rowid FROM records WHERE id=? AND body=? AND kind='note'",
                &[*key, *original],
                |row| {
                    found = Some(row.integer(0));
                    Ok(())
                },
            )?;
        }
        _ => return Err(INVALID_ARGUMENT),
    }
    let Some(rowid) = found else { return Ok(()) };
    if old != new {
        db.run(
            c"UPDATE records SET body=? WHERE rowid=?",
            &[*updated, Integer(rowid)],
        )?;
    }
    if let Text("body") = index {
        catalog::index_body(db, rowid, new)?;
    }
    if *action == "note" {
        db.run(c"DELETE FROM pending_writes WHERE id=?", &[*key])?;
    }
    db.query(c"SELECT ?", &[Integer(rowid)], |row| request.read(row))
}

pub(super) fn delete_with(
    db: &Database,
    ids: &[Value],
    request: &Request,
    mut clear: impl FnMut(&crate::sqlite::Row) -> Result<()>,
) -> Result<()> {
    // Answers live and die with their conversation. Delete the parent
    // first to release its ownership constraint, then unindex its answers
    // through exactly the same path. Independent descendants keep their rows.
    let mut answers = Vec::new();
    for id in ids {
        db.query(
            c"SELECT answer FROM chat_turns WHERE conversation=?1 AND answer IS NOT NULL
                UNION SELECT o.item FROM events e JOIN occurrences o ON o.id=e.id JOIN records m ON m.id=o.item
                 WHERE e.item=?1 AND m.kind='member'",
            &[*id],
            |row| {
                answers
                    .push(String::from_utf8(row.bytes(0)?.to_vec()).map_err(|_| INVALID_ARGUMENT)?);
                Ok(())
            },
        )?;
    }
    let owned: HashSet<_> = answers.iter().map(String::as_str).collect();
    let mut targets = ids
        .iter()
        .copied()
        .filter(|v| !matches!(v,Text(id) if owned.contains(id)))
        .collect::<Vec<_>>();
    targets.extend(answers.iter().map(|s| Text(s)));
    let mut formats = HashSet::new();
    for key in &targets {
        let row = std::slice::from_ref(key);
        db.run(c"DELETE FROM pending_writes WHERE id=?", row)?;
        let mut found = false;
        db.query(c"SELECT rowid FROM records WHERE id=?", row, |record| {
            if record.integer(0) != 0 {
                found = true;
                clear(record)?;
            }
            Ok(())
        })?;
        if !found {
            continue;
        }
        db.query(
            c"SELECT DISTINCT format_hash FROM events WHERE item=? AND format_hash IS NOT NULL",
            row,
            |record| {
                let id = std::str::from_utf8(record.bytes(0)?).map_err(|_| INVALID_ARGUMENT)?;
                formats.insert(id.to_string());
                Ok(())
            },
        )?;
        let Text(id) = key else {
            return Err(INVALID_ARGUMENT);
        };
        crate::content::release(db, id, None)?;
        catalog::references(db, row, request)?;
        db.run(c"DELETE FROM records WHERE id=?", row)?;
    }
    for format in formats {
        db.run(c"DELETE FROM formats WHERE hash=?1 AND NOT EXISTS(SELECT 1 FROM events WHERE format_hash=?1)",
            &[Text(&format)])?;
    }
    Ok(())
}

impl crate::documents::Catalog<'_> {
    /// A compact proof for the ordered review. Missing rows must invalidate
    /// the whole set, not silently shorten a destructive command.
    pub fn removal_stamps(&self, ids: &[[u8; 16]]) -> Result<Vec<(i64, i64)>> {
        let ids: Vec<_> = ids
            .iter()
            .map(|id| uuid::Uuid::from_bytes(*id).to_string().to_ascii_uppercase())
            .collect();
        let mut stamps = Vec::with_capacity(ids.len());
        let encoded = serde_json::to_string(&ids).map_err(|_| INVALID_ARGUMENT)?;
        self.0.query(
            c"SELECT r.rowid,k.change FROM json_each(?) list
                CROSS JOIN records r ON r.id=list.value
                CROSS JOIN ranking k ON k.item=r.id ORDER BY list.key",
            &[Text(&encoded)],
            |row| {
                stamps.push((row.integer(0), row.integer(1)));
                Ok(())
            },
        )?;
        Ok(stamps)
    }

    pub fn removal_counts(
        &self,
        ids: &[String],
    ) -> Result<(usize, std::collections::BTreeMap<String, usize>)> {
        let ids = serde_json::to_string(ids).map_err(|_| INVALID_ARGUMENT)?;
        let mut shared = HashSet::new();
        let mut counts = std::collections::BTreeMap::new();
        self.0.query(SUMMARY, &[Text(&ids)], |row| {
            if row.integer(2) != 0 {
                shared.insert(row.bytes(0)?.to_vec());
            } else {
                let key = std::str::from_utf8(row.bytes(1)?).map_err(|_| INVALID_ARGUMENT)?;
                *counts.entry(key.to_owned()).or_insert(0) += 1;
            }
            Ok(())
        })?;
        Ok((shared.len(), counts))
    }
    pub fn removal_labels(&self, ids: &[String], english: bool) -> Result<Vec<(String, String)>> {
        let page = serde_json::to_string(ids).map_err(|_| INVALID_ARGUMENT)?;
        let mut result = Vec::with_capacity(ids.len());
        self.0.query(c"SELECT p.value, r.id IS NULL, substr(coalesce(nullif(json_extract(cast(r.body as text),'$.title'),''),
            nullif(json_extract(cast(r.body as text),'$.text'),''),''),1,110),
            coalesce(strftime('%Y-%m-%d %H:%M',r.created,'unixepoch','localtime'),'')
            FROM json_each(?) p LEFT JOIN records r ON p.value=r.id ORDER BY p.key",
            &[Text(&page)],|row|{
                let id=String::from_utf8_lossy(row.bytes(0)?).into_owned();
                let title=if row.integer(1)!=0{
                    if english {"Record removed"}else{"记录已移除"}.to_owned()
                }else{
                    let raw=String::from_utf8_lossy(row.bytes(2)?).into_owned();
                    let label=if !raw.is_empty(){raw.as_str()}else if english{"Untitled"}else{"无标题"};
                    format!("{label} · {}",String::from_utf8_lossy(row.bytes(3)?))
                };
                result.push((id,title));
                Ok(())
            })?;
        Ok(result)
    }
}
