//! A clipboard entry is a timeline, not a material. Membership is resolved
//! on an exact observation. A repeated member keeps its own source formats.
use super::{ingest::Resolved, *};
use crate::{
    CANCELLED, Request, catalog, clipboard::index::Entry, live::Live, media::hex,
    repository::Repository,
};
use andthen_core::{content::access::ReadGrant, storage::ClipboardIdentity};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub struct HistoryMember<'a> {
    pub material: Material<'a>,
    pub rich: Option<&'a [u8]>,
    pub markup: Option<&'a [u8]>,
}
/// Display-only attributes of this observation. Protection and file
/// witnesses belong to the actual member, never to this summary.
#[derive(Default, Clone, Copy)]
pub struct HistoryInfo<'a> {
    pub source: Option<&'a str>,
    pub url: Option<&'a str>,
    pub dimensions: Option<&'a str>,
    pub thumbnail: Option<&'a [u8]>,
    pub file_summary: Option<&'a [u8]>,
    pub file_caption: Option<&'a str>,
}

#[derive(Debug, PartialEq)]
pub struct HistoryReceipt {
    pub entry: Uuid,
    pub receipt: Receipt,
}
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEvent {
    pub id: Uuid,
    pub members: Vec<ContentRef>,
}

impl HistoryMember<'_> {
    fn resolved(&self) -> Resolved<'_> {
        match self.material {
            Material::Text(text) => Resolved::Text(text),
            Material::Image(bytes) => Resolved::Image {
                digest: hex(&Sha256::digest(bytes)),
                seal: self.markup,
            },
            Material::Files(files) => Resolved::Files(files),
        }
    }
    fn identity(&self) -> Result<String> {
        Ok(match self.material {
            Material::Text(text) if self.markup.is_none() => {
                ClipboardIdentity::Text(text).fingerprint()
            }
            Material::Image(bytes) if self.rich.is_none() && !bytes.is_empty() => {
                ClipboardIdentity::Image(&hex(&Sha256::digest(bytes))).fingerprint()
            }
            Material::Files(files)
                if !files.is_empty() && self.rich.is_none() && self.markup.is_none() =>
            {
                let paths =
                    serde_json::to_vec(&files.iter().map(|file| &file.path).collect::<Vec<_>>())
                        .map_err(|_| INVALID_ARGUMENT)?;
                ClipboardIdentity::Paths(&paths).fingerprint()
            }
            _ => return Err(INVALID_ARGUMENT),
        })
    }
    fn matches(&self, revision: &Revision) -> bool {
        match self.material {
            Material::Text(text) => revision.text.as_deref() == Some(text),
            Material::Image(bytes) => {
                revision.rendered.as_deref() == Some(&hex(&Sha256::digest(bytes)))
            }
            Material::Files(files) => files
                .iter()
                .map(|f| f.path.to_str())
                .eq(revision.files.iter().map(|v| Some(v.as_str()))),
        }
    }
}

pub(super) struct Observation {
    pub publication: Uuid,
    pub event: Uuid,
    pub stamp: f64,
}
impl Observation {
    pub(super) fn new(event: Uuid, stamp: f64) -> Self {
        Self {
            publication: event,
            event,
            stamp,
        }
    }
}
impl HistoryInfo<'_> {
    fn encode(&self, fingerprint: &str) -> Result<String> {
        serde_json::to_string(&(
            fingerprint,
            self.source,
            self.url,
            self.dimensions,
            self.file_caption,
            self.file_summary,
        ))
        .map_err(|_| INVALID_ARGUMENT)
    }
}

impl Live {
    pub fn save_history(
        &self,
        event: Uuid,
        stamp: f64,
        info: HistoryInfo<'_>,
        members: &[HistoryMember<'_>],
        grant: ReadGrant,
        cancelled: impl Fn() -> bool,
    ) -> Result<HistoryReceipt> {
        if !stamp.is_finite()
            || event.is_nil()
            || members.is_empty()
            || grant.origin() != Origin::Clipboard
            || grant.retention() != Retention::Library
        {
            return Err(INVALID_ARGUMENT);
        }
        let identities = members
            .iter()
            .map(HistoryMember::identity)
            .collect::<Result<Vec<_>>>()?;
        let encoded = serde_json::to_vec(&identities).map_err(|_| INVALID_ARGUMENT)?;
        let fingerprint = if members.len() == 1 {
            identities[0].clone()
        } else {
            format!("group:{}", hex(&Sha256::digest(&encoded)))
        };
        let metadata = info.encode(&fingerprint)?;
        let observation = key(event);
        let mut hash = Sha256::new();
        hash.update(&encoded);
        hash.update(stamp.to_bits().to_le_bytes());
        hash.update(metadata.as_bytes());
        if let Some(preview) = info.thumbnail {
            hash.update(Sha256::digest(preview))
        }
        for member in members {
            for value in [member.rich, member.markup] {
                hash.update([u8::from(value.is_some())]);
                if let Some(bytes) = value {
                    hash.update(Sha256::digest(bytes));
                }
            }
            if let Material::Files(files) = member.material {
                hash.update(files::witnesses(files)?)
            }
        }
        let hash = hash.finalize();
        let images = members
            .iter()
            .any(|member| matches!(member.material, Material::Image(_)));
        let replay = self.publish_if_changed(false, |repo| -> Result<_> {
            let catalog = repo.catalog();
            let result = catalog.0.transaction(|| {
                if let Some(receipt) = catalog.reserve(event, "history", &hash, members.len())? {
                    let entry = Uuid::from_bytes(
                        catalog.clipboard_owner(&observation)?.ok_or(VOLUME_STALE)?,
                    );
                    return Ok(Some(HistoryReceipt { entry, receipt }));
                }
                // A write grant can expire during hashing or while waiting
                // for the writer. Revocation does not undo a known commit.
                if cancelled() {
                    return Err(CANCELLED);
                }
                let saved = if images {
                    catalog.stage_history(
                        &observation,
                        stamp,
                        &metadata,
                        members,
                        info.thumbnail,
                    )?;
                    None
                } else {
                    Some(repo.commit_history(Observation::new(event, stamp), &metadata, members)?)
                };
                if cancelled() {
                    return Err(CANCELLED);
                }
                Ok(saved)
            })?;
            let changed = result.as_ref().is_some_and(|item| !item.receipt.replayed());
            Ok((result, changed))
        })?;
        if let Some(done) = replay {
            return Ok(done);
        }
        let receipt = self.resume_publication(event, cancelled)?;
        let entry = Uuid::from_bytes(
            self.read(|c, _| c.clipboard_owner(&observation))?
                .ok_or(VOLUME_STALE)?,
        );
        Ok(HistoryReceipt { entry, receipt })
    }
}

impl Repository {
    fn update_history_card(&self, id: &str, card: &Json) -> Result<()> {
        let bytes = card.to_string();
        self.catalog().0.run(
            c"UPDATE records SET body=? WHERE id=?",
            &[Blob(bytes.as_bytes()), Text(id)],
        )?;
        self.index_body(id, bytes.as_bytes())
    }
    fn attachment(&self, id: &str, slot: i64, bytes: Option<&[u8]>) -> Result<()> {
        match bytes {
            Some(body) => self.catalog().0.run(
                c"INSERT OR REPLACE INTO attachments VALUES(?,?,?)",
                &[Text(id), Integer(slot), Blob(body)],
            ),
            None => self.catalog().0.run(
                c"DELETE FROM attachments WHERE item=? AND slot=?",
                &[Text(id), Integer(slot)],
            ),
        }
    }

    /// Rebuild only the display of the newest surviving observation. An
    /// entry never owns a revision or an editable protection layer.
    pub(crate) fn project_history(&self, entry: Uuid, previous: Option<ContentRef>) -> Result<()> {
        let catalog = self.catalog();
        let db = catalog.0;
        let event = catalog.history_latest(entry)?.ok_or(VOLUME_STALE)?;
        let members = catalog.history_event(event)?;
        let owner = key(entry);
        let mut card = parse(&self.body(&owner)?.ok_or(VOLUME_STALE)?)?;
        let object = card.as_object_mut().ok_or(VOLUME_STALE)?;
        for field in ["source", "url", "imageID", "dimensions"] {
            object.remove(field);
        }
        card["filePaths"] = json!([]);
        card["searchTerms"] = json!([]);
        let mut text = Vec::new();
        let mut seal = None;
        for reference in &members {
            let revision = catalog.read_revision(*reference)?.ok_or(VOLUME_STALE)?;
            if let Some(body) = revision.text {
                text.push(body)
            }
            if members.len() == 1 {
                if let Some(image) = revision.rendered {
                    card["imageID"] = json!(image);
                    seal = revision.markup;
                }
                card["filePaths"] = json!(revision.files);
            }
        }
        card["text"] = json!(text.join("\n"));
        db.query(
            c"SELECT dimensions,caption,summary,thumbnail,summary IS NOT NULL,thumbnail IS NOT NULL
            FROM copy_details WHERE event=?",
            &[Text(&key(event))],
            |row| {
                if !row.bytes(0)?.is_empty() {
                    let size = string(row, 0)?;
                    card["dimensions"] = json!(size);
                    card["searchTerms"] = json!([size]);
                }
                if !row.bytes(1)?.is_empty() {
                    card["text"] = json!(string(row, 1)?)
                }
                for (slot, column) in [(2, 2), (0, 3)] {
                    let present = row.integer(column + 2) != 0;
                    self.attachment(
                        &owner,
                        slot,
                        if present {
                            Some(row.bytes(column)?)
                        } else {
                            None
                        },
                    )?;
                }
                Ok(())
            },
        )?;
        // Removing several events can reveal a different member with the
        // same bytes and protection. Its predecessor's OCR must not follow.
        let changed_image =
            card["imageID"].is_string() && previous.is_some_and(|old| members.as_slice() != [old]);
        if changed_image
            || db.scalar(
                c"SELECT (SELECT bytes FROM attachments WHERE item=? AND slot=1) IS NOT ?",
                &[Text(&owner), seal.as_deref().map_or(Null, Blob)],
            )? != 0
        {
            if db.scalar(c"SELECT count(*)>1 FROM events WHERE item=?",&[Text(&owner)])?!=0
                || db.scalar(c"SELECT EXISTS(SELECT 1 FROM searchable WHERE id=(SELECT rowid FROM records WHERE id=?))",&[Text(&owner)])?!=0 {
                let next=card["version"].as_i64().and_then(|v|v.checked_add(1)).ok_or(VOLUME_STALE)?;
                card["version"]=json!(next);
                card["searchTerms"]=json!([]);
            }
            card.as_object_mut().ok_or(VOLUME_STALE)?.remove("ocr");
            self.attachment(&owner, 1, seal.as_deref())?;
        }
        self.update_history_card(&owner, &card)
    }

    pub(super) fn commit_observation(
        &self,
        publication: Uuid,
        event: &Occurrence,
        material: Material<'_>,
    ) -> Result<Receipt> {
        let member = HistoryMember {
            material,
            rich: None,
            markup: None,
        };
        let info = HistoryInfo {
            source: event.app.as_deref(),
            url: event.url.as_deref(),
            ..HistoryInfo::default()
        };
        let observation = Observation {
            publication,
            event: event.id,
            stamp: event.timestamp_ms as f64 / 1000.,
        };
        let receipt =
            self.commit_history(observation, &info.encode(&member.identity()?)?, &[member])?;
        Ok(receipt.receipt)
    }

    pub(super) fn commit_history(
        &self,
        request: Observation,
        metadata: &str,
        members: &[HistoryMember<'_>],
    ) -> Result<HistoryReceipt> {
        let Observation {
            event,
            publication,
            stamp,
        } = request;
        let attributes: Json = serde_json::from_str(metadata).map_err(|_| VOLUME_STALE)?;
        let fingerprint = attributes[0].as_str().ok_or(VOLUME_STALE)?;
        let source = attributes[1].as_str();
        let url = attributes[2].as_str();
        let observation = key(event);
        let catalog = self.catalog();
        let db = catalog.0;
        if db.scalar(c"SELECT EXISTS(SELECT 1 FROM occurrences WHERE id=?1) OR EXISTS(SELECT 1 FROM events WHERE id=?1)",&[Text(&observation)])?!=0{
            return Err(VOLUME_STALE)
        }
        let mut entry = None;
        db.query(
            c"SELECT id FROM records WHERE fingerprint=?",
            &[Text(fingerprint)],
            |row| {
                entry = Some(parse_uuid(row.bytes(0)?)?);
                Ok(())
            },
        )?;
        let mut previous = Vec::new();
        let mut displayed = None;
        let entry = if let Some(entry) = entry {
            let latest = catalog.history_latest(entry)?.ok_or(VOLUME_STALE)?;
            let earlier = catalog.history_event(latest)?;
            displayed = earlier.first().copied();
            if earlier.len() != members.len() {
                return Err(VOLUME_STALE);
            }
            for (item, member) in earlier.into_iter().zip(members) {
                let revision = catalog.read_revision(item)?.ok_or(VOLUME_STALE)?;
                if !member.matches(&revision) {
                    return Err(VOLUME_STALE);
                }
                // Byte identity groups a copy. Only an unchanged seal can
                // share the immutable material with the previous observation.
                previous.push((revision.markup.as_deref() == member.markup).then_some(item));
            }
            entry
        } else {
            let entry = Uuid::new_v4();
            let id = key(entry);
            let card = json!({"id":id,"kind":"clipboard","title":"","text":"","created":stamp-978307200.,
                  "lastUsed":stamp-978307200.,"favorite":false,"attachments":[],"filePaths":[],"searchTerms":[],"comment":"","tags":[],"events":[],"version":1});
            db.run(c"INSERT INTO records(id,kind,created,fingerprint,body) VALUES(?,'clipboard',?,?,?)",
                    &[Text(&id),Real(stamp),Text(fingerprint),Blob(card.to_string().as_bytes())])?;
            db.run(
                c"INSERT INTO ranking(item,used) VALUES(?,?)",
                &[Text(&id), Real(stamp)],
            )?;
            entry
        };
        let single = members.len() == 1;
        let owner = key(entry);
        let rich = single.then_some(members[0].rich).flatten();
        let format = match members {
            [member] => match member.material {
                Material::Text(_) if rich.is_some() => "原格式",
                Material::Text(_) => "纯文本",
                Material::Image(_) => "图片",
                Material::Files(_) => "文件",
            },
            _ => "多项",
        };
        let mut data =
            json!({"id":observation,"action":"copy","date":stamp-978307200.,"format":format});
        if let Some(app) = source {
            data["app"] = json!(app)
        }
        if let Some(url) = url {
            data["url"] = json!(url)
        }
        let hash = rich.map(|v| hex(&Sha256::digest(v)));
        catalog::event(
            db,
            &[
                Text(&observation),
                Text(&owner),
                Real(stamp),
                Blob(data.to_string().as_bytes()),
                hash.as_deref().map_or(Null, Text),
                rich.map_or(Null, Blob),
            ],
            &Request::silent(),
        )?;
        let summary: Option<Vec<u8>> =
            serde_json::from_value(attributes[5].clone()).map_err(|_| VOLUME_STALE)?;
        db.run(
            c"INSERT INTO copy_details(event,dimensions,caption,summary,thumbnail)
           VALUES(?1,?2,?3,?4,(SELECT thumbnail FROM publish_jobs WHERE publication=?1))",
            &[
                Text(&observation),
                attributes[3].as_str().map_or(Null, Text),
                attributes[4].as_str().map_or(Null, Text),
                summary.as_deref().map_or(Null, Blob),
            ],
        )?;
        let mut outputs = Vec::with_capacity(members.len());
        // A clipboard group may contain one immutable material more than
        // once. Formats and file witnesses remain on its individual members.
        let mut shared = std::collections::HashMap::new();
        for (position, member) in members.iter().enumerate() {
            let identity = (member.identity()?, member.markup);
            let reference = if let Some(reference) = shared.get(&identity).copied() {
                let revision = catalog.read_revision(reference)?.ok_or(VOLUME_STALE)?;
                if !member.matches(&revision) || revision.markup.as_deref() != member.markup {
                    return Err(VOLUME_STALE);
                }
                reference
            } else if let Some(&Some(reference)) = previous.get(position) {
                reference
            } else {
                let reference = ContentRef::new(Uuid::new_v4(), 1).map_err(|_| INVALID_ARGUMENT)?;
                catalog.insert_material(
                    reference,
                    member.resolved(),
                    Origin::Clipboard,
                    stamp,
                    false,
                    true,
                )?;
                reference
            };
            shared.insert(identity, reference);
            let witnesses = match member.material {
                Material::Files(files) => Some(files::witnesses(files)?),
                _ => None,
            };
            versions::add_source(
                db,
                &observation,
                &key(reference.id()),
                stamp,
                &data,
                versions::Source {
                    member: position,
                    rich: member.rich.is_some(),
                    format: if single { None } else { member.rich },
                    witnesses,
                },
            )?;
            outputs.push(reference);
        }
        if catalog.history_latest(entry)? == Some(event) {
            self.project_history(entry, displayed)?;
        }
        Ok(HistoryReceipt {
            entry,
            receipt: catalog.complete(publication, outputs, Some(event))?,
        })
    }
}

impl Catalog<'_> {
    /// A recovered image publication has already verified its media intent.
    /// Resolve the immutable member before recording any event or receipt.
    pub(crate) fn recovered_member(
        &self,
        entry: &str,
        record: &crate::documents::ImageRecord,
    ) -> Result<ContentRef> {
        let id = parse_uuid(entry.as_bytes())?;
        let seal = record.attachments[1].as_deref();
        if record.origin != Origin::Clipboard
            || record.original.is_some()
            || !matches!(record.references.as_slice(),[digest] if digest==&record.digest)
        {
            return Err(VOLUME_STALE);
        }
        if let Some(previous) = self.history_latest(id)? {
            let members = self.history_event(previous)?;
            let [reference] = members.as_slice() else {
                return Err(VOLUME_STALE);
            };
            let revision = self.read_revision(*reference)?.ok_or(VOLUME_STALE)?;
            if revision.origin != Origin::Clipboard
                || revision.rendered.as_ref() != Some(&record.digest)
                || revision.markup.as_deref() != seal
            {
                return Err(VOLUME_STALE);
            }
            return Ok(*reference);
        }
        let reference = ContentRef::new(Uuid::new_v4(), 1).map_err(|_| INVALID_ARGUMENT)?;
        self.insert_material(
            reference,
            Resolved::Image {
                digest: record.digest.clone(),
                seal,
            },
            Origin::Clipboard,
            record.created,
            false,
            true,
        )?;
        Ok(reference)
    }

    pub(crate) fn recover_event(
        &self,
        member: ContentRef,
        record: &crate::documents::ImageRecord,
        event: &crate::documents::ImageEvent,
    ) -> Result<()> {
        let data = parse(&event.body)?;
        if data["action"] != "copy" {
            return Err(VOLUME_STALE);
        }
        let event_id = parse_uuid(event.id.as_bytes())?;
        let existing = self.history_event(event_id)?;
        if existing == [member] {
            return Ok(());
        }
        if !existing.is_empty() || key(event_id) != event.id {
            return Err(VOLUME_STALE);
        }
        versions::add_source(
            self.0,
            &event.id,
            &key(member.id()),
            event.time,
            &data,
            versions::Source::default(),
        )?;
        self.0.run(
            c"INSERT INTO copy_details(event,dimensions,summary,thumbnail) VALUES(?,?,?,?)",
            &[
                Text(&event.id),
                parse(&record.body)?["dimensions"]
                    .as_str()
                    .map_or(Null, Text),
                record.attachments[2].as_deref().map_or(Null, Blob),
                record.attachments[0].as_deref().map_or(Null, Blob),
            ],
        )
    }

    pub fn history_latest(&self, entry: Uuid) -> Result<Option<Uuid>> {
        let mut latest = None;
        self.copy_metadata(&key(entry), None, |id, _| {
            latest = Some(parse_uuid(id)?);
            Ok(())
        })?;
        Ok(latest)
    }
    pub fn history_event(&self, event: Uuid) -> Result<Vec<ContentRef>> {
        let mut members = vec![];
        self.0.query(
            c"SELECT o.item,o.version,o.member FROM occurrences o JOIN events e ON e.id=o.id
           WHERE o.id=? ORDER BY o.member",
            &[Text(&key(event))],
            |row| {
                if row.integer(2) as usize != members.len() {
                    return Err(VOLUME_STALE);
                }
                members.push(reference(row)?);
                Ok(())
            },
        )?;
        Ok(members)
    }
    pub(crate) fn history_matches(
        &self,
        entry: &mut Entry,
        needle: &str,
        category: &str,
        all: bool,
    ) -> Result<usize> {
        // A hit in any member selects the entire copy event. An entry can
        // contain both matching and nonmatching events with identical text.
        let mut outside = 0;
        self.0.query(
            c"SELECT event, max((?2='all' OR (?2='favorites' AND ?4) OR kind=?2)
                AND (length(?3)=0 OR instr(fields,?3)>0 OR instr(provenance,?3)>0))
                FROM history_fields WHERE entry=?1 GROUP BY event, serial ORDER BY serial",
            &[
                Text(&key(Uuid::from_bytes(entry.id))),
                Text(category),
                Blob(needle.as_bytes()),
                Integer(entry.favorite.into()),
            ],
            |row| {
                if row.integer(1) == 0 {
                    if !all {
                        return Ok(());
                    }
                    outside += 1;
                }
                let id = parse_uuid(row.bytes(0)?)?;
                entry.observations.push(HistoryEvent {
                    id,
                    members: self.history_event(id)?,
                });
                Ok(())
            },
        )?;
        Ok(outside)
    }
}

impl Repository {
    pub fn clear_history(
        &self,
        entries: &[Entry],
        verify: impl FnOnce(Catalog<'_>) -> Result<()>,
    ) -> Result<()> {
        let db = &self.db.0;
        db.transaction(||{
            verify(self.catalog())?;
            if db.scalar(c"SELECT EXISTS(SELECT 1 FROM pending_writes) OR EXISTS(SELECT 1 FROM commits WHERE purpose='history' AND state='pending' AND instance=(SELECT value FROM properties WHERE name='instance'))",&[])?!=0{return Err(VOLUME_STALE)}
            let ids=entries.iter().map(|e|e.id).collect::<Vec<_>>();
            let current=self.catalog().clipboard_selection(&ids)?;
            if current.len()!=entries.len(){return Err(VOLUME_STALE)}
            for (mut actual,expected) in current.into_iter().zip(entries){
                actual.observations=expected.observations.clone();
                if actual!=*expected{return Err(VOLUME_STALE)}
            }
            let mut remove=vec![];
            for entry in entries{
                let id=key(Uuid::from_bytes(entry.id));
                let latest = self.catalog().history_latest(Uuid::from_bytes(entry.id))?;
                let previous = entry.observations.iter()
                    .find(|event| Some(event.id) == latest)
                    .and_then(|event| event.members.first()).copied();
                for event in &entry.observations{
                    let event_id=key(event.id);
                    if self.catalog().history_event(event.id)?!=event.members{return Err(VOLUME_STALE)}
                    db.run(c"DELETE FROM occurrences WHERE id=?",&[Text(&event_id)])?;
                    for r in &event.members{
                        let item=key(r.id());
                        if db.scalar(c"SELECT NOT EXISTS(SELECT 1 FROM occurrences WHERE item=?)",&[Text(&item)])?==1{
                           remove.push(item)
                        }
                    }
                    db.run(c"DELETE FROM events WHERE id=? AND item=?",&[Text(&event_id),Text(&id)])?;
                    if db.changes()!=1{return Err(VOLUME_STALE)}
                }
                if self.catalog().history_latest(Uuid::from_bytes(entry.id))?.is_none() || entry.observations.is_empty(){
                    remove.push(id)
                }else{
                    db.run(c"UPDATE ranking SET used=(SELECT max(e.stamp) FROM events e JOIN occurrences o ON o.id=e.id WHERE e.item=?1) WHERE item=?1",&[Text(&id)])?;
                    self.project_history(Uuid::from_bytes(entry.id), previous)?;
                }
            }
            self.delete_records(&remove)?;
            db.run(c"DELETE FROM formats WHERE NOT EXISTS (SELECT 1 FROM events WHERE format_hash=formats.hash)",&[])
        })
    }
}
