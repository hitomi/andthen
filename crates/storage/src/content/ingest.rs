//! Atomic acquisition. Clipboard identity is the only source-specific
//! deduplication rule. All other sources retain their own content identity.
use super::*;
use crate::{CANCELLED, Request, catalog, live::Live};
use andthen_core::content::{
    FileRef,
    access::{Purpose, ReadGrant},
};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub enum Material<'a> {
    Text(&'a str),
    /// Acquire rendered bytes. Storage journals new images before appending.
    Image(&'a [u8]),
    Files(&'a [FileRef]),
}

/// Resource addresses are derived only inside Storage, either by hashing
/// newly acquired bytes or by resolving an authorized input revision.
pub(super) enum Resolved<'a> {
    Text(&'a str),
    Image {
        digest: String,
        seal: Option<&'a [u8]>,
    },
    Files(&'a [FileRef]),
    Video(&'a FileRef),
}

impl Material<'_> {
    pub fn kind(self) -> Kind {
        match self {
            Self::Text(_) => Kind::Text,
            Self::Image(_) => Kind::Image,
            Self::Files(_) => Kind::Files,
        }
    }
}

/// Reuse this exact request after a lost receipt. The event, authorized
/// material and publication key remain frozen together.
///
/// ```compile_fail,E0616
/// use andthen_storage::content::{Ingest, Material};
/// fn replace(request: &mut Ingest) {
///     request.material = Material::Text("other");
/// }
/// ```
///
/// ```compile_fail,E0382
/// use andthen_core::content::{Occurrence, access::ReadGrant};
/// use andthen_storage::content::{Ingest, Material};
/// fn reuse(event: &Occurrence, read: ReadGrant) {
///     let _first = Ingest::new(event.id, event, Material::Text("one"), read);
///     let _next = Ingest::new(event.id, event, Material::Text("other"), read);
/// }
/// ```
pub struct Ingest {
    key: Uuid,
    event: Occurrence,
    material: Frozen,
    grant: ReadGrant,
    requires_source: bool,
}
enum Frozen {
    Text(String),
    Image {
        pixels: std::sync::Arc<[u8]>,
        seal: Option<std::sync::Arc<[u8]>>,
    },
    Files(Vec<FileRef>),
}
impl Ingest {
    pub fn new(key: Uuid, event: &Occurrence, material: Material<'_>, grant: ReadGrant) -> Self {
        let material = match material {
            Material::Text(text) => Frozen::Text(text.to_owned()),
            Material::Image(bytes) => Frozen::Image {
                pixels: bytes.into(),
                seal: None,
            },
            Material::Files(files) => Frozen::Files(files.to_vec()),
        };
        Self {
            key,
            event: event.clone(),
            material,
            grant,
            requires_source: false,
        }
    }
    pub fn image(
        key: Uuid,
        event: Occurrence,
        pixels: std::sync::Arc<[u8]>,
        seal: Option<std::sync::Arc<[u8]>>,
        grant: ReadGrant,
    ) -> Self {
        Self {
            key,
            event,
            material: Frozen::Image { pixels, seal },
            grant,
            requires_source: false,
        }
    }
    /// This batch additionally depends on a revocable live source. Never
    /// persist that grant or infer its validity from the library write epoch.
    pub fn require_source(mut self) -> Self {
        self.requires_source = true;
        self
    }
    pub fn key(&self) -> Uuid {
        self.key
    }
    pub fn event(&self) -> &Occurrence {
        &self.event
    }
    fn material(&self) -> Material<'_> {
        match &self.material {
            Frozen::Text(text) => Material::Text(text),
            Frozen::Image { pixels, .. } => Material::Image(pixels),
            Frozen::Files(files) => Material::Files(files),
        }
    }
    fn fingerprint(&self) -> Result<Vec<u8>> {
        let e = &self.event;
        if self.key.is_nil()
            || e.id.is_nil()
            || e.reference.version() != Some(1)
            || self.grant.purpose() != Purpose::Acquisition
            || self.grant.retention() != Retention::Library
            || !self.grant.accepts(self.material().kind())
        {
            return Err(INVALID_ARGUMENT);
        }
        // HistoryMember owns the seal and cross-volume intent for images.
        if self.grant.origin() == Origin::Clipboard && matches!(self.material(), Material::Image(_))
        {
            return Err(INVALID_ARGUMENT);
        }
        let mut hash = Sha256::new();
        hash.update([u8::from(self.requires_source)]);
        hash.update(
            serde_json::to_vec(&(
                self.grant.origin(),
                e.reference,
                e.timestamp_ms,
                &e.app,
                &e.url,
            ))
            .map_err(|_| INVALID_ARGUMENT)?,
        );
        hash.update(e.id.as_bytes());
        match self.material() {
            Material::Text(text) => {
                hash.update(b"text");
                hash.update(text.as_bytes());
            }
            Material::Image(bytes) => {
                if bytes.is_empty() {
                    return Err(INVALID_ARGUMENT);
                }
                let digest = crate::media::hex(&Sha256::digest(bytes));
                hash.update(b"image");
                hash.update(digest.as_bytes());
                if let Frozen::Image { seal, .. } = &self.material {
                    hash.update([u8::from(seal.is_some())]);
                    hash.update(seal.as_deref().unwrap_or_default());
                }
            }
            Material::Files(files) => {
                hash.update(b"files");
                hash.update(files::witnesses(files)?);
                for file in files {
                    let path = file.path.to_str().ok_or(INVALID_ARGUMENT)?;
                    hash.update((path.len() as u64).to_le_bytes());
                    hash.update(path.as_bytes());
                }
            }
        };
        Ok(hash.finalize().to_vec())
    }
}

impl Live {
    pub fn ingest_content(&self, plan: &Ingest, cancelled: impl Fn() -> bool) -> Result<Receipt> {
        let fingerprint = plan.fingerprint()?;
        if plan.grant.origin() != Origin::Clipboard {
            let source_generation = plan.requires_source.then(|| self.generation());
            let receipt = self.write(|catalog| {
                catalog.0.transaction(|| {
                    if let Some(receipt) =
                        catalog.reserve(plan.key, "acquisition", &fingerprint, 1)?
                    {
                        return Ok(Some(receipt));
                    }
                    if cancelled() {
                        return Err(CANCELLED);
                    }
                    catalog.stage_acquisition(plan, source_generation)?;
                    if cancelled() {
                        return Err(CANCELLED);
                    }
                    Ok(None)
                })
            })?;
            return match receipt {
                Some(receipt) => Ok(receipt),
                None => self.resume_staged(plan.key, source_generation, cancelled),
            };
        }
        self.publish_if_changed(false, |repo| {
            let db = repo.catalog();
            let receipt = db.0.transaction(|| {
                if let Some(receipt) = db.reserve(plan.key, "acquisition", &fingerprint, 1)? {
                    return Ok(receipt);
                }
                if cancelled() {
                    return Err(CANCELLED);
                }
                let receipt = repo.commit_observation(plan.key, &plan.event, plan.material())?;
                if cancelled() {
                    return Err(CANCELLED);
                }
                Ok(receipt)
            })?;
            let changed = !receipt.replayed;
            Ok((receipt, changed))
        })
    }
}

impl Catalog<'_> {
    fn stage_acquisition(&self, plan: &Ingest, source_generation: Option<Uuid>) -> Result<()> {
        let db = self.0;
        let publication = key(plan.key);
        let e = &plan.event;
        let owner = source_generation.map(key);
        db.run(
            c"INSERT INTO publish_jobs(publication,execution,operation,definition,stamp,source_generation)
                 VALUES(?1,?1,'acquisition','1',?2,?3) ON CONFLICT(publication) DO NOTHING",
            &[Text(&publication), Real(e.timestamp_ms as f64 / 1000.), owner.as_deref().map_or(Null, Text)],
        )?;
        if db.changes() == 0 {
            return self.verify_manifest(&publication);
        }
        db.run(c"INSERT INTO staged_acquisitions(publication,event,origin,stamp_ms,app,url) VALUES(?,?,?,?,?,?)",
            &[Text(&publication),Text(&key(e.id)),Text(&code(json!(plan.grant.origin()))?),Integer(e.timestamp_ms),
                e.app.as_deref().map_or(Null, Text),e.url.as_deref().map_or(Null, Text)])?;
        let encoded;
        let (kind, body, seal) = match &plan.material {
            Frozen::Text(text) => ("text", text.as_bytes(), None),
            Frozen::Image { pixels, seal } => ("rendered", pixels.as_ref(), seal.as_deref()),
            Frozen::Files(files) => {
                encoded = staged::file_bytes(files)?;
                ("files", encoded.as_slice(), None)
            }
        };
        db.run(c"INSERT INTO staged_outputs(publication,position,id,kind,body,seal) VALUES(?,0,?,?,?,?)",
            &[Text(&publication), Text(&key(e.reference.id())), Text(kind), Blob(body), seal.map_or(Null,Blob)])?;
        db.run(
            c"UPDATE publish_jobs SET manifest=? WHERE publication=?",
            &[Blob(&self.manifest(&publication)?), Text(&publication)],
        )
    }
    pub(super) fn commit_acquisition(
        &self,
        publication: Uuid,
        event: Occurrence,
        origin: Origin,
        material: Resolved<'_>,
    ) -> Result<Receipt> {
        let db = self.0;
        let witnesses = match &material {
            Resolved::Files(files) => Some(files::witnesses(files)?),
            _ => None,
        };
        let observation = key(event.id);
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM occurrences WHERE id=?)",
            &[Text(&observation)],
        )? != 0
        {
            return Err(VOLUME_STALE);
        }
        let time = event.timestamp_ms as f64 / 1000.;
        let reference = event.reference;
        self.create_content(reference, material, origin, time, false)?;
        let id = key(reference.id());
        let mut metadata = json!({});
        if let Some(app) = &event.app {
            metadata["app"] = json!(app);
        }
        if let Some(url) = &event.url {
            metadata["url"] = json!(url);
        }
        versions::add_source(
            db,
            &observation,
            &id,
            time,
            &metadata,
            versions::Source {
                witnesses,
                ..Default::default()
            },
        )?;
        self.complete(publication, vec![reference], Some(event.id))
    }

    /// Shared creation for acquisitions and execution results. Material and
    /// origin determine the version; the card is only a display projection.
    pub(super) fn create_content(
        &self,
        reference: ContentRef,
        material: Resolved<'_>,
        origin: Origin,
        time: f64,
        note: bool,
    ) -> Result<()> {
        self.insert_material(reference, material, origin, time, note, false)
    }

    pub(super) fn insert_material(
        &self,
        reference: ContentRef,
        material: Resolved<'_>,
        origin: Origin,
        time: f64,
        note: bool,
        member: bool,
    ) -> Result<()> {
        let db = self.0;
        let id = key(reference.id());
        if db.scalar(c"SELECT EXISTS(SELECT 1 FROM records WHERE id=?1) OR EXISTS(SELECT 1 FROM pending_writes WHERE id=?1)", &[Text(&id)])?!=0 {
            return Err(VOLUME_STALE)
        }
        let (kind, value) = match &material {
            Resolved::Text(text) => (Kind::Text, json!(text)),
            Resolved::Image { digest, .. } => (
                Kind::Image,
                json!({"imageID":digest,"originalID":null,"attachments":[]}),
            ),
            Resolved::Video(file) => {
                let handle = open_reviewed(file).map_err(|_| VOLUME_STALE)?;
                let metadata = handle.metadata().map_err(crate::media::files::io_code)?;
                let modified = metadata
                    .modified()
                    .map_err(crate::media::files::io_code)?
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| VOLUME_STALE)?;
                (
                    Kind::Video,
                    json!({"filePaths":[file.path],"movieStamp":{
                   "object":{"volume":file.identity.0,"low":file.identity.1,"high":0},
                   "length":metadata.len(),"modified":[modified.as_secs(),modified.subsec_nanos()]}}),
                )
            }
            Resolved::Files(files) => {
                if files.is_empty() {
                    return Err(INVALID_ARGUMENT);
                }
                let paths = files
                    .iter()
                    .map(|f| f.path.to_str().ok_or(INVALID_ARGUMENT))
                    .collect::<Result<Vec<_>>>()?;
                (Kind::Files, json!({"filePaths":paths}))
            }
        };
        let text = match &material {
            Resolved::Text(text) => *text,
            _ => "",
        };
        let title = if origin == Origin::Clipboard {
            ""
        } else {
            title(text)
        };
        let category = if member {
            "member"
        } else if note {
            "note"
        } else {
            "content"
        };
        let stamp = time - 978_307_200.;
        let mut card = json!({
            "id":id,"kind":category,"title":title,"text":text,"created":stamp,"lastUsed":stamp,
            "tags":[],"comment":"","favorite":false,"events":[],"version":1,
            "filePaths":[],"attachments":[],"searchTerms":[],"origin":origin,"materialKind":kind
        });
        if let Some(paths) = value.get("filePaths") {
            card["filePaths"] = paths.clone();
        }
        if let Some(stamp) = value.get("movieStamp") {
            card["movieStamp"] = stamp.clone();
            card["text"] = value["filePaths"][0].clone();
        }
        if let Some(image) = value.get("imageID") {
            card["imageID"] = image.clone();
        }
        let body = serde_json::to_vec(&card).map_err(|_| INVALID_ARGUMENT)?;
        db.run(
            c"INSERT INTO records(id,kind,created,body) VALUES(?,?,?,?)",
            &[Text(&id), Text(category), Real(time), Blob(&body)],
        )?;
        db.run(
            c"INSERT INTO ranking(item,used) VALUES(?,?)",
            &[Text(&id), Real(time)],
        )?;
        if let Resolved::Image {
            seal: Some(bytes), ..
        } = &material
        {
            db.run(
                c"INSERT INTO attachments(item,slot,bytes) VALUES(?,1,?)",
                &[Text(&id), Blob(bytes)],
            )?;
            if db.changes() != 1 {
                return Err(VOLUME_STALE);
            }
        }
        versions::Snapshot {
            kind,
            origin,
            version: 1,
            material: value,
            title,
        }
        .append(db, &id, note)?;
        if let Resolved::Image { digest, .. } = &material {
            catalog::references(db, &[Text(&id), Text(digest)], &Request::silent())?;
        }
        if origin == Origin::Operation
            && let Resolved::Files(files) = material
        {
            let event = key(Uuid::new_v4());
            versions::add_source(
                db,
                &event,
                &id,
                time,
                &json!({}),
                versions::Source {
                    witnesses: Some(files::witnesses(files)?),
                    ..Default::default()
                },
            )?;
        }
        let rowid = db.scalar(c"SELECT rowid FROM records WHERE id=?", &[Text(&id)])?;
        catalog::index_body(db, rowid, &body)
    }
}

impl Catalog<'_> {
    pub fn create_note(&self, id: &str, created: f64, text: &str) -> Result<()> {
        let reference =
            ContentRef::new(parse_uuid(id.as_bytes())?, 1).map_err(|_| INVALID_ARGUMENT)?;
        if key(reference.id()) != id || !created.is_finite() {
            return Err(INVALID_ARGUMENT);
        }
        self.0.transaction(|| {
            self.create_content(
                reference,
                Resolved::Text(text),
                Origin::Authored,
                created,
                true,
            )?;
            versions::add_source(
                self.0,
                &key(Uuid::new_v4()),
                id,
                created,
                &json!({}),
                versions::Source::default(),
            )?;
            self.finish_record(id, text.as_bytes())
        })
    }
}
