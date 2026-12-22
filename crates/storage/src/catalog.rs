use crate::{
    EVENT_CONFLICT, Request, UNKNOWN_IMAGE,
    sqlite::{
        Database, INVALID_ARGUMENT, Result,
        Value::{self, *},
    },
};
use andthen_core::{
    search::document,
    storage::{INDEXED_BYTES, SearchPlan, suffix_probe},
};
use std::{collections::HashSet, ffi::CString};

// The calling transaction owns the existing JSON codec. Check against the
// actual row, never just the earlier in-memory edit snapshot.
pub(super) fn record(
    db: &Database,
    args: &[Value],
    snapshot: Option<crate::content::Snapshot<'_>>,
    request: &Request,
) -> Result<()> {
    let [
        key @ Text(_),
        Text(kind),
        created @ Real(_),
        image,
        content,
        body @ Blob(encoded),
        used @ Real(_),
        pinned @ (Null | Real(_)),
        version @ Integer(_),
        fields @ (Null | Blob(_) | Text("body")),
        Integer(image_count),
        Integer(attachment_count @ 0..=3),
        tail @ ..,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    let fingerprint = match (*kind, image, content) {
        ("clipboard", _, _) => Some(crate::clipboard::fingerprint(*image, *content)?),
        (_, Null, Null) => None,
        _ => return Err(INVALID_ARGUMENT),
    };
    // A publication owns every derived write in the outer transaction.
    // A custom adapter owns only the index. All built-in writers either pass
    // projected fields or request projection from the exact persisted JSON.
    let count = usize::try_from(*image_count).map_err(|_| INVALID_ARGUMENT)?;
    let (images, tail) = tail.split_at_checked(count).ok_or(INVALID_ARGUMENT)?;
    let (attachments, events) = tail
        .split_at_checked(*attachment_count as usize * 2)
        .ok_or(INVALID_ARGUMENT)?;
    let (events, extra) = events.as_chunks::<6>();
    let attachments = attachments.as_chunks::<2>().0;
    if !extra.is_empty()
        || !events
            .iter()
            .all(|e| matches!((key,e[1]), (Text(a),Text(b)) if *a == b))
        || !images.iter().all(|image| matches!(image, Text(_)))
        || !attachments
            .iter()
            .all(|v| matches!(v, [Integer(0..=2), Null | Blob(_)]))
    {
        return Err(INVALID_ARGUMENT);
    }
    let mut conflict = false;
    db.query(
        c"SELECT NULL, CASE WHEN kind<>?2 THEN 1 ELSE 2 END
        FROM records WHERE id=?1 AND
        (kind<>?2 OR json_extract(CAST(body AS TEXT),'$.version')>?3)",
        &[*key, Text(kind), *version],
        |row| {
            conflict = true;
            request.read(row)
        },
    )?;
    if conflict {
        return Ok(());
    }
    db.run(
        c"INSERT INTO records(id,kind,created,fingerprint,body) VALUES(?,?,?,?,?)
        ON CONFLICT(id) DO UPDATE SET body=excluded.body, fingerprint=excluded.fingerprint
        WHERE body<>excluded.body OR fingerprint IS NOT excluded.fingerprint",
        &[
            *key,
            Text(kind),
            *created,
            fingerprint.as_deref().map_or(Null, Text),
            *body,
        ],
    )?;
    db.run(
        c"INSERT INTO ranking(item,used,pinned) VALUES(?,?,?)
        ON CONFLICT(item) DO UPDATE SET pinned=excluded.pinned WHERE pinned IS NOT excluded.pinned",
        &[*key, *used, *pinned],
    )?;
    if *kind == "conversation" {
        db.run(
            c"UPDATE ranking SET used=? WHERE item=? AND used<>?",
            &[*used, *key, *used],
        )?;
    }
    for &[slot, value] in attachments {
        match value {
            Null => db.run(
                c"DELETE FROM attachments WHERE item=? AND slot=?",
                &[*key, slot],
            )?,
            value => db.run(
                c"INSERT OR REPLACE INTO attachments VALUES(?,?,?)",
                &[*key, slot, value],
            )?,
        }
    }
    let Text(id) = *key else {
        return Err(INVALID_ARGUMENT);
    };
    if let Some(snapshot) = snapshot {
        let data = serde_json::from_slice(encoded).map_err(|_| INVALID_ARGUMENT)?;
        crate::content::record(db, id, snapshot, &data, false)?;
    }
    let mut refs = Vec::with_capacity(images.len() + 1);
    refs.push(*key);
    refs.extend_from_slice(images);
    references(db, &refs, request)?;
    let rowid = db.scalar(c"SELECT rowid FROM records WHERE id=?", &[*key])?;
    match fields {
        Text("body") => index_body(db, rowid, encoded)?,
        Blob(bytes) => set_fields(db, rowid, Some(bytes))?,
        _ => (),
    }
    // V1 input is newest first. Serial order breaks ties in the timeline.
    for values in events.iter().rev() {
        event(db, values, request)?;
    }
    if let Some(reply) = request.row {
        db.query(c"SELECT ?,0", &[Integer(rowid)], |row| reply(row))?;
    }
    Ok(())
}

pub(super) fn event(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [
        id @ Text(_),
        Text(owner),
        stamp @ Real(_),
        Blob(body),
        hash,
        payload,
    ] = args
    else {
        return Err(INVALID_ARGUMENT);
    };
    let mut found = false;
    db.query(
        c"SELECT item,stamp IS ?2 AND body IS ?3 AND format_hash IS ?4
          AND (SELECT bytes FROM formats WHERE hash=format_hash) IS ?5
          FROM events WHERE id=?1",
        &[*id, *stamp, Blob(body), *hash, *payload],
        |row| {
            if row.bytes(0)? != owner.as_bytes() || row.integer(1) == 0 {
                return Err(EVENT_CONFLICT);
            }
            found = true;
            Ok(())
        },
    )?;
    if found {
        return Ok(());
    }
    match (hash, payload) {
        (Text(_), Blob(_)) => {
            db.run(
                c"INSERT OR IGNORE INTO formats VALUES(?,?)",
                &[*hash, *payload],
            )?;
            if db.changes() == 0
                && db.scalar(
                    c"SELECT EXISTS(SELECT 1 FROM formats WHERE hash=? AND bytes=?)",
                    &[*hash, *payload],
                )? == 0
            {
                return Err(EVENT_CONFLICT);
            }
        }
        (Null, Null) => (),
        _ => return Err(INVALID_ARGUMENT),
    }
    db.run(
        c"INSERT INTO events(id,item,stamp,body,format_hash) VALUES(?,?,?,?,?)",
        &args[..5],
    )?;
    db.run(
        c"UPDATE ranking SET used=? WHERE item=? AND used<? AND (
             NOT EXISTS(SELECT 1 FROM records WHERE id=? AND kind='clipboard') OR
             json_extract(CAST(? AS TEXT),'$.action')='copy')",
        &[*stamp, Text(owner), *stamp, Text(owner), Blob(body)],
    )
}

pub(super) fn references(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    let [owner @ Text(_), images @ ..] = args else {
        return Err(INVALID_ARGUMENT);
    };
    let mut wanted = HashSet::new();
    for &value in images {
        let Text(digest) = value else {
            return Err(INVALID_ARGUMENT);
        };
        wanted.insert(digest);
    }
    let mut removed = Vec::new();
    db.query(
        c"SELECT digest FROM image_refs WHERE owner=?",
        &[*owner],
        |row| {
            let digest = std::str::from_utf8(row.bytes(0)?).map_err(|_| INVALID_ARGUMENT)?;
            if !wanted.remove(digest) {
                removed.push(digest.to_owned());
            }
            Ok(())
        },
    )?;
    for digest in wanted {
        let id = Text(digest);
        let mut located = false;
        db.query(
            c"SELECT 1 FROM locations WHERE digest=? LIMIT 1",
            &[id],
            |_| {
                located = true;
                Ok(())
            },
        )?;
        if !located {
            return Err(UNKNOWN_IMAGE);
        }
        db.run(c"INSERT INTO image_refs VALUES(?,?)", &[*owner, id])?;
        db.run(c"DELETE FROM pending_deletion WHERE digest=?", &[id])?;
    }
    for digest in removed {
        let id = Text(&digest);
        db.run(
            c"DELETE FROM image_refs WHERE owner=? AND digest=?",
            &[*owner, id],
        )?;
        db.run(
            c"INSERT OR IGNORE INTO pending_deletion SELECT digest,volume FROM locations
            WHERE digest=? AND NOT EXISTS(SELECT 1 FROM image_refs WHERE digest=?)",
            &[id, id],
        )?;
    }
    Ok(())
}

pub(super) fn index_body(db: &Database, rowid: i64, bytes: &[u8]) -> Result<()> {
    let data = andthen_core::search::fields(bytes)?;
    set_fields(db, rowid, Some(&data))
}

#[cfg(test)]
pub(super) fn fields(db: &Database, args: &[Value], _: &Request) -> Result<()> {
    if let [Text("reindex")] = args {
        return crate::documents::Catalog(db)
            .rebuild_search_in_transaction(andthen_core::search::fields);
    }
    let [Integer(id), value] = args else {
        return Err(INVALID_ARGUMENT);
    };
    let new = match value {
        Blob(b) => Some(*b),
        Null => None,
        _ => return Err(INVALID_ARGUMENT),
    };
    set_fields(db, *id, new)
}

fn has_fts(db: &Database) -> Result<bool> {
    Ok(db.scalar(
        c"SELECT EXISTS(SELECT 1 FROM properties WHERE name='search' AND value='adjacent-1')",
        &[],
    )? != 0)
}

pub(super) fn set_fields(db: &Database, rowid: i64, new: Option<&[u8]>) -> Result<()> {
    let id = Integer(rowid);
    let mut changed = new.is_some();
    let mut stale = None;
    db.query(c"SELECT fields FROM searchable WHERE id=?", &[id], |row| {
        let old = row.bytes(0)?;
        changed = Some(old) != new;
        if changed && old.len() <= INDEXED_BYTES {
            stale = Some(document(old))
        }
        Ok(())
    })?;
    if !changed {
        return Ok(());
    }
    let indexed = has_fts(db)?;
    if indexed && let Some(old) = stale {
        db.run(
            c"INSERT INTO search_fts(search_fts,rowid,terms) VALUES('delete',?,?)",
            &[id, Text(&old)],
        )?;
    }
    if let Some(new) = new {
        let long = new.len() > INDEXED_BYTES;
        db.run(
            c"INSERT OR REPLACE INTO searchable VALUES(?,?,?)",
            &[id, Blob(new), Integer(long.into())],
        )?;
        if indexed && !long {
            db.run(
                c"INSERT INTO search_fts(rowid,terms) VALUES(?,?)",
                &[id, Text(&document(new))],
            )?;
        }
    } else {
        db.run(c"DELETE FROM searchable WHERE id=?", &[id])?;
    }
    Ok(())
}

fn exact<'a>(needle: &'a [u8], params: &mut Vec<Value<'a>>) -> &'static str {
    if let Some(tail) = suffix_probe(needle) {
        params.extend([
            Integer(needle.len() as i64),
            Blob(tail),
            Integer((needle.len() - tail.len()) as i64),
            Blob(needle),
        ]);
        "length(fields)>=? AND instr(substr(fields,max(1,nullif(instr(fields,?),0)-?)),?)>0"
    } else {
        params.push(Blob(needle));
        "instr(fields,?)>0"
    }
}

pub(super) fn predicate<'a>(
    db: &Database,
    plan: &'a SearchPlan,
    needle: &'a [u8],
    params: &mut Vec<Value<'a>>,
) -> Result<String> {
    let mut branches = Vec::new();
    match plan {
        SearchPlan::All => return Ok(String::new()),
        SearchPlan::Candidates(_) if !has_fts(db)? => {
            branches.push(format!(
                "SELECT id FROM searchable WHERE long_document=0 AND {}",
                exact(needle, params)
            ));
        }
        SearchPlan::Candidates(terms) => {
            params.push(Text(terms));
            branches.push(format!(
                "SELECT s.id FROM search_fts CROSS JOIN searchable s ON s.id=search_fts.rowid
                WHERE search_fts MATCH ? AND {}",
                exact(needle, params)
            ));
        }
        SearchPlan::LongOnly => (),
    }
    branches.push(format!(
        "SELECT id FROM searchable WHERE long_document=1 AND {}",
        exact(needle, params)
    ));
    params.push(Blob(needle));
    branches.push(
        "SELECT a.rowid FROM occurrences e JOIN content c ON c.item=e.item AND c.version=e.version
        JOIN records a ON a.id=e.item WHERE instr(e.fields,?)>0"
            .to_owned(),
    );
    Ok(format!(
        " AND r.rowid IN ({})",
        branches.join(" UNION ALL ")
    ))
}

// The same typed filter feeds the clipboard list, destructive confirmation
// snapshot and outside-count query. Never silently widen unknown categories.

pub(super) fn search_with(
    db: &Database,
    args: &[Value],
    visit: impl FnMut(&mut crate::sqlite::Row) -> Result<()>,
) -> Result<()> {
    let [Text(needle), Text(mode), shape @ ..] = args else {
        return Err(INVALID_ARGUMENT);
    };
    let mut sql = String::new();
    let mut params = Vec::new();
    let mut order = "";
    let mut filtered = false;
    let plan = SearchPlan::new(needle);
    let mut page = None;
    const RECENT: &str = " ORDER BY k.pinned DESC,k.used DESC,r.rowid DESC";
    match (*mode, shape) {
        (
            "items" | "ids",
            [
                kind,
                Integer(creation),
                Integer(images),
                Integer(limit),
                Integer(offset),
            ],
        ) => {
            let recent = *creation == 0 && matches!(kind, Text("conversation" | "clipboard"));
            if *mode == "items" {
                sql.push_str("SELECT r.body,k.used,k.pinned,r.rowid FROM records r");
                page = Some((*limit, *offset));
            } else {
                sql.push_str("SELECT r.id FROM records r")
            }
            if *mode == "items" || recent {
                sql.push_str(" JOIN ranking k ON k.item=r.id")
            }
            sql.push_str(if *images != 0 {
                " WHERE r.id IN (SELECT owner FROM image_refs UNION SELECT e.item
                    FROM events e JOIN occurrences o ON o.id=e.id JOIN image_refs i ON i.owner=o.item)"
            } else {
                " WHERE 1"
            });
            sql.push_str(" AND r.kind<>'member'");
            match kind {
                Text("screenshot") => sql.push_str(" AND r.id IN (SELECT item FROM content WHERE origin='screenshot' AND kind='image')"),
                Text("image") => sql.push_str(" AND r.id IN (SELECT item FROM content WHERE kind='image')"),
                Text(_) => {
                    sql.push_str(" AND r.kind=?");
                    params.push(*kind);
                }
                Null => (),
                _ => return Err(INVALID_ARGUMENT),
            }
            order = if recent {
                RECENT
            } else {
                " ORDER BY r.created DESC,r.rowid DESC"
            };
        }
        (
            "clipboard" | "clear" | "count" | "snapshot" | "hits",
            [Text(category), Integer(history), Integer(limit)],
        ) => {
            match *mode {
                "clipboard" | "hits" => {
                    sql.push_str("SELECT r.id");
                    if *mode == "hits" {
                        sql.push_str(
                            ",(SELECT h.event FROM history_fields h WHERE h.entry=r.id
                          AND (?1 IN ('all','favorites') OR h.kind=?1)
                          AND (length(?2)=0 OR instr(h.fields,?2)>0 OR instr(h.provenance,?2)>0)
                          ORDER BY h.stamp DESC,h.serial DESC LIMIT 1) AS matched",
                        );
                        params.extend([Text(category), Blob(needle.as_bytes())]);
                    }
                    order = if *history != 0 {
                        RECENT
                    } else {
                        " ORDER BY k.used DESC,r.rowid DESC"
                    };
                    if *limit >= 0 {
                        page = Some((*limit, 0))
                    }
                }
                "clear" | "snapshot" => {
                    sql.push_str("SELECT r.id,json_extract(CAST(r.body AS TEXT),'$.version'),k.used,
                     json_extract(CAST(r.body AS TEXT),'$.favorite'),k.pinned,(SELECT count(*) FROM events WHERE item=r.id)");
                    if *mode == "snapshot" {
                        sql.push_str(", k.pinned IS NOT NULL,r.rowid,k.change");
                    }
                    order = " ORDER BY r.rowid";
                }
                _ => sql.push_str("SELECT count(*)"),
            }
            sql.push_str(" FROM records r JOIN ranking k ON k.item=r.id WHERE r.kind='clipboard'");
            sql.push_str(match *category {
                "all" => "",
                "favorites" => " AND json_extract(CAST(r.body AS TEXT),'$.favorite')=1",
                "text" | "files" | "image" => "",
                _ => return Err(INVALID_ARGUMENT),
            });
            if *mode == "hits" {
                sql.push_str(" AND matched IS NOT NULL");
            } else if !needle.is_empty() || !matches!(*category, "all" | "favorites") {
                sql.push_str(
                    " AND EXISTS(SELECT 1 FROM history_fields h WHERE h.entry=r.id
                   AND (?1 IN ('all','favorites') OR h.kind=?1)
                   AND (length(?2)=0 OR instr(h.fields,?2)>0 OR instr(h.provenance,?2)>0))",
                );
                params.extend([Text(category), Blob(needle.as_bytes())]);
            }
            filtered = true;
        }
        _ => return Err(INVALID_ARGUMENT),
    }
    if !filtered {
        sql.push_str(&predicate(db, &plan, needle.as_bytes(), &mut params)?);
    }
    sql.push_str(order);
    if let Some((limit, offset)) = page {
        sql.push_str(" LIMIT ? OFFSET ?");
        params.extend([Integer(limit), Integer(offset)]);
    }
    let sql = CString::new(sql).map_err(|_| INVALID_ARGUMENT)?;
    db.query(&sql, &params, visit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{records, repository::Repository};

    #[test]
    fn host_projection_matches_rebuild_and_respects_guarded_updates_and_custom_indexes() {
        let root =
            std::env::temp_dir().join(format!("AndThen-projection-{}", uuid::Uuid::new_v4()));
        let store = Repository::open(&root).unwrap();
        let db = store.catalog().0;
        let req = Request::silent();
        let id = Text("00000000-0000-4000-8000-000000000001");
        let body = r#"{"title":"标题","text":"ＡBC\u0000中文","version":1,"ocr":"文字","comment":"附注","tags":["首条"],"filePaths":["file"],"searchTerms":["快捷"]}"#.as_bytes();
        let write = |key: Value, index: Value| {
            db.transaction(|| {
                record(
                    db,
                    &[
                        key,
                        Text("note"),
                        Real(1.),
                        Null,
                        Null,
                        Blob(body),
                        Real(1.),
                        Null,
                        Integer(1),
                        index,
                        Integer(0),
                        Integer(0),
                    ],
                    None,
                    &req,
                )
            })
        };
        write(id, Text("body")).unwrap();
        let check = |expected: &[u8]| {
            assert_eq!(
                db.scalar(
                    c"SELECT count(*) FROM searchable WHERE fields=?",
                    &[Blob(expected)]
                )
                .unwrap(),
                1
            )
        };
        let expected = ["标题", "abc\0中文", "文字", "附注", "file", "首条", "快捷"]
            .map(str::as_bytes)
            .join(&0xff);
        check(&expected);
        db.transaction(|| fields(db, &[Text("reindex")], &req))
            .unwrap();
        check(&expected);

        let new = r#"{"title":"","text":"第二版","version":1}"#.as_bytes();
        let patch = |before: &[u8], after: &[u8]| {
            db.transaction(|| {
                records::change(
                    db,
                    &[
                        Text("note"),
                        id,
                        Blob(before),
                        Blob(after),
                        Text("body"),
                        Blob(b"abc"),
                        Blob(b"abc"),
                    ],
                    &req,
                )
            })
        };
        patch(b"stale", new).unwrap();
        check(&expected);
        assert!(patch(body, b"{}").is_err());
        check(&expected);
        patch(body, new).unwrap();
        check("第二版".as_bytes());

        let result = r#"{"title":"","text":"第二版","ocr":"补充","version":1}"#.as_bytes();
        let ocr = |version| {
            db.transaction(|| {
                records::change(
                    db,
                    &[
                        Text("ocr"),
                        id,
                        Blob(new),
                        Blob(result),
                        Text("body"),
                        Integer(version),
                    ],
                    &req,
                )
            })
        };
        ocr(2).unwrap();
        check("第二版".as_bytes());
        ocr(1).unwrap();
        check(&["第二版", "补充"].map(str::as_bytes).join(&0xff));

        write(Text("00000000-0000-4000-8000-000000000002"), Null).unwrap();
        assert_eq!(db.scalar(c"SELECT count(*) FROM records", &[]).unwrap(), 2);
        assert_eq!(
            db.scalar(c"SELECT count(*) FROM searchable", &[]).unwrap(),
            1
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
