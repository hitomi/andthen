use super::*;
use std::ops::Range;

#[derive(Debug, PartialEq)]
pub struct Revision {
    pub reference: ContentRef,
    pub origin: Origin,
    pub kind: Kind,
    pub text: Option<String>,
    pub note: bool,
    pub current: bool,
    pub rendered: Option<String>,
    pub original: Option<String>,
    pub markup: Option<Vec<u8>>,
    pub ocr: Option<String>,
    pub files: Vec<String>,
    pub movie_stamp: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq)]
pub struct Input {
    pub position: usize,
    pub reference: ContentRef,
    pub event: Option<Uuid>,
    pub member: Option<usize>,
    pub role: Role,
    pub representation: Representation,
    pub range: Option<Range<usize>>,
}

pub(crate) fn edit_note(db: &Database, id: &str, version: i64, text: &str) -> Result<()> {
    let mut origin = None;
    db.query(
        c"SELECT origin FROM content WHERE item=? AND kind='text' AND version=?",
        &[Text(id), Integer(version - 1)],
        |row| {
            origin =
                Some(serde_json::from_value(json!(string(row, 0)?)).map_err(|_| INVALID_ARGUMENT)?);
            Ok(())
        },
    )?;
    record(
        db,
        id,
        Snapshot {
            kind: Kind::Text,
            origin: origin.ok_or(VOLUME_STALE)?,
            version,
            material: json!(text),
            title: title(text),
        },
        &Json::Null,
        true,
    )
}

pub(crate) fn record(
    db: &Database,
    id: &str,
    snapshot: Snapshot<'_>,
    data: &Json,
    note: bool,
) -> Result<()> {
    let Snapshot {
        origin, version, ..
    } = snapshot;
    let previous = snapshot.append(db, id, note)?;
    if origin == Origin::Clipboard || previous == Some(version) {
        return Ok(());
    }
    if let Some(previous) = previous {
        // Editing is not a second observation. Keep the source metadata together.
        db.run(
            c"INSERT INTO occurrences(id,item,version,stamp,representation,app,url,fields,witnesses)
                 SELECT id,item,?,stamp,representation,app,url,fields,witnesses
                 FROM occurrences WHERE item=? AND version=?",
            &[Integer(version), Text(id), Integer(previous)],
        )?;
    } else if origin != Origin::Operation {
        let mut stamp = 0.;
        db.query(
            c"SELECT created FROM records WHERE id=?",
            &[Text(id)],
            |row| {
                stamp = row.real(0);
                Ok(())
            },
        )?;
        let event = key(Uuid::new_v4());
        add_source(db, &event, id, stamp, data, false)?;
    }
    Ok(())
}

/// An immutable version, independent of the mutable catalog projection.
pub(crate) struct Snapshot<'a> {
    pub kind: Kind,
    pub origin: Origin,
    pub version: i64,
    pub material: Json,
    pub title: &'a str,
}

// Only retain immutable fields. In particular, OCR, recognition candidates
// and mutable metadata cannot reappear via a historical hit or rebuild.
pub(super) fn project_revision(title: &str, material: &Json, mut emit: impl FnMut(&str, &str)) {
    if !title.is_empty() {
        emit("title", title);
    }
    if let Some(text) = material.as_str() {
        emit("text", text);
    }
    if let Some(paths) = material["filePaths"].as_array() {
        for path in paths.iter().filter_map(Json::as_str) {
            emit("filePaths", path);
        }
    }
}

fn version_fields(title: &str, material: &Json) -> Vec<u8> {
    let mut bytes = Vec::new();
    project_revision(title, material, |_, text| {
        if !bytes.is_empty() {
            bytes.push(0xff);
        }
        bytes.extend_from_slice(andthen_core::search::normalize(text).as_bytes());
    });
    bytes
}

impl Snapshot<'_> {
    pub(super) fn append(&self, db: &Database, id: &str, note: bool) -> Result<Option<i64>> {
        let Self {
            kind,
            origin,
            version,
            ref material,
            title,
        } = *self;
        let bytes = serde_json::to_vec(&material).map_err(|_| INVALID_ARGUMENT)?;
        let kind_code = code(json!(kind))?;
        let origin_code = code(json!(origin))?;
        let mut old = None;
        db.query(
            c"SELECT c.version,c.kind,c.origin,v.material,v.markup IS
        (SELECT bytes FROM attachments WHERE item=c.item AND slot=1)
        FROM content c JOIN revisions v ON v.item=c.item AND v.version=c.version WHERE c.item=?",
            &[Text(id)],
            |row| {
                let previous = row.integer(0);
                if row.bytes(1)? != kind_code.as_bytes()
                    || row.bytes(2)? != origin_code.as_bytes()
                    || previous > version
                    || note && version - previous > 1
                    || previous == version && (row.bytes(3)? != bytes || row.integer(4) == 0)
                {
                    return Err(VOLUME_STALE);
                }
                old = Some(previous);
                Ok(())
            },
        )?;
        if old == Some(version) {
            return Ok(old);
        }
        if let Some(previous) = old {
            // The current item's owner is about to be rebound to the new image.
            // Move the old revision's claims first so no digest becomes reclaimable.
            db.run(
                c"INSERT INTO image_refs(owner,digest)
              SELECT v.owner,r.digest FROM revisions v JOIN image_refs r ON r.owner=v.item
              WHERE v.item=? AND v.version=?",
                &[Text(id), Integer(previous)],
            )?;
        }
        let owner = format!("version:{id}:{version}");
        db.run(
            c"INSERT INTO revisions(item,version,material,markup,owner,title,fields)
        VALUES(?1,?2,?3,(SELECT bytes FROM attachments WHERE item=?1 AND slot=1),?4,?5,?6)",
            &[
                Text(id),
                Integer(version),
                Blob(&bytes),
                Text(&owner),
                Text(title),
                Blob(&version_fields(title, material)),
            ],
        )?;
        db.run(
            c"INSERT INTO content(item,version,kind,origin,high_version) VALUES(?1,?2,?3,?4,?2)
        ON CONFLICT(item) DO UPDATE SET version=excluded.version,high_version=max(content.high_version,excluded.version)",
            &[
                Text(id),
                Integer(version),
                Text(&kind_code),
                Text(&origin_code),
            ],
        )?;
        Ok(old)
    }
}

fn source_fields(app: Option<&str>, url: Option<&str>) -> Vec<u8> {
    let fields = [app, url]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .map(andthen_core::search::normalize)
        .collect::<Vec<_>>();
    fields
        .iter()
        .map(|s| s.as_bytes())
        .collect::<Vec<_>>()
        .join(&0xff)
}

pub(crate) fn rebuild_sources(db: &Database) -> Result<()> {
    db.query(
        c"SELECT item,version,title,material FROM revisions",
        &[],
        |row| {
            let fields = version_fields(&string(row, 2)?, &parse(row.bytes(3)?)?);
            db.run(
                c"UPDATE revisions SET fields=? WHERE item=? AND version=?",
                &[
                    Blob(&fields),
                    Text(&string(row, 0)?),
                    Integer(row.integer(1)),
                ],
            )
        },
    )?;
    db.query(
        c"SELECT id,app,url,item,version FROM occurrences",
        &[],
        |row| {
            let id = string(row, 0)?;
            let fields = source_fields(Some(&string(row, 1)?), Some(&string(row, 2)?));
            db.run(
                c"UPDATE occurrences SET fields=? WHERE id=? AND item=? AND version=?",
                &[
                    Blob(&fields),
                    Text(&id),
                    Text(&string(row, 3)?),
                    Integer(row.integer(4)),
                ],
            )
        },
    )
}

pub(super) fn add_source(
    db: &Database,
    event: &str,
    id: &str,
    stamp: f64,
    data: &Json,
    rich: bool,
) -> Result<()> {
    let app = data["app"].as_str().or_else(|| data["source"].as_str());
    let url = data["url"].as_str();
    let fields = source_fields(app, url);
    db.run(c"INSERT INTO occurrences(id,item,version,stamp,representation,app,url,fields)
        SELECT ?,item,version,?,CASE kind WHEN 'image' THEN 'rendered_image'
        WHEN 'files' THEN 'files' WHEN 'video' THEN 'video' ELSE ? END,?,?,? FROM content WHERE item=?",
        &[Text(event),Real(stamp),Text(if rich {"rich_text"} else {"plain_text"}),app.map_or(Null,Text),url.map_or(Null,Text),Blob(&fields),Text(id)])
}

pub(crate) fn release(db: &Database, id: &str, version: Option<i64>) -> Result<()> {
    let mut owners = Vec::new();
    db.query(
        c"SELECT owner FROM revisions WHERE item=?1 AND (?2 IS NULL OR version=?2)",
        &[Text(id), version.map_or(Null, Integer)],
        |row| {
            owners.push(string(row, 0)?);
            Ok(())
        },
    )?;
    for owner in owners {
        crate::catalog::references(db, &[Text(&owner)], &crate::Request::silent())?;
    }
    Ok(())
}

impl Catalog<'_> {
    pub fn current(&self, id: Uuid) -> Result<Option<ContentRef>> {
        let mut value = None;
        self.0.query(
            c"SELECT item,version FROM content WHERE item=?",
            &[Text(&key(id))],
            |row| {
                value = Some(reference(row)?);
                Ok(())
            },
        )?;
        Ok(value)
    }
    pub fn read_revision(&self, reference: ContentRef) -> Result<Option<Revision>> {
        let mut value = None;
        self.0.query(c"SELECT c.origin,c.kind,v.material,v.version=c.version,r.kind='note',v.markup,v.markup IS NOT NULL,
                CASE WHEN v.version=c.version AND c.kind='image' THEN json_extract(CAST(r.body AS TEXT),'$.ocr') END
            FROM revisions v JOIN content c ON c.item=v.item JOIN records r ON r.id=v.item
            WHERE v.item=? AND v.version=?",
            &[Text(&key(reference.id())), Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64)], |row|{
                let origin=serde_json::from_value(json!(string(row,0)?)).map_err(|_|INVALID_ARGUMENT)?;
                let kind=serde_json::from_value(json!(string(row,1)?)).map_err(|_|INVALID_ARGUMENT)?;
                let material=parse(row.bytes(2)?)?;
                value=Some(Revision{
                    reference,origin,kind,
                    text:material.as_str().map(str::to_owned),current:row.integer(3)!=0,note:row.integer(4)!=0,
                    rendered:material["imageID"].as_str().map(str::to_owned),
                    original:material["originalID"].as_str().map(str::to_owned),
                    markup:if row.integer(6)!=0 {Some(row.bytes(5)?.to_vec())}else{None},
                    ocr: (!row.bytes(7)?.is_empty()).then(|| string(row,7)).transpose()?,
                    movie_stamp:material.get("movieStamp").filter(|s|!s.is_null()).map(serde_json::to_vec).transpose().map_err(|_|INVALID_ARGUMENT)?,
                    files:material["filePaths"].as_array().map_or(Ok(Vec::new()),|files|files.iter().map(|v|v.as_str().map(str::to_owned).ok_or(INVALID_ARGUMENT)).collect())?,
                });Ok(())
            })?;
        Ok(value)
    }
    pub fn member(
        &self,
        reference: ContentRef,
        event: Uuid,
        position: usize,
    ) -> Result<Option<Occurrence>> {
        if self.0.scalar(c"SELECT EXISTS(SELECT 1 FROM occurrences WHERE item=? AND version=? AND id=? AND member=?)",
            &[Text(&key(reference.id())),Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),Text(&key(event)),Integer(position.try_into().map_err(|_|INVALID_ARGUMENT)?)])?==0{return Ok(None)}
        self.occurrence(reference, event)
    }

    pub fn occurrence(&self, reference: ContentRef, event: Uuid) -> Result<Option<Occurrence>> {
        let mut value = None;
        self.0.query(
            c"SELECT stamp,app,url,app IS NOT NULL,url IS NOT NULL FROM occurrences
          WHERE item=? AND version=? AND id=?",
            &[
                Text(&key(reference.id())),
                Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
                Text(&key(event)),
            ],
            |row| {
                value = Some(Occurrence {
                    id: event,
                    reference,
                    timestamp_ms: (row.real(0) * 1000.).round() as i64,
                    app: if row.integer(3) != 0 {
                        Some(string(row, 1)?)
                    } else {
                        None
                    },
                    url: if row.integer(4) != 0 {
                        Some(string(row, 2)?)
                    } else {
                        None
                    },
                });
                Ok(())
            },
        )?;
        Ok(value)
    }
    pub fn rich_text(&self, reference: ContentRef, event: Uuid) -> Result<Option<Vec<u8>>> {
        let mut result = None;
        self.0.query(
            c"SELECT coalesce(o.format,f.bytes) FROM occurrences o JOIN events e ON e.id=o.id
              LEFT JOIN formats f ON f.hash=e.format_hash
              WHERE o.item=? AND o.version=? AND o.id=? AND o.representation='rich_text'",
            &[
                Text(&key(reference.id())),
                Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
                Text(&key(event)),
            ],
            |row| {
                result = Some(row.bytes(0)?.to_vec());
                Ok(())
            },
        )?;
        Ok(result)
    }
    pub fn input_details(&self, output: ContentRef) -> Result<Vec<Input>> {
        let mut result = Vec::new();
        self.0.query(c"SELECT i.item,i.version,i.position,i.occurrence,i.role,i.representation,i.start,i.end,i.start IS NOT NULL,i.member
              FROM outputs o JOIN inputs i ON i.execution=o.execution
              WHERE o.item=? AND o.version=? ORDER BY i.position",
              &[Text(&key(output.id())),Integer(output.version().ok_or(INVALID_ARGUMENT)? as i64)],|row|{
            let event=row.bytes(3)?;
            let event=if event.is_empty(){None}else{Some(parse_uuid(event)?)};
            result.push(Input{position:row.integer(2) as usize,reference:reference(row)?,event,member:event.map(|_|row.integer(9) as usize),
             role:serde_json::from_value(json!(string(row,4)?)).map_err(|_|INVALID_ARGUMENT)?,
             representation:serde_json::from_value(json!(string(row,5)?)).map_err(|_|INVALID_ARGUMENT)?,
             range:(row.integer(8)!=0).then(||row.integer(6) as usize..row.integer(7) as usize)});
            Ok(())
        })?;
        Ok(result)
    }
    pub fn inputs(&self, output: ContentRef) -> Result<Vec<ContentRef>> {
        Ok(self
            .input_details(output)?
            .into_iter()
            .map(|i| i.reference)
            .collect())
    }
    pub fn outputs(&self, input: ContentRef) -> Result<Vec<ContentRef>> {
        let mut rows = Vec::new();
        self.0.query(
            c"SELECT o.item,o.version FROM inputs i JOIN outputs o ON o.execution=i.execution
            JOIN executions e ON e.id=i.execution WHERE i.item=? AND i.version=?
            ORDER BY e.created,e.id,i.position,o.position",
            &[
                Text(&key(input.id())),
                Integer(input.version().ok_or(INVALID_ARGUMENT)? as i64),
            ],
            |row| {
                rows.push(reference(row)?);
                Ok(())
            },
        )?;
        Ok(rows)
    }
}
