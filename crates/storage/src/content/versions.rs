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
    /// Sparse use ordinal, independent of the user selection and event.
    pub position: usize,
    pub source_position: usize,
    pub output_position: usize,
    pub ocr_revision: Option<[u8; 32]>,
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
            c"INSERT INTO occurrences(id,item,version,stamp,representation,app,url,fields,witnesses,member,format)
                 SELECT id,item,?,stamp,representation,app,url,fields,witnesses,member,format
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
        add_source(db, &event, id, stamp, data, Source::default())?;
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
        c"SELECT id,app,url,item,version,member FROM occurrences",
        &[],
        |row| {
            let id = string(row, 0)?;
            let fields = source_fields(Some(&string(row, 1)?), Some(&string(row, 2)?));
            db.run(
                c"UPDATE occurrences SET fields=? WHERE id=? AND item=? AND version=? AND member=?",
                &[
                    Blob(&fields),
                    Text(&id),
                    Text(&string(row, 3)?),
                    Integer(row.integer(4)),
                    Integer(row.integer(5)),
                ],
            )
        },
    )
}

#[derive(Default)]
pub(super) struct Source<'a> {
    pub member: usize,
    pub rich: bool,
    pub format: Option<&'a [u8]>,
    pub witnesses: Option<Vec<u8>>,
}

pub(super) fn add_source(
    db: &Database,
    event: &str,
    id: &str,
    stamp: f64,
    data: &Json,
    source: Source<'_>,
) -> Result<()> {
    let app = data["app"].as_str().or_else(|| data["source"].as_str());
    let url = data["url"].as_str();
    let fields = source_fields(app, url);
    db.run(c"INSERT INTO occurrences(id,item,version,stamp,representation,app,url,fields,member,format,witnesses)
        SELECT ?,item,version,?,CASE kind WHEN 'image' THEN 'rendered_image'
        WHEN 'files' THEN 'files' WHEN 'video' THEN 'video' ELSE ? END,?,?,?,?,?,? FROM content WHERE item=?",
        &[Text(event),Real(stamp),Text(if source.rich {"rich_text"} else {"plain_text"}),app.map_or(Null,Text),url.map_or(Null,Text),Blob(&fields),
          Integer(source.member.try_into().map_err(|_| INVALID_ARGUMENT)?),source.format.map_or(Null,Blob),
          source.witnesses.as_deref().map_or(Null,Blob), Text(id)])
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
        // Clipboard recognition is stored on the displayed timeline. Its
        // member records deliberately have no copy of that mutable field.
        if let Some(image) = value.as_mut()
            && image.current
            && image.origin == Origin::Clipboard
            && image.kind == Kind::Image
        {
            let mut owner = None;
            self.0.query(
                c"SELECT a.item FROM occurrences o JOIN events a ON a.id=o.id
                    WHERE o.item=? AND o.version=? AND o.member=0 LIMIT 1",
                &[
                    Text(&key(reference.id())),
                    Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
                ],
                |row| {
                    owner = Some(parse_uuid(row.bytes(0)?)?);
                    Ok(())
                },
            )?;
            image.ocr = match owner {
                Some(entry) => self
                    .history_ocr(entry)?
                    .filter(|(member, _)| *member == reference)
                    .map(|(_, text)| text),
                None => None,
            };
        }
        Ok(value)
    }

    /// Only the exact single member of the displayed copy can lend its
    /// recognition to other occurrences. Equal pixels do not identify it.
    pub(super) fn history_ocr(&self, entry: Uuid) -> Result<Option<(ContentRef, String)>> {
        let Some(latest) = self.history_latest(entry)? else {
            return Ok(None);
        };
        let mut result = None;
        self.0.query(
            c"SELECT o.item,o.version,json_extract(CAST(r.body AS TEXT),'$.ocr')
              FROM records r JOIN occurrences o ON o.id=?2
              JOIN revisions v ON v.item=o.item AND v.version=o.version
              LEFT JOIN attachments mask ON mask.item=r.id AND mask.slot=1
              WHERE r.id=?1 AND r.kind='clipboard' AND o.member=0
                AND NOT EXISTS(SELECT 1 FROM occurrences WHERE id=?2 AND member<>0)
                AND v.markup IS mask.bytes
                AND json_extract(CAST(r.body AS TEXT),'$.imageID') =
                    json_extract(CAST(v.material AS TEXT),'$.imageID')",
            &[Text(&key(entry)), Text(&key(latest))],
            |row| {
                if !row.bytes(2)?.is_empty() {
                    result = Some((reference(row)?, string(row, 2)?));
                }
                Ok(())
            },
        )?;
        Ok(result)
    }
    /// Only an explicit import receipt can restore an event for a card
    /// opened without a search hit. Clipboard observations are never inferred.
    pub fn acquisition_event(&self, reference: ContentRef) -> Result<Option<Uuid>> {
        let mut event = None;
        self.0.query(
            c"SELECT v.occurrence FROM committed_versions v
              JOIN commits c ON c.publication=v.publication
              JOIN content m ON m.item=v.item
              WHERE v.item=? AND v.version=? AND v.member=0 AND v.position=0
                  AND c.purpose='acquisition' AND c.state='committed' AND c.count=1
                  AND m.origin='import' LIMIT 2",
            &[
                Text(&key(reference.id())),
                Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
            ],
            |row| {
                if event.is_some() {
                    return Err(VOLUME_STALE);
                }
                event = Some(parse_uuid(row.bytes(0)?)?);
                Ok(())
            },
        )?;
        Ok(event)
    }

    pub fn member(
        &self,
        reference: ContentRef,
        event: Uuid,
        position: usize,
    ) -> Result<Option<Occurrence>> {
        let mut value = None;
        self.0.query(
            c"SELECT stamp,app,url,app IS NOT NULL,url IS NOT NULL FROM occurrences
          WHERE item=? AND version=? AND id=? AND member=?",
            &[
                Text(&key(reference.id())),
                Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
                Text(&key(event)),
                Integer(position.try_into().map_err(|_| INVALID_ARGUMENT)?),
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
    pub fn rich_text(
        &self,
        reference: ContentRef,
        event: Uuid,
        position: usize,
    ) -> Result<Option<Vec<u8>>> {
        let mut result = None;
        self.0.query(
            c"SELECT coalesce(o.format,f.bytes) FROM occurrences o JOIN events e ON e.id=o.id
              LEFT JOIN formats f ON f.hash=e.format_hash
              WHERE o.item=? AND o.version=? AND o.id=? AND o.member=? AND o.representation='rich_text'",
            &[
                Text(&key(reference.id())),
                Integer(reference.version().ok_or(INVALID_ARGUMENT)? as i64),
                Text(&key(event)),
                Integer(position.try_into().map_err(|_|INVALID_ARGUMENT)?),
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
        self.0.query(c"SELECT i.item,i.version,i.position,i.occurrence,i.role,i.representation,i.start,i.end,i.start IS NOT NULL,i.member,i.source_position,i.ocr_revision,i.output_position
              FROM result_inputs i WHERE i.output_item=? AND i.output_version=? ORDER BY i.position",
              &[Text(&key(output.id())),Integer(output.version().ok_or(INVALID_ARGUMENT)? as i64)],|row|{
            let event=row.bytes(3)?;
            let event=if event.is_empty(){None}else{Some(parse_uuid(event)?)};
            result.push(Input{position:row.integer(2) as usize,reference:reference(row)?,event,member:event.map(|_|row.integer(9) as usize),
             source_position:row.integer(10) as usize,ocr_revision:read_ocr_revision(row,11)?,output_position:row.integer(12) as usize,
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
            c"SELECT i.output_item,i.output_version FROM result_inputs i
            JOIN executions e ON e.id=i.execution WHERE i.item=? AND i.version=?
            ORDER BY e.created,e.id,i.position,i.output_position",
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
