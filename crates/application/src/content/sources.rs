//! Device reads and library queries happen off the main loop. Their results
//! are scoped to the workspace that authorized the read.
mod file;
pub(crate) mod imports;
use super::*;

use access::{Access, Intent, Permit, Policy};
use andthen_storage::content::{Hit, Ingest, Query, Target, recheck_file};
use std::ops::Range;

#[derive(Clone)]
pub struct Reader {
    pub(crate) live: Arc<Live>,
    pub(crate) scope: Uuid,
    pub(crate) content: Content,
    active: Arc<AtomicBool>,
    writes: WriteAccess,
    pub(crate) accepting: Arc<AtomicUsize>,
    closing: Arc<AtomicBool>,
}
#[derive(Debug)]
struct SourceRights {
    event: Uuid,
    active: Vec<Arc<AtomicBool>>,
    uses: Vec<(Permission, Arc<AtomicBool>)>,
}
impl SourceRights {
    fn active(&self) -> bool {
        self.active.iter().all(|flag| flag.load(Ordering::Acquire))
    }
    fn writable(&self) -> bool {
        self.active()
            && self
                .uses
                .iter()
                .all(|(purpose, flag)| *purpose != Permission::Save || flag.load(Ordering::Acquire))
    }
}
pub struct Acquisition {
    reader: Reader,
    permit: Option<Permit>,
    event: Uuid,
    writes: WriteSnapshot,
    rights: Option<Arc<SourceRights>>,
    origin: Origin,
}

/// A search hit is scoped to the reader that observed it. Its highlight
/// never implicitly limits or expands the user's next selection.
#[derive(Clone, Debug)]
pub struct SearchHit {
    scope: Uuid,
    hit: Hit,
}
impl std::ops::Deref for SearchHit {
    type Target = Hit;
    fn deref(&self) -> &Hit {
        &self.hit
    }
}
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub total: usize,
}

fn reference() -> ContentRef {
    ContentRef::session(Uuid::new_v4()).expect("nonzero session identity")
}
pub(crate) fn stored(
    live: &Live,
    reference: ContentRef,
    event: Option<Uuid>,
    member: Option<usize>,
) -> Result<Selected, Error> {
    if event.is_none() && member.is_some() {
        return Err(Error::Invalid);
    }
    let (revision, occurrence, event, current, rich, files) = live.read(|db, _| {
        let revision = db.read_revision(reference)?;
        let event = match event {
            None if revision
                .as_ref()
                .is_some_and(|data| data.origin == Origin::Import) =>
            {
                db.acquisition_event(reference)?
            }
            _ => event,
        };
        let occurrence = event
            .map(|id| db.member(reference, id, member.unwrap_or_default()))
            .transpose()?
            .flatten();
        let rich = event
            .map(|id| db.rich_text(reference, id, member.unwrap_or_default()))
            .transpose()?
            .flatten();
        let files = if revision
            .as_ref()
            .is_some_and(|data| data.kind == Kind::Files)
        {
            db.file_refs(reference, event, event.map(|_| member.unwrap_or_default()))?
        } else {
            Vec::new()
        };
        Ok((
            revision,
            occurrence,
            event,
            db.current(reference.id())?,
            rich,
            files,
        ))
    })?;
    let data = revision.ok_or(Error::Missing)?;
    let material = match data.kind {
        Kind::Text => {
            let body = data.text.ok_or(Error::Missing)?;
            if let (Some(event), Some(bytes)) = (occurrence.clone(), rich) {
                return Ok(Revision::rich_text(
                    event,
                    data.origin,
                    Retention::Library,
                    body,
                    bytes.into(),
                )?
                .select()
                .with_member(member.unwrap_or_default())?);
            }
            if data.note {
                Revision::note(reference, data.origin, body, current.ok_or(Error::Missing)?)
            } else {
                Revision::text(reference, data.origin, Retention::Library, body)
            }
        }
        Kind::Image => {
            let asset = |digest: String| -> Result<Asset, Error> {
                let availability = live.repository(|r| r.image_status(&digest))?;
                Ok(Asset {
                    digest,
                    bytes: None,
                    availability,
                })
            };
            let rendered = asset(data.rendered.ok_or(Error::Missing)?)?;
            match data.original {
                Some(original) => Revision::editable_image(
                    reference,
                    data.origin,
                    Retention::Library,
                    rendered,
                    asset(original)?,
                ),
                None => Revision::image(reference, data.origin, Retention::Library, rendered),
            }
        }
        Kind::Files => Revision::files(
            reference,
            data.origin,
            Retention::Library,
            files
                .into_iter()
                .map(|mut file| {
                    recheck_file(&mut file);
                    file
                })
                .collect(),
        )?,
        Kind::Video => {
            let [path] = data.files.as_slice() else {
                return Err(Error::Invalid);
            };
            let file =
                crate::recording::media::playback::file_ref(path, data.movie_stamp.as_deref())
                    .ok_or(Error::Missing)?;
            Revision::video(reference, data.origin, Retention::Library, file)
        }
    };
    let mut selected = material.select();
    if let Some(text) = data.ocr.filter(|_| data.kind == Kind::Image) {
        selected = selected.with_ocr(text, data.markup.as_deref())?;
    }
    match (event, occurrence) {
        (Some(_), Some(event)) => Ok(selected
            .with_event(event)?
            .with_member(member.unwrap_or_default())?),
        (None, None) => Ok(selected),
        _ => Err(Error::Stale),
    }
}
impl Reader {
    fn restrict_import(
        &self,
        input: Selection,
        rights: Option<&SourceRights>,
    ) -> Result<Selection, Error> {
        self.check()?;
        let Some(rights) = rights else {
            return Ok(input);
        };
        let mut item = input.single().ok_or(Error::Invalid)?.clone();
        if item.occurrence().is_none_or(|e| e.id != rights.event) || !rights.active() {
            return Err(Error::Stale);
        }
        for grant in &rights.active {
            item = self.content.issuer.restrict_source(item, grant.clone())?;
        }
        for (purpose, flag) in &rights.uses {
            item = self
                .content
                .issuer
                .restrict_use(item, *purpose, flag.clone())?;
        }
        Ok(item.into())
    }
    pub fn temporary_video(&self, file: FileRef, origin: Origin) -> Result<Selection, Error> {
        self.check()?;
        if file.availability != Availability::Ready {
            return Err(Error::Missing);
        }
        self.content.accept(Selection::one(Revision::video(
            reference(),
            origin,
            Retention::Session,
            file,
        )))
    }
    pub fn temporary(&self, text: impl Into<Arc<str>>, origin: Origin) -> Result<Selection, Error> {
        self.check()?;
        self.content.accept(Selection::one(Revision::text(
            reference(),
            origin,
            Retention::Session,
            text,
        )))
    }
    pub(crate) fn check(&self) -> Result<(), Error> {
        self.active
            .load(Ordering::Acquire)
            .then_some(())
            .ok_or(Error::Retired)
    }
    pub fn search(
        &self,
        query: &Query<'_>,
        limit: usize,
        offset: usize,
    ) -> Result<SearchPage, Error> {
        self.check()?;
        let page = self
            .live
            .read(|db, _| db.search_content(query, limit, offset))?;
        self.check()?;
        Ok(SearchPage {
            total: page.total,
            hits: page
                .hits
                .into_iter()
                .map(|hit| SearchHit {
                    scope: self.scope,
                    hit,
                })
                .collect(),
        })
    }
    pub fn resolve(
        &self,
        hit: &SearchHit,
        range: Option<Range<usize>>,
    ) -> Result<Selection, Error> {
        if hit.scope != self.scope {
            return Err(Error::Retired);
        }
        match hit.target {
            Target::Content { reference, event } => {
                self.select_member(reference, event, hit.member, range)
            }
            Target::Navigation { .. } => Err(Error::Invalid),
        }
    }
    /// The caller opens a file or decoder only inside the authorized read.
    /// No path, inferred app, pasteboard sequence or title is imported.
    pub fn import_utf8(
        &self,
        intent: Intent,
        initial: Policy,
        read: impl FnOnce() -> Result<Vec<u8>, Error>,
        current: impl FnOnce() -> Policy,
    ) -> Result<Selection, Error> {
        let permit = self.begin(Origin::Import, intent, initial)?;
        let bytes = read()?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Encoding)?;
        permit.text(
            current(),
            text,
            None,
            None,
            (crate::input::archive::now() * 1000.).round() as i64,
        )
    }
    pub fn select(
        &self,
        reference: ContentRef,
        event: Option<Uuid>,
        range: Option<Range<usize>>,
    ) -> Result<Selection, Error> {
        self.select_member(reference, event, None, range)
    }
    /// A history row is a timeline. The displayed summary is never a
    /// delivery material, and cannot stand in for a missing occurrence.
    pub(crate) fn history(
        &self,
        owner: ContentRef,
        event: Option<Uuid>,
    ) -> Result<Selection, Error> {
        self.check()?;
        let id = owner.id().to_string().to_ascii_uppercase();
        let (event, members) = self
            .live
            .read(|db, _| {
                if !db.is_current_delivery(
                    &id,
                    owner.version().ok_or(andthen_storage::VOLUME_STALE)? as i64,
                    "clipboard",
                )? {
                    return Err(andthen_storage::VOLUME_STALE);
                }
                let event = if let Some(value) = event {
                    let mut found = false;
                    db.copy_metadata(
                        &id,
                        Some(&value.to_string().to_ascii_uppercase()),
                        |_, _| {
                            found = true;
                            Ok(())
                        },
                    )?;
                    found.then_some(value)
                } else {
                    None
                }
                .ok_or(andthen_storage::VOLUME_STALE)?;
                Ok((event, db.history_event(event)?))
            })
            .map_err(|_| Error::Stale)?;
        let mut items = Vec::with_capacity(members.len());
        for (position, reference) in members.into_iter().enumerate() {
            let item =
                self.content
                    .persisted(&self.live, reference, Some(event), Some(position))?;
            items.push(item);
        }
        self.check()?;
        Ok(Selection::new(items)?)
    }
    pub fn select_member(
        &self,
        reference: ContentRef,
        event: Option<Uuid>,
        member: Option<usize>,
        range: Option<Range<usize>>,
    ) -> Result<Selection, Error> {
        self.check()?;
        let mut item = self
            .content
            .persisted(&self.live, reference, event, member)?;
        if let Some(range) = range {
            item = item.fragment(range)?
        }
        self.check()?;
        Ok(Selection::from(item))
    }
    pub fn stored_text(
        &self,
        record: Uuid,
        version: i64,
        event: Option<Uuid>,
        expected: &str,
    ) -> Result<Selection, Error> {
        let reference =
            ContentRef::new(record, u64::try_from(version).map_err(|_| Error::Invalid)?)?;
        let input = match event {
            Some(id) => self.history(reference, Some(id))?,
            None => self.select(reference, None, None)?,
        };
        if input.single().and_then(Selected::text) != Some(expected) {
            return Err(Error::Stale);
        }
        Ok(input)
    }

    pub fn begin(
        &self,
        origin: Origin,
        intent: Intent,
        policy: Policy,
    ) -> Result<Acquisition, Error> {
        self.check()?;
        let permit = Access::begin(origin, intent, policy).map_err(|_| Error::Denied)?;
        let writes = self.writes.snapshot();
        if permit.initial_retention() == Retention::Library && !writes.valid() {
            return Err(Error::Denied);
        }
        self.accepting.fetch_add(1, Ordering::SeqCst);
        if self.closing.load(Ordering::SeqCst) || !self.active.load(Ordering::Acquire) {
            self.accepting.fetch_sub(1, Ordering::AcqRel);
            return Err(Error::Retired);
        }
        Ok(Acquisition {
            reader: self.clone(),
            permit: Some(permit),
            rights: None,
            event: Uuid::new_v4(),
            writes,
            origin,
        })
    }
}

impl Drop for Acquisition {
    fn drop(&mut self) {
        self.reader.accepting.fetch_sub(1, Ordering::Release);
    }
}
impl Acquisition {
    pub(crate) fn reader(&self) -> &Reader {
        &self.reader
    }
    pub(crate) fn with_source(
        mut self,
        event: Uuid,
        active: Vec<Arc<AtomicBool>>,
        uses: Vec<(Permission, Arc<AtomicBool>)>,
    ) -> Self {
        self.event = event;
        self.rights = Some(Arc::new(SourceRights {
            event,
            active,
            uses,
        }));
        self
    }
    fn accept_session(&self, selected: Selected) -> Result<Selection, Error> {
        let input = self.reader.content.accept(selected.into())?;
        self.reader.restrict_import(input, self.rights.as_deref())
    }
    pub(crate) fn authorize_snapshot(&mut self, policy: Policy) -> Result<(), Error> {
        self.reader.check()?;
        let grant = self
            .permit
            .take()
            .ok_or(Error::Stale)?
            .grant(policy)
            .map_err(|_| Error::Denied)?;
        if grant.origin() != Origin::Snapshot
            || grant.retention() != Retention::Library
            || !self.writes.valid()
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn image(
        self,
        policy: Policy,
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
    ) -> Result<Selection, Error> {
        self.image_from(
            policy,
            pixels,
            markup,
            None,
            None,
            (crate::input::archive::now() * 1000.).round() as i64,
        )
    }
    pub fn image_from(
        mut self,
        policy: Policy,
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        app: Option<String>,
        url: Option<String>,
        timestamp_ms: i64,
    ) -> Result<Selection, Error> {
        self.reader.check()?;
        let grant = self
            .permit
            .take()
            .ok_or(Error::Stale)?
            .grant(policy)
            .map_err(|_| Error::Denied)?;
        if !grant.accepts(Kind::Image) {
            return Err(Error::Denied);
        }
        let seal = media::checked_seal(&pixels, markup.as_deref())?.filter(|s| !s.is_empty());
        let mut event = Occurrence {
            id: self.event,
            reference: reference(),
            app,
            url,
            timestamp_ms,
        };
        if grant.retention() == Retention::Library {
            if !self.writes.valid() || self.origin == Origin::Clipboard {
                return Err(Error::Denied);
            }
            event.reference = ContentRef::new(event.reference.id(), 1)?;
            let plan = Ingest::image(Uuid::new_v4(), event, pixels, seal, grant);
            return self.reader.ingest(plan, &self);
        }
        let image = Revision::session_image(event.reference, self.origin, pixels, seal)?;
        self.accept_session(image.select().with_event(event)?)
    }

    /// A dedicated copy supplies its verified sequence event. Both metadata
    /// fields belong to this observation, even when the body deduplicates.
    pub fn text(
        self,
        policy: Policy,
        text: &str,
        app: Option<String>,
        url: Option<String>,
        timestamp_ms: i64,
    ) -> Result<Selection, Error> {
        self.accept(policy, Material::Text(text), app, url, timestamp_ms)
    }

    /// Source adapters pass facts and material; the grant determines how
    /// the same content enters the selection, regardless of its origin.
    pub fn accept(
        mut self,
        policy: Policy,
        material: Material<'_>,
        app: Option<String>,
        url: Option<String>,
        timestamp_ms: i64,
    ) -> Result<Selection, Error> {
        if let Material::Image(bytes) = material {
            return self.image_from(policy, bytes.into(), None, app, url, timestamp_ms);
        }
        self.reader.check()?;
        let grant = self
            .permit
            .take()
            .ok_or(Error::Stale)?
            .grant(policy)
            .map_err(|_| Error::Denied)?;
        if !grant.accepts(material.kind()) {
            return Err(Error::Denied);
        }
        let event = Occurrence {
            id: self.event,
            reference: if grant.retention() == Retention::Library {
                ContentRef::new(Uuid::new_v4(), 1)?
            } else {
                reference()
            },
            app,
            url,
            timestamp_ms,
        };
        if grant.retention() == Retention::Library {
            if !self.writes.valid() {
                return Err(Error::Denied);
            }
            let plan = Ingest::new(Uuid::new_v4(), &event, material, grant);
            return self.reader.ingest(plan, &self);
        }
        let input = match material {
            Material::Text(text) => {
                Revision::text(event.reference, self.origin, grant.retention(), text)
            }
            Material::Files(files) => Revision::files(
                event.reference,
                self.origin,
                grant.retention(),
                files.to_vec(),
            )?,
            // Session pixels carry their own exclusion envelope through temporary_image.
            Material::Image(_) => return Err(Error::Denied),
        }
        .select()
        .with_event(event)?;
        self.accept_session(input)
    }
}
impl Tasks {
    pub fn reader(&self) -> Result<Reader, Error> {
        if !self.active.load(Ordering::Acquire) {
            return Err(Error::Retired);
        }
        Ok(Reader {
            live: self.live.get().cloned().ok_or(Error::Retired)?,
            scope: self.scope,
            content: self.content.clone(),
            active: self.active.clone(),
            writes: self.writes.clone(),
            accepting: self.accepting.clone(),
            closing: self.closing.clone(),
        })
    }
    pub fn owns(&self, selection: &Selection) -> bool {
        self.check_open().is_ok() && self.content.owns(selection)
    }
    pub(crate) fn bind(&self, selection: Selection) -> Result<Selection, Error> {
        if !self.active.load(Ordering::Acquire) {
            return Err(Error::Retired);
        }
        self.content
            .owns(&selection)
            .then_some(selection)
            .ok_or(Error::Stale)
    }
    pub fn temporary(&self, text: impl Into<Arc<str>>, origin: Origin) -> Selection {
        self.content
            .accept(Selection::one(Revision::text(
                reference(),
                origin,
                Retention::Session,
                text,
            )))
            .expect("workspace has an identity")
    }
    pub(crate) fn observed_text(
        &self,
        text: impl Into<Arc<str>>,
        origin: Origin,
        app: Option<String>,
        url: Option<String>,
    ) -> Result<Selection, Error> {
        let reference = reference();
        let event = Occurrence {
            id: Uuid::new_v4(),
            reference,
            app,
            url,
            timestamp_ms: (crate::input::archive::now() * 1000.).round() as i64,
        };
        self.check_open()?;
        self.content.accept(
            Revision::text(reference, origin, Retention::Session, text)
                .select()
                .with_event(event)?
                .into(),
        )
    }
}

impl Reader {
    pub(crate) fn preview(
        &self,
        observation: crate::input::monitor::NativeSnapshot,
        grants: Arc<[andthen_core::content::UseGrant]>,
    ) -> Result<Selection, Error> {
        self.preview_at(
            observation,
            &grants,
            Occurrence {
                id: Uuid::new_v4(),
                reference: reference(),
                app: None,
                url: None,
                timestamp_ms: (crate::input::archive::now() * 1000.).round() as i64,
            },
            0,
        )
    }

    /// A quick-look page can be a single member of a larger observation.
    /// Attach the event and original index before issuing workspace authority.
    pub(crate) fn preview_at(
        &self,
        observation: crate::input::monitor::NativeSnapshot,
        grants: &[andthen_core::content::UseGrant],
        event: Occurrence,
        first: usize,
    ) -> Result<Selection, Error> {
        use crate::input::monitor::NativeSnapshot as Snapshot;
        let policy = Policy {
            authorized: true,
            current: true,
            same_library: true,
            focused: true,
            ..Default::default()
        };
        let members = match observation {
            Snapshot::Group(m) => m,
            m => vec![m],
        };
        if members.is_empty() || members.len() > 4096 || members.len() != grants.len() {
            return Err(Error::Invalid);
        }
        let mut positions = Vec::with_capacity(members.len());
        let mut budget = processors::Budget::default();
        let mut acquisition = self.begin(Origin::Clipboard, Intent::Preview, policy)?;
        let permit = acquisition
            .permit
            .take()
            .ok_or(Error::Stale)?
            .grant(policy)
            .map_err(|_| Error::Denied)?;
        if permit.retention() != Retention::Session {
            return Err(Error::Denied);
        }
        let origin = permit.origin();
        let retention = permit.retention();
        for (i, (m, grant)) in members.into_iter().zip(grants).enumerate() {
            let mut event = event.clone();
            if i != 0 {
                event.reference = reference();
            }
            let selected = match m {
                Snapshot::Group(_) => return Err(Error::Invalid),
                Snapshot::Image { data, masks, .. } => {
                    budget.image(data.len())?;
                    let seal =
                        media::checked_seal(&data, masks.as_deref())?.filter(|s| !s.is_empty());
                    Revision::session_image(event.reference, origin, data.as_slice().into(), seal)?
                        .select()
                        .with_event(event)?
                }
                Snapshot::Files { paths, .. } => {
                    let files = paths
                        .into_iter()
                        .map(|p| andthen_storage::content::freeze_file(p.into()))
                        .collect();
                    Revision::files(event.reference, origin, retention, files)?
                        .select()
                        .with_event(event)?
                }
                Snapshot::Text { text, rtf, html } => {
                    budget.text(text.len())?;
                    for bytes in [&rtf, &html].into_iter().flatten() {
                        budget.text(bytes.len())?;
                    }
                    if let Some(rich) =
                        Snapshot::rich_formats(rtf, html).map_err(|_| Error::Invalid)?
                    {
                        Revision::rich_text(event, origin, retention, text, rich.into())?.select()
                    } else {
                        Revision::text(event.reference, origin, retention, text)
                            .select()
                            .with_event(event)?
                    }
                }
            };
            if !permit.accepts(selected.kind()) {
                return Err(Error::Denied);
            }
            let item = selected.with_member(first.checked_add(i).ok_or(Error::Invalid)?)?;
            let input = acquisition.accept_session(item)?;
            positions.push(
                self.content
                    .preview_item(input.single().ok_or(Error::Invalid)?.clone(), grant)?,
            );
        }
        self.check()?;
        Selection::new(positions).map_err(Into::into)
    }
}

/// A shortcut selects a definition before the device callback. The workspace
/// remains busy until the prompt or pad has accepted this exact invocation.
pub(crate) struct Observation {
    pub id: Uuid,
    pub revision: u64,
    owner: Arc<AtomicUsize>,
}
impl Drop for Observation {
    fn drop(&mut self) {
        self.owner.fetch_sub(1, Ordering::Release);
    }
}
impl Tasks {
    pub(crate) fn observe_for(&self, operation: OperationId) -> Result<Observation, Error> {
        let revision = self.lookup(operation).ok_or(Error::Stale)?;
        self.accepting.fetch_add(1, Ordering::SeqCst);
        let observation = Observation {
            id: Uuid::new_v4(),
            revision,
            owner: self.accepting.clone(),
        };
        self.check_open()?;
        Ok(observation)
    }
}
