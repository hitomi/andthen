//! Reserve immutable inputs separately from computation. For cross-volume
//! work, stage just the approved result bytes and the durable input edges.
use super::*;
use crate::{CANCELLED, live::Live, media::hex};
use andthen_core::content::{FileRef, access::Purpose};
use sha2::{Digest, Sha256};

pub(super) fn file_bytes(files: &[FileRef]) -> Result<Vec<u8>> {
    let paths = files.iter().map(|file| &file.path).collect::<Vec<_>>();
    serde_json::to_vec(&(paths, files::witnesses(files)?)).map_err(|_| INVALID_ARGUMENT)
}
fn decode_files(bytes: &[u8]) -> Result<Vec<FileRef>> {
    let (paths, witnesses): (Vec<Json>, Vec<u8>) =
        serde_json::from_slice(bytes).map_err(|_| VOLUME_STALE)?;
    files::decode(&paths, &witnesses)
}

impl Catalog<'_> {
    pub fn pending_image_digests(&self) -> Result<Vec<String>> {
        let mut digests = vec![];
        self.0.query(c"SELECT kind,body FROM staged_outputs JOIN commits USING(publication)
            WHERE kind IN ('image','rendered') AND state='pending' AND instance=(SELECT value FROM properties WHERE name='instance')",&[],|row|{
            let digest=if row.bytes(0)?==b"image"{string(row,1)?}else{hex(&Sha256::digest(row.bytes(1)?))};
            digests.push(digest);
            Ok(())
        })?;
        Ok(digests)
    }
}

/// Metadata safe for the recovery list. In particular, clipboard source
/// metadata is retained in the job but never exposed as an action name.
pub struct PendingPublication {
    pub key: Uuid,
    pub history: bool,
    pub count: i64,
    pub needs_grant: bool,
    /// Only the original live writer can still possess this source grant.
    pub source_generation: Option<Uuid>,
}

impl Live {
    /// Reproduce a source-bound Content 6 batch in an isolated test catalog.
    /// Current production writers never issue a source generation.
    #[cfg(any(test, feature = "legacy-fixtures"))]
    pub fn simulate_legacy_batch(&self, id: Uuid) -> Result<()> {
        self.write(|catalog| {
            let db = catalog.0;
            let publication = key(id);
            db.transaction(|| {
                catalog.verify_manifest(&publication)?;
                db.run(
                    c"UPDATE publish_jobs SET source_generation=? WHERE publication=?
                      AND source_generation IS NULL AND EXISTS(SELECT 1 FROM commits
                      WHERE publication=publish_jobs.publication AND state='pending')",
                    &[Text(&key(self.generation())), Text(&publication)],
                )?;
                if db.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                let manifest = catalog.manifest(&publication)?;
                db.run(
                    c"UPDATE publish_jobs SET manifest=? WHERE publication=?",
                    &[Blob(&manifest), Text(&publication)],
                )
            })
        })
    }

    pub fn reserve_publication(&self, plan: &Publication<'_>) -> Result<()> {
        self.authorize_batch(plan, false, || true)
    }

    pub fn authorize_batch(
        &self,
        plan: &Publication<'_>,
        retry: bool,
        allowed: impl Fn() -> bool,
    ) -> Result<()> {
        plan.validate()?;
        if plan.grant.purpose() == Purpose::Ai {
            return Err(INVALID_ARGUMENT);
        }
        self.stage_publication(plan, &plan.fingerprint()?, retry, || {
            allowed() && plan.grant.inputs().valid()
        })
        .map(|_| ())
    }
    pub(super) fn stage_publication(
        &self,
        plan: &Publication<'_>,
        hash: &[u8],
        retry: bool,
        allowed: impl Fn() -> bool,
    ) -> Result<Option<Receipt>> {
        self.write(|catalog|{
            self.check()?;
            let db=catalog.0;
            db.transaction(||{
                let publication=key(plan.key);
                if db.scalar(c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=? AND state='committed')",&[Text(&publication)])?==1 {
                    return catalog.reserve(plan.key,"publication",hash,plan.outputs.len())
                }
                if !allowed(){return Err(CANCELLED)}
                if retry {catalog.reauthorize(plan.key,Some(hash))?}
                if let Some(receipt)=catalog.reserve(plan.key,"publication",hash,plan.outputs.len())? {return Ok(Some(receipt))}
                catalog.record_inputs(plan, true)?;
                if plan.staged(){
                    catalog.stage_outputs(plan,&publication)?;
                    if !allowed(){return Err(CANCELLED)}
                }
                Ok(None)
            })
        })
    }
    /// Only active work of this library. Snapshot materials have separate
    /// lifetime and cannot take part in automatic recovery.
    pub fn pending_publications(&self) -> Result<Vec<Uuid>> {
        Ok(self
            .pending_batches()?
            .into_iter()
            .map(|batch| batch.key)
            .collect())
    }
    pub fn pending_batches(&self) -> Result<Vec<PendingPublication>> {
        self.read(|catalog, _| {
            self.check()?;
            let mut batches = Vec::new();
            let mut epoch = None;
            catalog.0.query(
                c"SELECT publication,purpose='history',count,epoch,
                     source_generation IS NOT NULL,source_generation
                  FROM publish_jobs JOIN commits USING(publication)
                  WHERE instance=(SELECT value FROM properties WHERE name='instance')
                    AND state='pending' ORDER BY stamp,publication",
                &[],
                |row| {
                    let current = epoch.get_or_insert_with(|| authority::epoch(catalog.0).ok());
                    batches.push(PendingPublication {
                        key: parse_uuid(row.bytes(0)?)?,
                        history: row.integer(1) != 0,
                        count: row.integer(2),
                        needs_grant: *current != Some(row.integer(3)),
                        source_generation: (row.integer(4) != 0)
                            .then(|| parse_uuid(row.bytes(5)?))
                            .transpose()?,
                    });
                    Ok(())
                },
            )?;
            Ok(batches)
        })
    }

    /// A user grant is valid only for this open library and this staged
    /// batch. Check the live write generation after acquiring the writer.
    pub fn authorize_recovery(
        &self,
        id: Uuid,
        generation: Uuid,
        allowed: impl Fn() -> bool,
    ) -> Result<Receipt> {
        self.write(|catalog| {
            self.check()?;
            catalog.0.transaction(|| {
                if generation != self.generation()
                    || !allowed()
                    || catalog.0.scalar(
                        c"SELECT NOT EXISTS(SELECT 1 FROM publish_jobs WHERE publication=?)",
                        &[Text(&key(id))],
                    )? != 0
                {
                    return Err(VOLUME_STALE);
                }
                catalog.reauthorize(id, None)
            })
        })?;
        self.resume_publication(id, || !allowed())
    }

    pub fn recover_publications(&self) -> Result<Vec<(Uuid, i32)>> {
        let mut issues = vec![];
        for id in self.pending_publications()? {
            if let Err(e) = self.resume_publication(id, || false) {
                issues.push((id, e))
            }
        }
        Ok(issues)
    }

    /// An interrupted source-bound save has no surviving source authorization.
    /// Only a confirmed discard in a later opening of the original catalog
    /// can release that batch. Never reclaim shared volume bytes here.
    pub fn discard_interrupted_save(
        &self,
        id: Uuid,
        generation: Uuid,
        allowed: impl Fn() -> bool,
    ) -> Result<()> {
        self.write(|catalog| {
            self.check()?;
            catalog.0.transaction(|| {
                let publication = key(id);
                if generation != self.generation()
                    || !allowed()
                    || catalog
                        .source_generation(&publication)?
                        .is_none_or(|g| g == generation)
                    || catalog.0.scalar(
                        c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=?
                            AND state='pending' AND purpose IN ('acquisition','publication')
                            AND instance=(SELECT value FROM properties WHERE name='instance'))",
                        &[Text(&publication)],
                    )? != 1
                {
                    return Err(VOLUME_STALE);
                }
                authority::epoch(catalog.0)?;
                catalog.verify_manifest(&publication)?;
                if !allowed() {
                    return Err(CANCELLED);
                }
                catalog.retire(id)
            })
        })
    }

    pub fn resume_publication(&self, id: Uuid, cancelled: impl Fn() -> bool) -> Result<Receipt> {
        let publication = key(id);
        if let Some(receipt) = self.receipt(id)? {
            return Ok(receipt);
        }
        self.publish(|repo|{
            let catalog=repo.catalog();
            if let Some(receipt)=catalog.read_receipt(id)? {return Ok(receipt);}
            let db=catalog.0;
            let job=catalog.job(&publication)?;
            let mut digests=std::collections::HashSet::new();
            for (position,kind) in job.kinds.iter().enumerate(){
                if cancelled(){return Err(CANCELLED)}
                if kind!="rendered" && kind!="image"{ continue }
                let row=catalog.staged(&publication,position)?;
                let digest=if kind=="image" {
                    std::str::from_utf8(&row.body).map_err(|_|VOLUME_STALE)?.to_owned()
                } else {hex(&Sha256::digest(&row.body))};
                if !digests.insert(digest.clone())||repo.original_available(&digest)?{continue}
                if kind=="image" || db.scalar(c"SELECT EXISTS(SELECT 1 FROM locations WHERE digest=?1) OR EXISTS(SELECT 1 FROM operations WHERE digest=?1)", &[Text(&digest)])?!=0 {
                    return Err(crate::media::operations::OFFLINE)
                }
                authority::check(db,&publication)?;
                if cancelled(){return Err(CANCELLED)}
                repo.db.put_image(&repo.root,&row.body,repo.target,job.time)?;
            }
            db.transaction(||{
                if cancelled(){return Err(CANCELLED)}
                let job=catalog.job(&publication)?;
                for digest in digests{
                    if !repo.original_available(&digest)?{return Err(VOLUME_STALE)}
                }
                if db.scalar(c"SELECT purpose='acquisition' FROM commits WHERE publication=?",&[Text(&publication)])?!=0 {
                    let mut source = None;
                    db.query(c"SELECT event,origin,stamp_ms,app,app IS NOT NULL,url,url IS NOT NULL FROM staged_acquisitions WHERE publication=?",&[Text(&publication)],|row| {
                        let origin: Origin = serde_json::from_value(Json::String(string(row,1)?)).map_err(|_|VOLUME_STALE)?;
                        source=Some((origin, parse_uuid(row.bytes(0)?)?, row.integer(2),
                            (row.integer(4)!=0).then(||string(row,3)).transpose()?,
                            (row.integer(6)!=0).then(||string(row,5)).transpose()?));
                        Ok(())
                    })?;
                    let (origin,event,timestamp_ms,app,url)=source.ok_or(VOLUME_STALE)?;
                    let [kind]=job.kinds.as_slice() else {return Err(VOLUME_STALE)};
                    let row=catalog.staged(&publication,0)?;
                    let files;
                    let material=match kind.as_str() {
                        "rendered"=>ingest::Resolved::Image{digest:hex(&Sha256::digest(&row.body)),seal:row.seal.as_deref()},
                        "text"=>ingest::Resolved::Text(std::str::from_utf8(&row.body).map_err(|_|VOLUME_STALE)?),
                        "files"=>{files=decode_files(&row.body)?;ingest::Resolved::Files(&files)},
                        _=>return Err(VOLUME_STALE),
                    };
                    let reference=ContentRef::new(row.id,1).map_err(|_|VOLUME_STALE)?;
                    let receipt=catalog.commit_acquisition(id,Occurrence{id:event,reference,timestamp_ms,app,url},origin,material)?;
                    if cancelled(){return Err(CANCELLED)}
                    return Ok(receipt);
                }
                if db.scalar(c"SELECT purpose='history' FROM commits WHERE publication=?",&[Text(&publication)])?!=0{
                    let rows=job.kinds.iter().enumerate().map(|(index,kind)|{
                        let row=catalog.staged(&publication,index)?;
                        let files=if kind=="files"{decode_files(&row.body)?}else{vec![]};
                        Ok((row,files))
                    }).collect::<Result<Vec<_>>>()?;
                    let members=job.kinds.iter().zip(&rows).map(|(kind,(row,files))|{
                        let (material,rich,markup)=match kind.as_str(){
                            "text"=>(Material::Text(std::str::from_utf8(&row.body).map_err(|_|VOLUME_STALE)?),row.seal.as_deref(),None),
                            "rendered"=>(Material::Image(&row.body),None,row.seal.as_deref()),
                            "files"=>(Material::Files(files),None,None),
                            _=>return Err(VOLUME_STALE)
                        };
                        Ok(HistoryMember{material,rich,markup})
                    }).collect::<Result<Vec<_>>>()?;
                    let saved = repo.commit_history(history::Observation::new(id,job.time),&job.operation,&members)?;
                    if cancelled(){return Err(CANCELLED)}
                    return Ok(saved.receipt)
                }
                let execution=key(job.execution);
                catalog.reserve_execution(job.execution,id,&job.operation,job.definition,job.time,&job.hash)?;
                db.run(c"UPDATE executions SET frame_seconds=(SELECT frame_seconds FROM publish_jobs WHERE publication=?)
                    WHERE id=?",&[Text(&publication),Text(&execution)])?;
                db.run(c"INSERT INTO inputs SELECT ?,position,item,version,occurrence,role,representation,start,end,member,source_position,ocr_revision
                    FROM commit_dependencies WHERE publication=?",&[Text(&execution),Text(&publication)])?;
                let mut outputs=vec![];
                for (position,kind) in job.kinds.iter().enumerate(){
                    let row=catalog.staged(&publication,position)?;
                    let id=row.id;
                    let seal=row.seal.as_deref();
                    let files;
                    // Pixel authority was verified before staging. Only the
                    // dependency scope survives in the sealed manifest.
                    if row.input_position.is_some_and(|i| usize::try_from(i).is_err()) {
                        return Err(VOLUME_STALE);
                    }
                    let output=match kind.as_str(){
                        "text"=>Output::Text{id,text:std::str::from_utf8(&row.body).map_err(|_|VOLUME_STALE)?},
                        "files"=>{files=decode_files(&row.body)?; Output::Files{id,files:&files}},
                        "video"=>{files=decode_files(&row.body)?; Output::Video{id,file:files.first().ok_or(VOLUME_STALE)?}},
                        "rendered"=>Output::Rendered{id,input:None,bytes:&row.body,seal},
                        "image"=>{
                            let digest=std::str::from_utf8(&row.body).map_err(|_|VOLUME_STALE)?;
                            let pixels=repo.original(digest)?.ok_or(VOLUME_STALE)?;
                            outputs.push(catalog.publish_output(&execution,position,row.input_position,&[],Output::Rendered{id,input:None,bytes:&pixels,seal},job.time)?);
                            continue
                        }
                        _=>return Err(VOLUME_STALE)
                    };
                    outputs.push(catalog.publish_output(&execution,position,row.input_position,&[],output,job.time)?);
                }
                if cancelled(){return Err(CANCELLED)}
                catalog.complete(id,outputs,None)
            })
        })
    }
}

struct Job {
    execution: Uuid,
    operation: String,
    definition: u64,
    time: f64,
    hash: Vec<u8>,
    kinds: Vec<String>,
}
struct Staged {
    id: Uuid,
    body: Vec<u8>,
    seal: Option<Vec<u8>>,
    input_position: Option<i64>,
}
impl Catalog<'_> {
    pub(super) fn stage_history(
        &self,
        publication: &str,
        time: f64,
        metadata: &str,
        members: &[HistoryMember<'_>],
        thumbnail: Option<&[u8]>,
    ) -> Result<()> {
        let db = self.0;
        db.run(c"INSERT INTO publish_jobs(publication,execution,operation,definition,stamp,thumbnail) VALUES(?1,?1,?2,'1',?3,?4)
              ON CONFLICT(publication) DO NOTHING",&[Text(publication),Text(metadata),Real(time),thumbnail.map_or(Null,Blob)])?;
        if db.changes() == 0 {
            return Ok(());
        }
        for (index, member) in members.iter().enumerate() {
            let bytes;
            let (kind, body, seal) = match member.material {
                Material::Text(text) => ("text", text.as_bytes(), member.rich),
                Material::Image(pixels) => ("rendered", pixels, member.markup),
                Material::Files(files) => {
                    bytes = file_bytes(files)?;
                    ("files", bytes.as_slice(), None)
                }
            };
            db.run(
                c"INSERT INTO staged_outputs VALUES(?,?,?,?,?,?,NULL)",
                &[
                    Text(publication),
                    Integer(index as i64),
                    Text(&key(Uuid::new_v4())),
                    Text(kind),
                    Blob(body),
                    seal.map_or(Null, Blob),
                ],
            )?;
        }
        let manifest = self.manifest(publication)?;
        db.run(
            c"UPDATE publish_jobs SET manifest=? WHERE publication=?",
            &[Blob(&manifest), Text(publication)],
        )
    }

    fn stage_outputs(&self, plan: &Publication<'_>, publication: &str) -> Result<()> {
        let db = self.0;
        db.run(
            c"INSERT INTO publish_jobs(publication,execution,operation,definition,stamp,frame_seconds)
              VALUES(?,?,?,?,?,?) ON CONFLICT(publication) DO NOTHING",
            &[Text(publication), Text(&key(plan.execution)), Text(plan.operation),
              Text(&plan.definition.to_string()), Real(plan.time), plan.frame_seconds.map_or(Null, Real)],
        )?;
        if db.changes() == 0 {
            return self.require_unbound(publication);
        }
        for (position, &output) in plan.outputs.iter().enumerate() {
            let bytes;
            let (kind, body, seal) = match output {
                Output::Text { text, .. } => ("text", text.as_bytes(), None),
                Output::Rendered {
                    input, bytes, seal, ..
                } if !bytes.is_empty() => {
                    if let Some(source) = input {
                        self.rendered_input(
                            plan.grant.inputs().items(),
                            source.pixel_use(),
                            seal,
                            true,
                        )?;
                    }
                    ("rendered", bytes, seal)
                }
                Output::Image { input, seal, .. } => {
                    bytes = self
                        .rendered_input(plan.grant.inputs().items(), input, seal, false)?
                        .into_bytes();
                    ("image", bytes.as_slice(), seal)
                }
                Output::Files { files, .. } => {
                    bytes = file_bytes(files)?;
                    ("files", bytes.as_slice(), None)
                }
                Output::Video { file, .. } => {
                    bytes = file_bytes(std::slice::from_ref(file))?;
                    ("video", bytes.as_slice(), None)
                }
                _ => return Err(INVALID_ARGUMENT),
            };
            db.run(
                c"INSERT INTO staged_outputs VALUES(?,?,?,?,?,?,?)",
                &[
                    Text(publication),
                    Integer(position as i64),
                    Text(&key(output.id())),
                    Text(kind),
                    Blob(body),
                    seal.map_or(Null, Blob),
                    plan.output_input(position).map_or(Null, Integer),
                ],
            )?;
        }
        let manifest = self.manifest(publication)?;
        db.run(
            c"UPDATE publish_jobs SET manifest=? WHERE publication=?",
            &[Blob(&manifest), Text(publication)],
        )
    }
    pub(super) fn manifest(&self, publication: &str) -> Result<Vec<u8>> {
        let mut hash = Sha256::new();
        for (sql,count) in [
            (c"SELECT event,origin,stamp_ms,app,app IS NULL,url,url IS NULL FROM staged_acquisitions WHERE publication=?",7),
            (c"SELECT publication,execution,operation,definition,quote(stamp),fingerprint,count,purpose,thumbnail,thumbnail IS NULL,quote(frame_seconds),source_generation,source_generation IS NULL FROM publish_jobs JOIN commits USING(publication) WHERE publication=?",13),
            (c"SELECT position,item,version,occurrence,role,representation,start,end,member,source_position,ocr_revision FROM commit_dependencies WHERE publication=? ORDER BY position",11),
            (c"SELECT position,id,kind,body,seal,seal IS NULL,input_position FROM staged_outputs WHERE publication=? ORDER BY position",7)
        ]{
            self.0.query(sql,&[Text(publication)],|row|{
                for column in 0..count{
                    let value=row.bytes(column)?;
                    hash.update((value.len() as u64).to_le_bytes());
                    hash.update(value);
                }
                Ok(())
            })?;
        }
        Ok(hash.finalize().to_vec())
    }
    fn job(&self, publication: &str) -> Result<Job> {
        authority::check(self.0, publication)?;
        self.require_unbound(publication)?;
        self.verified_job(publication)
    }
    // Only discard_interrupted_save may retire a legacy source-bound batch.
    pub(super) fn require_unbound(&self, publication: &str) -> Result<()> {
        if self.source_generation(publication)?.is_some() {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }
    fn source_generation(&self, publication: &str) -> Result<Option<Uuid>> {
        let mut generation = None;
        self.0.query(
            c"SELECT source_generation FROM publish_jobs WHERE publication=? AND source_generation IS NOT NULL",
            &[Text(publication)],
            |row| {
                generation = Some(parse_uuid(row.bytes(0)?)?);
                Ok(())
            },
        )?;
        Ok(generation)
    }
    pub(super) fn verify_manifest(&self, publication: &str) -> Result<()> {
        self.verified_job(publication).map(drop)
    }
    fn verified_job(&self, publication: &str) -> Result<Job> {
        let mut job = None;
        let manifest = self.manifest(publication)?;
        self.0.query(c"SELECT execution,operation,definition,stamp,fingerprint,count,manifest FROM publish_jobs JOIN commits USING(publication) WHERE publication=?", &[Text(publication)], |r|{
            if r.bytes(6)?!=manifest {return Err(VOLUME_STALE)}
            let mut kinds=vec![];
            self.0.query(c"SELECT position,kind FROM staged_outputs WHERE publication=? ORDER BY position",&[Text(publication)],|row|{
                if row.integer(0) as usize!=kinds.len(){return Err(VOLUME_STALE)}
                kinds.push(string(row,1)?);
                Ok(())
            })?;
            if r.integer(5) as usize!=kinds.len(){return Err(VOLUME_STALE)}
            job=Some(Job{execution:parse_uuid(r.bytes(0)?)?,operation:string(r,1)?,definition:string(r,2)?.parse().map_err(|_|VOLUME_STALE)?,time:r.real(3),hash:r.bytes(4)?.to_vec(),kinds});
            Ok(())
        })?;
        job.ok_or(VOLUME_STALE)
    }
    fn staged(&self, publication: &str, position: usize) -> Result<Staged> {
        let mut result = None;
        self.0.query(c"SELECT id,body,seal,seal IS NULL,input_position,input_position IS NOT NULL FROM staged_outputs WHERE publication=? AND position=?", &[Text(publication),Integer(position as i64)],|r|{
            result=Some(Staged{
                id: parse_uuid(r.bytes(0)?)?,
                body: r.bytes(1)?.to_vec(),
                seal: if r.integer(3)==0 {Some(r.bytes(2)?.to_vec())}else{None},
                input_position: (r.integer(5) != 0).then(||r.integer(4)),
            });
            Ok(())
        })?;
        result.ok_or(VOLUME_STALE)
    }
}

/// A restored snapshot owns bytes, never a continuation of the old job.
/// Every new use requires its own authorization and publication key.
#[derive(Debug, PartialEq, Eq)]
pub enum SnapshotMaterial {
    Text(String),
    Rendered {
        bytes: Vec<u8>,
        seal: Option<Vec<u8>>,
    },
    Files(Vec<FileRef>),
    Video(FileRef),
    ImageIntent {
        intent: Vec<u8>,
        layers: Vec<(String, Vec<u8>)>,
    },
}

impl Live {
    pub fn inherited_publications(&self) -> Result<Vec<Uuid>> {
        self.repository(|repo| {
            let mut keys = vec![];
            repo.catalog().0.query(
                c"SELECT publication FROM inherited_images UNION
              SELECT publication FROM publish_jobs JOIN commits USING(publication)
              WHERE instance<>(SELECT value FROM properties WHERE name='instance')",
                &[],
                |r| {
                    keys.push(parse_uuid(r.bytes(0)?)?);
                    Ok(())
                },
            )?;
            Ok(keys)
        })
    }

    pub fn inherited_material(&self, id: Uuid, position: usize) -> Result<SnapshotMaterial> {
        self.repository(|repo| {
            let catalog = repo.catalog();
            let db = catalog.0;
            let publication = key(id);
            catalog.ensure_inherited(&publication)?;
            let mut image = None;
            db.query(
                c"SELECT intent,fingerprint FROM inherited_images WHERE publication=?",
                &[Text(&publication)],
                |r| {
                    let intent = r.bytes(0)?.to_vec();
                    if position != 0 || r.bytes(1)? != &Sha256::digest(&intent)[..] {
                        return Err(VOLUME_STALE);
                    }
                    let mut layers = vec![];
                    db.query(
                        c"SELECT digest,bytes FROM inherited_layers WHERE publication=?",
                        &[Text(&publication)],
                        |row| {
                            let digest = string(row, 0)?;
                            let bytes = row.bytes(1)?.to_vec();
                            if digest != hex(&Sha256::digest(&bytes)) {
                                return Err(VOLUME_STALE);
                            }
                            layers.push((digest, bytes));
                            Ok(())
                        },
                    )?;
                    image = Some(SnapshotMaterial::ImageIntent { intent, layers });
                    Ok(())
                },
            )?;
            if let Some(image) = image {
                return Ok(image);
            }
            let job = catalog.verified_job(&publication)?;
            let row = catalog.staged(&publication, position)?;
            Ok(match job.kinds.get(position).map(String::as_str) {
                Some("text") => {
                    SnapshotMaterial::Text(String::from_utf8(row.body).map_err(|_| VOLUME_STALE)?)
                }
                Some("rendered") => SnapshotMaterial::Rendered {
                    bytes: row.body,
                    seal: row.seal,
                },
                Some("image") => {
                    let digest = std::str::from_utf8(&row.body).map_err(|_| VOLUME_STALE)?;
                    let bytes = repo.original(digest)?.ok_or(VOLUME_STALE)?;
                    SnapshotMaterial::Rendered {
                        bytes,
                        seal: row.seal,
                    }
                }
                Some("files") => SnapshotMaterial::Files(decode_files(&row.body)?),
                Some("video") => {
                    SnapshotMaterial::Video(decode_files(&row.body)?.pop().ok_or(VOLUME_STALE)?)
                }
                _ => return Err(VOLUME_STALE),
            })
        })
    }

    pub fn discard_inherited_publication(&self, id: Uuid) -> Result<()> {
        self.repository(|repo| {
            let catalog = repo.catalog();
            let db = catalog.0;
            let publication = key(id);
            db.transaction(|| {
                authority::epoch(db)?;
                catalog.ensure_inherited(&publication)?;
                let p = &[Text(&publication)];
                db.run(
                    c"UPDATE commits SET state='retired',fingerprint=NULL WHERE publication=?",
                    p,
                )?;
                db.run(c"DELETE FROM inherited_images WHERE publication=?", p)?;
                db.run(c"DELETE FROM publish_jobs WHERE publication=?", p)?;
                db.run(c"DELETE FROM commit_dependencies WHERE publication=?", p)
            })
        })
    }
}

impl Catalog<'_> {
    fn ensure_inherited(&self, publication: &str) -> Result<()> {
        if self.0.scalar(
            c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=?1
            AND instance<>(SELECT value FROM properties WHERE name='instance')
            AND (EXISTS(SELECT 1 FROM inherited_images WHERE publication=?1)
                 OR EXISTS(SELECT 1 FROM publish_jobs WHERE publication=?1)))",
            &[Text(publication)],
        )? != 1
        {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }
}
