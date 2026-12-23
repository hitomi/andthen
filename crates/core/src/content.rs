//! Content identity never depends on a handle, a title or an image digest.
//! A Selection holds a reference-counted, immutable view of each exact input.
pub mod access;
mod identity;
pub use identity::{Authority, Publication, RecognitionGrant, UseGrant, ocr_revision};

use serde::{Deserialize, Serialize};
use std::{ops::Range, path::PathBuf, sync::Arc};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Identity,
    Empty,
    Range,
    Event,
    Representation,
    FilePath,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct ContentRef {
    id: Uuid,
    version: Option<u64>,
}
impl ContentRef {
    pub fn new(id: Uuid, version: u64) -> Result<Self, Error> {
        if id.is_nil() || !(1..=i64::MAX as u64).contains(&version) {
            return Err(Error::Identity);
        }
        Ok(Self {
            id,
            version: Some(version),
        })
    }
    pub fn session(id: Uuid) -> Result<Self, Error> {
        if id.is_nil() {
            return Err(Error::Identity);
        }
        Ok(Self { id, version: None })
    }
    pub fn id(self) -> Uuid {
        self.id
    }
    pub fn version(self) -> Option<u64> {
        self.version
    }
    pub fn next(self) -> Result<Self, Error> {
        Self::new(
            self.id,
            self.version
                .ok_or(Error::Identity)?
                .checked_add(1)
                .ok_or(Error::Identity)?,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Clipboard,
    Selection,
    Screenshot,
    Recording,
    Snapshot,
    Import,
    Authored,
    Operation,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Image,
    Video,
    Files,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Retention {
    Session,
    Library,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permission {
    Process,
    Save,
    Model,
    Clipboard,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Representation {
    PlainText,
    RichText,
    RenderedImage,
    OriginalImage,
    Video,
    Files,
    FilePaths,
    OcrText,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Primary,
    Attachment,
    Context,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    Ready,
    Offline,
    Missing,
    Replaced,
    Unreadable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asset {
    pub digest: String,
    pub availability: Availability,
    pub bytes: Option<usize>,
}

/// Content metadata observed with a regular file. A directory has no byte
/// revision. This evidence detects ordinary edits without claiming a digest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileRevision {
    pub length: i64,
    pub modified: (i64, i64),
}

/// File identity is a verified device/volume and object pair. Reading the
/// actual bytes still requires rechecking that witness at invocation time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileRef {
    pub path: PathBuf,
    pub identity: (u64, u64),
    pub revision: Option<FileRevision>,
    pub availability: Availability,
}

/// One rendered frame. The session owns the composite and its exclusions
/// together. A preview, editable base or original has no place in this lease.
#[derive(Clone)]
pub struct SessionImage {
    pub pixels: Arc<[u8]>,
    pub markup: Option<Arc<[u8]>>,
}

#[derive(Clone)]
pub enum Material {
    Text {
        plain: Arc<str>,
        rich: Option<Arc<[u8]>>,
    },
    Image {
        rendered: Asset,
        original: Option<Asset>,
        frame: Option<SessionImage>,
    },
    Video(FileRef),
    Files(Arc<[FileRef]>),
}

#[derive(Clone)]
pub struct Revision {
    instance: u64,
    reference: ContentRef,
    origin: Origin,
    retention: Retention,
    material: Material,
    writable_note: bool,
    event: Option<Arc<Occurrence>>,
}
impl Revision {
    fn from_parts(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        material: Material,
    ) -> Self {
        // A temporary item has an instance identity only. It cannot be
        // advanced or addressed as a persisted version, even by UUID reuse.
        let reference = match retention {
            Retention::Session => ContentRef {
                id: reference.id,
                version: None,
            },
            Retention::Library => reference,
        };
        Self {
            reference,
            origin,
            retention: if reference.version().is_some() {
                retention
            } else {
                Retention::Session
            },
            material,
            instance: identity::next(),
            writable_note: false,
            event: None,
        }
    }
    pub fn text(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        plain: impl Into<Arc<str>>,
    ) -> Self {
        Self::from_parts(
            reference,
            origin,
            retention,
            Material::Text {
                plain: plain.into(),
                rich: None,
            },
        )
    }
    pub fn rich_text(
        event: Occurrence,
        origin: Origin,
        retention: Retention,
        plain: impl Into<Arc<str>>,
        rich: Arc<[u8]>,
    ) -> Result<Self, Error> {
        if event.id.is_nil() || rich.is_empty() {
            return Err(Error::Event);
        }
        let mut revision = Self::from_parts(
            event.reference,
            origin,
            retention,
            Material::Text {
                plain: plain.into(),
                rich: Some(rich),
            },
        );
        revision.event = Some(Arc::new(Occurrence {
            reference: revision.reference,
            ..event
        }));
        Ok(revision)
    }
    pub fn note(
        reference: ContentRef,
        origin: Origin,
        plain: impl Into<Arc<str>>,
        current: ContentRef,
    ) -> Self {
        let mut revision = Self::text(reference, origin, Retention::Library, plain);
        revision.writable_note = reference == current;
        revision
    }
    pub fn image(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        rendered: Asset,
    ) -> Self {
        Self::from_parts(
            reference,
            origin,
            retention,
            Material::Image {
                rendered,
                original: None,
                frame: None,
            },
        )
    }
    pub fn session_image(
        reference: ContentRef,
        origin: Origin,
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
    ) -> Result<Self, Error> {
        use sha2::{Digest, Sha256};
        if pixels.is_empty() {
            return Err(Error::Empty);
        }
        use std::fmt::Write;
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(&pixels) {
            write!(&mut digest, "{byte:02x}").expect("writing to String");
        }
        let rendered = Asset {
            digest,
            bytes: Some(pixels.len()),
            availability: Availability::Ready,
        };
        Ok(Self::from_parts(
            reference,
            origin,
            Retention::Session,
            Material::Image {
                rendered,
                original: None,
                frame: Some(SessionImage { pixels, markup }),
            },
        ))
    }
    pub fn editable_image(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        rendered: Asset,
        original: Asset,
    ) -> Self {
        Self::from_parts(
            reference,
            origin,
            retention,
            Material::Image {
                rendered,
                original: Some(original),
                frame: None,
            },
        )
    }
    pub fn video(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        file: FileRef,
    ) -> Self {
        Self::from_parts(reference, origin, retention, Material::Video(file))
    }
    pub fn files(
        reference: ContentRef,
        origin: Origin,
        retention: Retention,
        files: Vec<FileRef>,
    ) -> Result<Self, Error> {
        if files.is_empty() {
            return Err(Error::Empty);
        }
        Ok(Self::from_parts(
            reference,
            origin,
            retention,
            Material::Files(files.into()),
        ))
    }
    pub fn select(mut self) -> Selected {
        let occurrence = self.event.take();
        let representation = match self.material {
            Material::Text { .. } => Representation::PlainText,
            Material::Image { .. } => Representation::RenderedImage,
            Material::Video(_) => Representation::Video,
            Material::Files(_) => Representation::Files,
        };
        Selected {
            retention: self.retention,
            revision: Arc::new(self),
            representation,
            range: None,
            occurrence,
            paths: None,
            member: 0,
            proof: None,
            restriction: None,
            role_restriction: None,
            ocr: None,
        }
    }
}

/// App and URL come from this event only. Omitted values are meaningful.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Occurrence {
    pub id: Uuid,
    pub reference: ContentRef,
    pub timestamp_ms: i64,
    pub app: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone)]
pub struct Selected {
    revision: Arc<Revision>,
    retention: Retention,
    representation: Representation,
    range: Option<Range<usize>>,
    occurrence: Option<Arc<Occurrence>>,
    paths: Option<Arc<str>>,
    member: usize,
    proof: Option<identity::Proof>,
    restriction: Option<Representation>,
    role_restriction: Option<Role>,
    ocr: Option<(Arc<str>, [u8; 32])>,
}
impl Selected {
    pub fn reference(&self) -> ContentRef {
        self.revision.reference
    }
    pub fn origin(&self) -> Origin {
        self.revision.origin
    }
    pub fn retention(&self) -> Retention {
        if self.allows(Permission::Save) {
            self.retention
        } else {
            Retention::Session
        }
    }
    /// Narrow ordinary publication without losing the exact version needed
    /// to recheck a live material. Explicit Save and AI have separate grants.
    pub fn session_only(mut self) -> Self {
        self.retention = Retention::Session;
        self
    }
    pub fn role(&self) -> Role {
        self.role_restriction.unwrap_or(Role::Primary)
    }
    pub fn role_restriction(&self) -> Option<Role> {
        self.role_restriction
    }
    pub fn with_role(mut self, role: Role) -> Self {
        self.role_restriction.get_or_insert(role);
        self
    }
    pub fn representation(&self) -> Representation {
        self.representation
    }
    pub fn range(&self) -> Option<Range<usize>> {
        self.range.clone()
    }
    pub fn occurrence(&self) -> Option<&Occurrence> {
        self.occurrence.as_deref()
    }
    pub fn matches_occurrence(&self, actual: &Occurrence) -> bool {
        self.occurrence().is_some_and(|event| {
            if self.representation == Representation::OcrText && self.range.is_some() {
                event.reference == actual.reference
                    && event.id == actual.id
                    && event.timestamp_ms == actual.timestamp_ms
            } else {
                event == actual
            }
        })
    }
    pub fn event(&self) -> Option<Uuid> {
        self.occurrence().map(|event| event.id)
    }
    pub fn member(&self) -> Option<usize> {
        self.event().map(|_| self.member)
    }
    pub fn with_member(mut self, position: usize) -> Result<Self, Error> {
        if self.proof.is_some() || self.occurrence.is_none() {
            return Err(Error::Event);
        }
        self.member = position;
        Ok(self)
    }
    pub fn with_event(mut self, event: Occurrence) -> Result<Self, Error> {
        if self.proof.is_some()
            || self.occurrence.is_some()
            || event.id.is_nil()
            || self.reference() != event.reference
        {
            return Err(Error::Event);
        }
        self.occurrence = Some(Arc::new(event));
        Ok(self)
    }
    pub fn kind(&self) -> Kind {
        match self.representation {
            Representation::PlainText
            | Representation::RichText
            | Representation::FilePaths
            | Representation::OcrText => Kind::Text,
            Representation::OriginalImage | Representation::RenderedImage => Kind::Image,
            Representation::Video => Kind::Video,
            Representation::Files => Kind::Files,
        }
    }
    pub fn writable_note(&self) -> bool {
        self.revision.writable_note && self.range.is_none()
    }
    pub fn asset(&self) -> Option<&Asset> {
        match (&self.revision.material, self.representation) {
            (Material::Image { rendered, .. }, Representation::RenderedImage) => Some(rendered),
            (Material::Image { original, .. }, Representation::OriginalImage) => original.as_ref(),
            _ => None,
        }
    }
    pub fn session_image(&self) -> Option<&SessionImage> {
        match (&self.revision.material, self.representation) {
            (Material::Image { frame, .. }, Representation::RenderedImage) => frame.as_ref(),
            _ => None,
        }
    }
    pub fn files(&self) -> Option<&[FileRef]> {
        match (&self.revision.material, self.representation) {
            (Material::Files(files), Representation::Files | Representation::Video) => Some(files),
            (Material::Video(file), Representation::Video) => Some(std::slice::from_ref(file)),
            _ => None,
        }
    }
    pub fn availability(&self) -> Availability {
        if let Some(asset) = self.asset() {
            return asset.availability;
        }
        self.files()
            .and_then(|list| {
                list.iter()
                    .map(|file| file.availability)
                    .find(|v| *v != Availability::Ready)
            })
            .unwrap_or(Availability::Ready)
    }
    pub fn text(&self) -> Option<&str> {
        let plain = match &self.revision.material {
            Material::Text { plain, .. } => plain.as_ref(),
            Material::Files(_) => self.paths.as_deref()?,
            Material::Image { .. } if self.representation == Representation::OcrText => {
                return self.ocr();
            }
            _ => return None,
        };
        match self.range.clone() {
            Some(r) => plain.get(r),
            None => Some(plain),
        }
    }
    pub fn rich(&self) -> Option<&[u8]> {
        if let Material::Text { rich, .. } = &self.revision.material
            && self.representation == Representation::RichText
            && self.range.is_none()
        {
            rich.as_deref()
        } else {
            None
        }
    }
    pub fn byte_len(&self) -> Option<usize> {
        self.rich()
            .map(<[u8]>::len)
            .or_else(|| self.text().map(str::len))
            .or_else(|| self.asset()?.bytes)
    }
    pub fn restriction(&self) -> Option<Representation> {
        self.restriction
    }
    pub fn restrict(self, representation: Representation) -> Result<Self, Error> {
        let mut item = self.represent(representation)?;
        item.restriction = Some(representation);
        Ok(item)
    }
    /// Describes applicability only. An offline representation may exist.
    pub fn supports(&self, representation: Representation) -> bool {
        use Representation::*;
        if !self.valid() || self.restriction.is_some_and(|r| r != representation) {
            return false;
        }
        if self.range.is_some() {
            return self.representation == representation;
        }
        match (&self.revision.material, representation) {
            (Material::Text { .. }, PlainText)
            | (Material::Text { rich: Some(_), .. }, RichText)
            | (Material::Image { .. }, RenderedImage)
            | (
                Material::Image {
                    original: Some(_), ..
                },
                OriginalImage,
            )
            | (Material::Video(_), Video)
            | (Material::Files(_), Files) => true,
            (Material::Files(_), FilePaths | Video) => self.restriction == Some(representation),
            (Material::Image { .. }, OcrText) => self.ocr.is_some(),
            _ => false,
        }
    }
    /// Only a full selection may switch representation. A fragment must
    /// never implicitly expand back into its parent or its rich payload.
    pub fn represent(mut self, representation: Representation) -> Result<Self, Error> {
        if self.restriction.is_some_and(|r| r != representation) || !self.valid() {
            return Err(Error::Representation);
        }
        if representation == self.representation {
            return Ok(self);
        }
        if self.range.is_some() {
            return Err(Error::Range);
        }
        use Representation::*;
        match (&self.revision.material, representation) {
            (Material::Text { .. }, PlainText)
            | (Material::Text { rich: Some(_), .. }, RichText)
            | (Material::Image { .. }, RenderedImage)
            | (
                Material::Image {
                    original: Some(_), ..
                },
                OriginalImage,
            )
            | (Material::Video(_), Video)
            | (Material::Files(_), Files) => self.paths = None,
            (Material::Image { .. }, OcrText) if self.ocr.is_some() => self.paths = None,
            // A file list is not implicitly movie material. Only an explicit
            // projection of one regular file can be handed to a video reader.
            (Material::Files(files), Video) if matches!(files.as_ref(), [file] if file.revision.is_some()) =>
            {
                self.restriction = Some(Video);
                self.paths = None;
            }
            (Material::Files(files), FilePaths) => {
                self.restriction = Some(FilePaths);
                let paths = files
                    .iter()
                    .map(|f| f.path.to_str().ok_or(Error::FilePath))
                    .collect::<Result<Vec<_>, _>>()?;
                self.paths = Some(paths.join("\n").into());
            }
            _ => return Err(Error::Representation),
        }
        self.representation = representation;
        Ok(self)
    }
    /// Ranges are relative to what is visible now, but stored relative to
    /// the immutable revision so the same fragment can be reopened.
    pub fn fragment(mut self, range: Range<usize>) -> Result<Self, Error> {
        if range.is_empty() || self.text().and_then(|s| s.get(range.clone())).is_none() {
            return Err(Error::Range);
        }
        let offset = self.range.as_ref().map_or(0, |r| r.start);
        self.range = Some(offset + range.start..offset + range.end);
        if self.representation == Representation::OcrText {
            self = self.session_only();
            if let Some(event) = &mut self.occurrence {
                let event = Arc::make_mut(event);
                event.app = None;
                event.url = None;
            }
        }
        if self.representation == Representation::RichText {
            if self.restriction.is_some() {
                return Err(Error::Representation);
            }
            self.representation = Representation::PlainText;
        }
        Ok(self)
    }
}

#[derive(Clone)]
pub struct Selection {
    items: Arc<[Selected]>,
    instance: u64,
    source_positions: Option<Arc<[usize]>>,
}
impl Selection {
    pub fn one(revision: Revision) -> Self {
        revision.select().into()
    }
    pub fn new(items: Vec<Selected>) -> Result<Self, Error> {
        if items.is_empty() {
            return Err(Error::Empty);
        }
        if items
            .iter()
            .any(|item| item.issuer() != items[0].issuer() || !item.valid())
        {
            return Err(Error::Identity);
        }
        Ok(Self {
            items: items.into(),
            instance: identity::next(),
            source_positions: None,
        })
    }
    /// A binding records each use in order, even when several uses refer
    /// to the same original choice or a branch skips an earlier position.
    pub fn bound(items: Vec<Selected>, source_positions: Vec<usize>) -> Result<Self, Error> {
        if source_positions.len() != items.len() {
            return Err(Error::Range);
        }
        let mut origins = std::collections::HashMap::new();
        for (&position, item) in source_positions.iter().zip(&items) {
            let first = origins.entry(position).or_insert(item);
            if first.revision.instance != item.revision.instance
                || first.member != item.member
                || first.occurrence() != item.occurrence()
                || first.ocr_revision() != item.ocr_revision()
                || first.range != item.range
                || first.retention != item.retention
            {
                return Err(Error::Identity);
            }
        }
        let mut selection = Self::new(items)?;
        selection.source_positions = Some(source_positions.into());
        Ok(selection)
    }
    /// Filtering one material type out of an existing selection must not
    /// renumber it, even when an earlier position contributed several uses.
    pub fn of_kind(&self, kind: Kind) -> Result<Option<Self>, Error> {
        let (positions, items): (Vec<_>, Vec<_>) = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind() == kind)
            .map(|(i, item)| (self.source_position(i), item.clone()))
            .unzip();
        if items.is_empty() {
            Ok(None)
        } else {
            Self::bound(items, positions).map(Some)
        }
    }
    pub fn source_position(&self, index: usize) -> usize {
        self.source_positions.as_ref().map_or(index, |p| p[index])
    }
    pub fn valid(&self) -> bool {
        self.items.iter().all(Selected::valid)
    }
    pub fn allows(&self, purpose: Permission) -> bool {
        self.items.iter().all(|item| item.allows(purpose))
    }
    pub fn same_instance(&self, other: &Self) -> bool {
        self.instance == other.instance
    }
    pub fn same_inputs(&self, other: &Self) -> bool {
        self.items.len() == other.items.len()
            && self
                .items
                .iter()
                .zip(other.items.iter())
                .enumerate()
                .all(|(index, (a, b))| {
                    self.source_position(index) == other.source_position(index)
                        && a.reference() == b.reference()
                        && a.retention() == b.retention()
                        && a.issuer() == b.issuer()
                        && a.revision.instance == b.revision.instance
                        && a.member == b.member
                        && a.restriction == b.restriction
                        && a.role_restriction == b.role_restriction
                        && a.occurrence() == b.occurrence()
                        && a.range == b.range
                        && a.representation == b.representation
                        && a.ocr_revision() == b.ocr_revision()
                })
    }
    pub fn items(&self) -> &[Selected] {
        &self.items
    }
    pub fn single(&self) -> Option<&Selected> {
        match self.items() {
            [item] => Some(item),
            _ => None,
        }
    }
    pub fn retention(&self) -> Retention {
        if self
            .items()
            .iter()
            .all(|item| item.retention() == Retention::Library)
        {
            Retention::Library
        } else {
            Retention::Session
        }
    }
}
impl From<Selected> for Selection {
    fn from(item: Selected) -> Self {
        Self {
            items: Arc::from([item]),
            instance: identity::next(),
            source_positions: None,
        }
    }
}

/// A successful execution may produce no content. Only an explicit nonempty
/// selection can be submitted again. Selecting keeps the original Arc, event,
/// representation, authorization scope and absolute fragment range.
#[derive(Clone, Default)]
pub struct Results(Arc<[Selected]>);
impl From<Selection> for Results {
    fn from(value: Selection) -> Self {
        Self(value.items)
    }
}
impl Results {
    pub fn items(&self) -> &[Selected] {
        &self.0
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn single(&self) -> Option<&Selected> {
        if let [item] = self.items() {
            Some(item)
        } else {
            None
        }
    }
    pub fn select(&self, positions: &[usize]) -> Result<Selection, Error> {
        Selection::new(
            positions
                .iter()
                .map(|&idx| self.0.get(idx).cloned().ok_or(Error::Range))
                .collect::<Result<_, _>>()?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference(n: u128) -> ContentRef {
        ContentRef::new(Uuid::from_u128(n), 1).unwrap()
    }
    fn sample() -> Revision {
        Revision::rich_text(
            Occurrence {
                id: Uuid::from_u128(42),
                reference: reference(1),
                timestamp_ms: 0,
                app: None,
                url: None,
            },
            Origin::Clipboard,
            Retention::Library,
            "x甲🌊y",
            Arc::from(&b"private"[..]),
        )
        .unwrap()
    }

    #[test]
    fn temporary_identity_is_not_an_initial_version() {
        let durable = reference(9);
        let session = ContentRef::session(durable.id()).unwrap();
        assert_ne!(durable, session);
        assert_eq!(session.version(), None);
        assert_eq!(session.next(), Err(Error::Identity));
        assert_eq!(durable.next().unwrap().version(), Some(2));
    }
    #[test]
    fn fragments_do_not_promote_or_expand_into_the_rich_parent() {
        let original = sample()
            .select()
            .represent(Representation::RichText)
            .unwrap();
        assert_eq!(original.rich(), Some(&b"private"[..]));
        for bad in [2..4, 1..2, 0..0, 4..32] {
            assert!(original.clone().fragment(bad).is_err());
        }
        let sub = original.fragment(1..8).unwrap().fragment(3..7).unwrap();
        assert_eq!(sub.text(), Some("🌊"));
        assert_eq!(sub.range(), Some(4..8));
        assert_eq!(sub.byte_len(), Some(4));
        assert!(sub.rich().is_none());
        assert!(sub.represent(Representation::RichText).is_err());
    }
    #[test]
    fn one_event_cannot_attach_to_a_different_revision() {
        let content =
            Revision::text(reference(1), Origin::Clipboard, Retention::Library, "test").select();
        let event = Occurrence {
            id: Uuid::from_u128(2),
            reference: reference(1),
            timestamp_ms: 42,
            app: Some("editor".into()),
            url: None,
        };
        assert!(sample().select().with_event(event.clone()).is_err());
        let first = Selection::from(content.clone().with_event(event.clone()).unwrap());
        let mut changed = event.clone();
        changed.url = Some("https://example.invalid".into());
        let other = Selection::from(content.clone().with_event(changed).unwrap());
        assert!(!first.same_inputs(&other));
        let bound = Authority::default().issue(content.clone(), None).unwrap();
        assert!(bound.with_event(event.clone()).is_err());
        let chosen = content.clone().with_event(event.clone()).unwrap();
        assert_eq!(chosen.event(), Some(event.id));
        assert!(chosen.occurrence().unwrap().url.is_none());
        assert!(
            content
                .with_event(Occurrence {
                    reference: reference(1).next().unwrap(),
                    ..event
                })
                .is_err()
        );
    }
    #[test]
    fn ordered_inputs_keep_repeated_positions_and_use_the_strictest_retention() {
        assert!(Selection::new(vec![]).is_err());
        let first = sample().select();
        let second = Revision::text(
            reference(2),
            Origin::Selection,
            Retention::Session,
            "temporary",
        )
        .select();
        let inputs = Selection::new(vec![first.clone(), second, first]).unwrap();
        assert_eq!(
            inputs
                .items()
                .iter()
                .map(Selected::reference)
                .collect::<Vec<_>>(),
            [
                reference(1),
                ContentRef::session(reference(2).id()).unwrap(),
                reference(1)
            ]
        );
        assert_eq!(inputs.retention(), Retention::Session);
        assert!(inputs.single().is_none());
        assert!(ContentRef::new(Uuid::nil(), 1).is_err());
        assert!(ContentRef::new(Uuid::from_u128(1), 0).is_err());
        assert!(
            ContentRef::new(Uuid::from_u128(1), i64::MAX as u64)
                .unwrap()
                .next()
                .is_err()
        );
    }
    #[test]
    fn video_projection_requires_a_single_regular_file_and_an_explicit_choice() {
        let file = FileRef {
            path: "movie.mp4".into(),
            identity: (1, 4),
            revision: Some(FileRevision {
                length: 8,
                modified: (2, 3),
            }),
            availability: Availability::Ready,
        };
        let select = |files| {
            Revision::files(reference(1), Origin::Import, Retention::Library, files)
                .unwrap()
                .select()
        };
        let single = select(vec![file.clone()]);
        assert!(!single.supports(Representation::Video));
        let video = single.represent(Representation::Video).unwrap();
        assert_eq!(video.files().unwrap(), std::slice::from_ref(&file));
        assert!(!video.supports(Representation::FilePaths));
        assert!(
            select(vec![file.clone(), file.clone()])
                .represent(Representation::Video)
                .is_err()
        );
        assert!(
            select(vec![FileRef {
                revision: None,
                ..file
            }])
            .represent(Representation::Video)
            .is_err()
        );
    }
    #[test]
    fn files_have_no_implicit_text_and_masked_images_default_to_rendered_pixels() {
        let paths = vec!["b", "a", "b"]
            .into_iter()
            .map(|path| FileRef {
                path: path.into(),
                identity: (1, 2),
                revision: None,
                availability: Availability::Ready,
            })
            .collect();
        let files = Revision::files(reference(1), Origin::Import, Retention::Library, paths)
            .unwrap()
            .select();
        assert!(files.text().is_none());
        let paths = files.represent(Representation::FilePaths).unwrap();
        assert_eq!(paths.text(), Some("b\na\nb"));
        assert!(paths.files().is_none());
        let image = |digest: &str, availability| Asset {
            digest: digest.into(),
            availability,
            bytes: Some(200),
        };
        let item = Revision::editable_image(
            reference(3),
            Origin::Snapshot,
            Retention::Library,
            image("safe", Availability::Ready),
            image("source", Availability::Offline),
        )
        .select();
        assert_eq!(item.asset().unwrap().digest, "safe");
        assert_eq!(item.availability(), Availability::Ready);
        assert_eq!(
            item.represent(Representation::OriginalImage)
                .unwrap()
                .availability(),
            Availability::Offline
        );
    }
}

#[cfg(test)]
mod result_tests {
    use super::*;
    #[test]
    fn empty_success_is_not_an_empty_string_and_reselection_preserves_identity() {
        let empty = Results::default();
        assert!(empty.is_empty() && empty.select(&[]).is_err() && empty.select(&[0]).is_err());
        let authority = Authority::default();
        let mut id = 1;
        let mut text = |text: &str| {
            id += 1;
            Revision::text(
                ContentRef::new(Uuid::from_u128(id), 1).unwrap(),
                Origin::Operation,
                Retention::Session,
                text,
            )
            .select()
        };
        let selection = Selection::new(
            [text(""), text("乙丙").fragment(0..3).unwrap(), text("乙")]
                .into_iter()
                .map(|item| authority.issue(item, None).unwrap())
                .collect(),
        )
        .unwrap();
        let results = Results::from(selection.clone());
        assert_eq!(results.len(), 3);
        assert_eq!(
            results.select(&[0]).unwrap().single().unwrap().text(),
            Some("")
        );
        assert!(results.select(&[0, 1, 2]).unwrap().same_inputs(&selection));
        let reordered = results.select(&[2, 1, 1]).unwrap();
        assert!(authority.owns(&reordered));
        let [a, b, c] = reordered.items() else {
            panic!()
        };
        assert_ne!(a.reference(), b.reference());
        assert_eq!(b.reference(), c.reference());
        assert_eq!(b.range(), Some(0..3));
        assert!(results.select(&[1, 3]).is_err());
        assert!(Selection::new(vec![a.clone(), text("unbound")]).is_err());
    }
}
