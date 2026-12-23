use super::{ingest::Resolved, *};
use crate::{CANCELLED, live::Live};
use andthen_core::content::{
    FileRef, Permission, Selected,
    access::{Grant, Purpose},
};
use sha2::{Digest, Sha256};

pub struct Publication<'a> {
    pub key: Uuid,
    pub execution: Uuid,
    pub operation: &'a str,
    pub definition: u64,
    /// Actual decoded time of the single source frame, in seconds.
    pub frame_seconds: Option<f64>,
    pub grant: Grant,
    pub outputs: &'a [Output<'a>],
    /// Unix seconds frozen when the result became ready.
    pub time: f64,
}

/// Both variants verify pixels and the projected seal against the same use.
/// The transform may also depend on other operands (e.g. crop coordinates).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TransformSource {
    Single(usize),
    AllInputs(usize),
}
impl TransformSource {
    pub fn pixel_use(self) -> usize {
        match self {
            Self::Single(index) | Self::AllInputs(index) => index,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Output<'a> {
    Text {
        id: Uuid,
        text: &'a str,
    },
    Note {
        id: Uuid,
        text: &'a str,
    },
    Rendered {
        id: Uuid,
        /// None for newly generated pixels and independent session saves.
        input: Option<TransformSource>,
        bytes: &'a [u8],
        seal: Option<&'a [u8]>,
    },
    Files {
        id: Uuid,
        files: &'a [FileRef],
    },
    Video {
        id: Uuid,
        file: &'a FileRef,
    },
    /// Only the authorized rendered input at this position may be reused.
    /// A present seal is the projection of its exact version's markup. An
    /// empty projection means that no regions require exclusion.
    Image {
        id: Uuid,
        input: usize,
        seal: Option<&'a [u8]>,
    },
}
impl Output<'_> {
    pub(super) fn id(self) -> Uuid {
        match self {
            Self::Text { id, .. }
            | Self::Image { id, .. }
            | Self::Note { id, .. }
            | Self::Rendered { id, .. }
            | Self::Files { id, .. }
            | Self::Video { id, .. } => id,
        }
    }
}
impl Publication<'_> {
    pub(super) fn requires_source(&self) -> bool {
        // Private uses have no persistent edges, but their live save grants
        // still constrain the entire batch, including public siblings.
        self.grant
            .inputs()
            .items()
            .iter()
            .any(|item| item.requires_grant(Permission::Save))
    }

    pub(super) fn staged(&self) -> bool {
        self.outputs
            .iter()
            .any(|o| matches!(o, Output::Rendered { .. }))
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self.key.is_nil()
            || self.execution.is_nil()
            || self.definition == 0
            || !self.time.is_finite()
            || self.operation.trim().is_empty()
            || self.grant.retention() != Retention::Library
            || self.frame_seconds.is_some_and(|time| {
                !time.is_finite()
                    || time < 0.
                    || self.grant.purpose() != Purpose::Derived
                    || !matches!(self.outputs, [Output::Rendered { .. }])
                    || self.grant.inputs().single().is_none_or(|source| {
                        source.representation() != Representation::Video
                            || source.retention() != Retention::Library
                    })
            })
        {
            return Err(INVALID_ARGUMENT);
        }
        let allowed = match self.grant.purpose() {
            Purpose::Derived => self.outputs.iter().all(|o| match o {
                Output::Note { .. } => false,
                Output::Rendered {
                    input: Some(source),
                    ..
                } => self
                    .grant
                    .inputs()
                    .items()
                    .get(source.pixel_use())
                    .is_some_and(|item| {
                        item.representation() == Representation::RenderedImage
                            && item.reference().version().is_some()
                    }),
                _ => true,
            }),
            Purpose::SaveSelected => {
                self.outputs.len() == self.grant.inputs().items().len()
                    && self
                        .outputs
                        .iter()
                        .zip(self.grant.inputs().items())
                        .enumerate()
                        .all(|(index, (output, item))| match output {
                            Output::Text { text, .. } => item.text() == Some(*text),
                            Output::Rendered {
                                bytes, seal, input, ..
                            } => {
                                input.is_none_or(|source| source == TransformSource::Single(index))
                                    && item.session_image().is_some_and(|image| {
                                        image.pixels.as_ref() == *bytes
                                            && image.markup.as_deref() == *seal
                                    })
                            }
                            Output::Image { input, .. } => {
                                *input == index && item.reference().version().is_some()
                            }
                            Output::Files { files, .. } => item.files() == Some(*files),
                            Output::Video { file, .. } => {
                                item.files() == Some(std::slice::from_ref(*file))
                            }
                            Output::Note { .. } => false,
                        })
            }
            Purpose::SaveNote => matches!(self.outputs, [Output::Note {text,..}]
               if self.grant.inputs().single().and_then(Selected::text) == Some(*text)),
            // AI begins with an authorized request. Its reply is committed
            // only by the transaction finishing the corresponding turn.
            Purpose::Ai => self.outputs.is_empty(),
            Purpose::Acquisition | Purpose::Trial => false,
        };
        allowed.then_some(()).ok_or(INVALID_ARGUMENT)
    }
    /// Include order, boundaries and exact bytes. Never persist an identifier,
    /// digest or length of any input which is private to this session.
    pub(crate) fn fingerprint(&self) -> Result<Vec<u8>> {
        let mut hash = Sha256::new();
        hash.update(self.execution.as_bytes());
        hash.update([match self.grant.purpose() {
            Purpose::Derived => 1,
            Purpose::SaveSelected => 4,
            Purpose::SaveNote => 2,
            Purpose::Ai => 3,
            Purpose::Acquisition | Purpose::Trial => return Err(INVALID_ARGUMENT),
        }]);
        hash.update(self.definition.to_le_bytes());
        hash.update(self.time.to_le_bytes());
        hash.update([u8::from(self.frame_seconds.is_some())]);
        if let Some(time) = self.frame_seconds {
            hash.update(time.to_le_bytes());
        }
        hash.update((self.operation.len() as u64).to_le_bytes());
        hash.update(self.operation.as_bytes());
        if self.staged() {
            hash.update([u8::from(self.requires_source())]);
        }
        for (position, item) in self.persistent_inputs() {
            let parts = (
                position,
                self.grant.inputs().source_position(position),
                item.reference(),
                item.event(),
                item.member(),
                item.role(),
                item.representation(),
                item.range(),
                used_ocr_revision(item),
            );
            hash.update(serde_json::to_vec(&parts).map_err(|_| INVALID_ARGUMENT)?);
        }
        for output in self.outputs {
            hash.update(output.id().as_bytes());
            let bytes = match *output {
                Output::Text { text, .. } => {
                    hash.update(b"text");
                    text.as_bytes()
                }
                Output::Note { text, .. } => {
                    hash.update(b"note");
                    text.as_bytes()
                }
                Output::Rendered {
                    bytes, seal, input, ..
                } => {
                    hash.update(b"pixels");
                    // Keep the original independent and single-use fingerprints.
                    hash.update([match input {
                        None => 0,
                        Some(TransformSource::Single(_)) => 1,
                        Some(TransformSource::AllInputs(_)) => 2,
                    }]);
                    if let Some(source) = input {
                        hash.update((source.pixel_use() as u64).to_le_bytes());
                    }
                    hash.update(Sha256::digest(bytes));
                    hash.update([u8::from(seal.is_some())]);
                    seal.unwrap_or_default()
                }
                Output::Files { files, .. } => {
                    hash.update(b"files");
                    hash.update(staged::file_bytes(files)?);
                    &[][..]
                }
                Output::Video { file, .. } => {
                    hash.update(b"video");
                    hash.update(staged::file_bytes(std::slice::from_ref(file))?);
                    &[][..]
                }
                Output::Image { input, seal, .. } => {
                    hash.update(b"image");
                    hash.update((input as u64).to_le_bytes());
                    hash.update([u8::from(seal.is_some())]);
                    seal.unwrap_or_default()
                }
            };
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        Ok(hash.finalize().to_vec())
    }
    /// A save copies its corresponding use. Reusing rendered pixels also
    /// names one distinct use, while a general transformation uses the set.
    pub(super) fn output_input(&self, position: usize) -> Option<i64> {
        match self.outputs[position] {
            Output::Image { input, .. }
            | Output::Rendered {
                input: Some(TransformSource::Single(input)),
                ..
            } => Some(input as i64),
            _ if self.grant.purpose() == Purpose::SaveSelected => Some(position as i64),
            _ => None,
        }
    }
    pub(super) fn persistent_inputs(&self) -> impl Iterator<Item = (usize, &Selected)> {
        self.grant
            .inputs()
            .items()
            .iter()
            .enumerate()
            .filter(|(_, item)| item.retention() == Retention::Library)
    }
}

impl Live {
    pub fn publish_content(
        &self,
        publication: &Publication<'_>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Receipt> {
        publication.validate()?;
        if publication.grant.purpose() == Purpose::Ai {
            return Err(INVALID_ARGUMENT);
        }
        let fingerprint = publication.fingerprint()?;
        let cancelled = || cancelled() || !publication.grant.inputs().allows(Permission::Save);
        if publication.staged() {
            if let Some(receipt) =
                self.stage_publication(publication, &fingerprint, false, || !cancelled())?
            {
                return Ok(receipt);
            }
            let owner = publication.requires_source().then(|| self.generation());
            return self.resume_staged(publication.key, owner, cancelled);
        }
        let images = publication
            .outputs
            .iter()
            .any(|o| matches!(o, Output::Image { .. }));
        self.apply_material_change(images, |catalog| {
            let reply = catalog
                .0
                .transaction(|| catalog.publish_outputs(publication, &fingerprint, &cancelled))?;
            let changed = !reply.replayed;
            Ok((reply, changed))
        })
    }
}

impl Catalog<'_> {
    pub fn frame_seconds(&self, output: ContentRef) -> Result<Option<f64>> {
        let mut seconds = None;
        self.0.query(
            c"SELECT x.frame_seconds FROM outputs o JOIN executions x ON x.id=o.execution
             WHERE o.item=? AND o.version=? AND x.frame_seconds IS NOT NULL",
            &[
                Text(&key(output.id())),
                Integer(output.version().ok_or(INVALID_ARGUMENT)? as i64),
            ],
            |row| {
                seconds = Some(row.real(0));
                Ok(())
            },
        )?;
        Ok(seconds)
    }
    pub fn validate_input(&self, item: &Selected) -> Result<()> {
        self.validate_material(item, false)
    }
    /// Admission froze this OCR revision. A recognition refresh alone
    /// does not revoke the version, its original seal or its event.
    pub fn validate_frozen_input(&self, item: &Selected) -> Result<()> {
        self.validate_material(item, true)
    }
    fn validate_material(&self, item: &Selected, frozen: bool) -> Result<()> {
        let reference = item.reference();
        let actual = self.read_revision(reference)?.ok_or(VOLUME_STALE)?;
        if actual.origin != item.origin()
            || (actual.origin == Origin::Clipboard && item.event().is_none())
        {
            return Err(VOLUME_STALE);
        }
        if let Some(event) = item.occurrence()
            && self
                .member(reference, event.id, item.member().ok_or(VOLUME_STALE)?)?
                .as_ref()
                .is_none_or(|actual| !item.matches_occurrence(actual))
        {
            return Err(VOLUME_STALE);
        }
        let valid = match (actual.kind, item.representation()) {
            (Kind::Text, Representation::PlainText | Representation::RichText)
            | (Kind::Files, Representation::FilePaths) => {
                let text = if actual.kind == Kind::Files {
                    actual.files.join("\n")
                } else {
                    actual.text.ok_or(VOLUME_STALE)?
                };
                let raw = match item.range() {
                    Some(range) => text.get(range).ok_or(VOLUME_STALE)?,
                    None => &text,
                };
                if let Some(rich) = item.rich() {
                    let event = item.event().ok_or(VOLUME_STALE)?;
                    if self
                        .rich_text(reference, event, item.member().ok_or(VOLUME_STALE)?)?
                        .as_deref()
                        != Some(rich)
                    {
                        return Err(VOLUME_STALE);
                    }
                }
                Some(raw) == item.text()
            }
            (Kind::Image, Representation::OcrText) => {
                let digest = actual.rendered.as_deref().ok_or(VOLUME_STALE)?;
                if frozen {
                    item.matches_ocr(digest, actual.markup.as_deref())
                } else {
                    let text = actual.ocr.as_deref().ok_or(VOLUME_STALE)?;
                    let allowed = match item.range() {
                        Some(range) => text.get(range).ok_or(VOLUME_STALE)?,
                        None => text,
                    };
                    item.text() == Some(allowed)
                        && item.ocr_revision()
                            == Some(andthen_core::content::ocr_revision(
                                reference,
                                digest,
                                text,
                                actual.markup.as_deref(),
                            ))
                }
            }
            (Kind::Image, Representation::RenderedImage) => item
                .asset()
                .is_some_and(|a| Some(&a.digest) == actual.rendered.as_ref()),
            (Kind::Files, Representation::Files | Representation::Video) => {
                let frozen = self.file_refs(reference, item.event(), item.member())?;
                if item.representation() == Representation::Video
                    && !matches!(frozen.as_slice(), [file] if file.revision.is_some())
                {
                    return Err(VOLUME_STALE);
                }
                item.files().is_some_and(|files| {
                    files
                        .iter()
                        .map(|f| (&f.path, f.identity, f.revision))
                        .eq(frozen.iter().map(|f| (&f.path, f.identity, f.revision)))
                })
            }
            (Kind::Video, Representation::Video) => {
                let stamp = parse(actual.movie_stamp.as_deref().ok_or(VOLUME_STALE)?)?;
                let object = &stamp["object"];
                let expected = (
                    object["volume"].as_u64().ok_or(VOLUME_STALE)?,
                    object["low"].as_u64().ok_or(VOLUME_STALE)?,
                );
                let revision = andthen_core::content::FileRevision {
                    length: stamp["length"].as_i64().ok_or(VOLUME_STALE)?,
                    modified: (
                        stamp["modified"][0].as_i64().ok_or(VOLUME_STALE)?,
                        stamp["modified"][1].as_i64().ok_or(VOLUME_STALE)?,
                    ),
                };
                object["high"].as_u64() == Some(0)
                    && expected != (0, 0)
                    && matches!((item.files(),actual.files.as_slice()), (Some([file]),[path])
                    if file.identity==expected && file.revision==Some(revision) && file.path.to_str()==Some(path.as_str()))
            }
            _ => false,
        };
        if !valid {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    pub(crate) fn start_execution(&self, plan: &Publication<'_>, fingerprint: &[u8]) -> Result<()> {
        self.reserve_execution(
            plan.execution,
            plan.key,
            plan.operation,
            plan.definition,
            plan.time,
            fingerprint,
        )?;
        self.record_inputs(plan, false)
    }

    // Use the same validation and ordered fields both before a cross-volume
    // write and inside a single writer transaction.
    pub(super) fn record_inputs(&self, plan: &Publication<'_>, staged: bool) -> Result<()> {
        let (owner, sql) = if staged {
            (key(plan.key), c"INSERT INTO commit_dependencies(publication,position,item,version,occurrence,role,representation,start,end,member,source_position,ocr_revision)
              VALUES(?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(publication,position) DO NOTHING")
        } else {
            (key(plan.execution), c"INSERT INTO inputs(execution,position,item,version,occurrence,role,representation,start,end,member,source_position,ocr_revision)
              VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")
        };
        for (position, item) in plan.grant.inputs().items().iter().enumerate() {
            if item.reference().version().is_some() {
                self.validate_frozen_input(item)?;
            }
            if item.retention() != Retention::Library {
                continue;
            }
            let source = plan.grant.inputs().source_position(position);
            let range = item.range();
            let event = item.event().map(key);
            let r = item.reference();
            let revision = used_ocr_revision(item);
            self.0.run(
                sql,
                &[
                    Text(&owner),
                    Integer(position as i64),
                    Text(&key(r.id())),
                    Integer(r.version().ok_or(INVALID_ARGUMENT)? as i64),
                    event.as_deref().map_or(Null, Text),
                    Text(&code(json!(item.role()))?),
                    Text(&code(json!(item.representation()))?),
                    range.as_ref().map_or(Null, |r| Integer(r.start as i64)),
                    range.map_or(Null, |r| Integer(r.end as i64)),
                    item.member().map_or(Null, |m| Integer(m as i64)),
                    Integer(source.try_into().map_err(|_| INVALID_ARGUMENT)?),
                    revision.as_ref().map_or(Null, |r| Blob(r)),
                ],
            )?;
            if !staged && self.0.changes() != 1 {
                return Err(VOLUME_STALE);
            }
        }
        Ok(())
    }

    pub(crate) fn reserve_execution(
        &self,
        execution: Uuid,
        publication: Uuid,
        operation: &str,
        definition: u64,
        time: f64,
        fingerprint: &[u8],
    ) -> Result<()> {
        if execution.is_nil()
            || publication.is_nil()
            || operation.trim().is_empty()
            || definition == 0
            || !time.is_finite()
        {
            return Err(INVALID_ARGUMENT);
        }
        self.0.run(
            c"INSERT INTO executions(id,publication,operation,definition,created,receipt)
          VALUES(?1,?2,?3,?4,?5,?6)
          ON CONFLICT DO NOTHING",
            &[
                Text(&key(execution)),
                Text(&key(publication)),
                Text(operation),
                Text(&definition.to_string()),
                Real(time),
                Blob(fingerprint),
            ],
        )?;
        if self.0.changes() != 1 {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    /// The same writer transaction has already verified the ordered inputs
    /// and their events. Resolve the digest from the pinned version. Never
    /// accept an arbitrary resource address or copy the editing document.
    pub(super) fn rendered_input(
        &self,
        inputs: &[Selected],
        input: usize,
        seal: Option<&[u8]>,
        transformed: bool,
    ) -> Result<String> {
        let selected = inputs.get(input).ok_or(INVALID_ARGUMENT)?;
        if selected.representation() != Representation::RenderedImage
            || selected.reference().version().is_none()
        {
            return Err(INVALID_ARGUMENT);
        }
        let source = self
            .read_revision(selected.reference())?
            .ok_or(VOLUME_STALE)?;
        let rendered = source.rendered.ok_or(VOLUME_STALE)?;
        if source.kind != Kind::Image || selected.asset().is_none_or(|a| a.digest != rendered) {
            return Err(VOLUME_STALE);
        }
        if (source.markup.is_some() || !transformed) && source.markup.is_some() != seal.is_some() {
            return Err(INVALID_ARGUMENT);
        }
        Ok(rendered)
    }

    pub(crate) fn publish_output(
        &self,
        execution: &str,
        position: usize,
        input_position: Option<i64>,
        inputs: &[Selected],
        output: Output<'_>,
        time: f64,
    ) -> Result<ContentRef> {
        let db = self.0;
        let uuid = output.id();
        let reference = ContentRef::new(uuid, 1).map_err(|_| INVALID_ARGUMENT)?;
        let id = key(uuid);
        let material = match output {
            Output::Text { text, .. } | Output::Note { text, .. } => Resolved::Text(text),
            Output::Rendered { bytes, seal, .. } => Resolved::Image {
                digest: crate::media::hex(&Sha256::digest(bytes)),
                seal: seal.filter(|bytes| !bytes.is_empty()),
            },
            Output::Files { files, .. } => {
                for file in files {
                    let current = freeze_file(file.path.clone());
                    if file.identity == (0, 0)
                        || current.identity != file.identity
                        || current.revision != file.revision
                    {
                        return Err(VOLUME_STALE);
                    }
                }
                Resolved::Files(files)
            }
            Output::Video { file, .. } => Resolved::Video(file),
            Output::Image { input, seal, .. } => Resolved::Image {
                digest: self.rendered_input(inputs, input, seal, false)?,
                seal: seal.filter(|bytes| !bytes.is_empty()),
            },
        };
        self.create_content(
            reference,
            material,
            Origin::Operation,
            time,
            matches!(output, Output::Note { .. }),
        )?;
        db.run(
            c"INSERT INTO outputs(execution,position,item,version,input_position) VALUES(?,?,?,1,?)",
            &[Text(execution), Integer(position as i64), Text(&id),input_position.map_or(Null,Integer)],
        )?;
        if db.changes() != 1 {
            return Err(VOLUME_STALE);
        }
        Ok(reference)
    }

    fn publish_outputs(
        &self,
        plan: &Publication<'_>,
        fingerprint: &[u8],
        cancelled: &impl Fn() -> bool,
    ) -> Result<Receipt> {
        let execution = key(plan.execution);
        if let Some(receipt) =
            self.reserve(plan.key, "publication", fingerprint, plan.outputs.len())?
        {
            for (_, item) in plan.persistent_inputs() {
                self.validate_frozen_input(item)?;
            }
            return Ok(receipt);
        }
        if cancelled() {
            return Err(CANCELLED);
        }
        self.start_execution(plan, fingerprint)?;
        let mut outputs = Vec::with_capacity(plan.outputs.len());
        for (position, output) in plan.outputs.iter().enumerate() {
            if cancelled() {
                return Err(CANCELLED);
            }
            let reference = self.publish_output(
                &execution,
                position,
                plan.output_input(position),
                plan.grant.inputs().items(),
                *output,
                plan.time,
            )?;
            outputs.push(reference);
        }
        if cancelled() {
            return Err(CANCELLED);
        }
        self.complete(plan.key, outputs, None)
    }
}
