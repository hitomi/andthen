//! The issuing workspace holds authority. Windows can pick a position in a
//! view, never create authority from a record id or an observed text value.
pub mod media;
pub(crate) mod sources;
use crate::{
    operations::{
        catalog,
        execution::{self, Admission, Completion},
        processors, *,
    },
    workspace::tasks::*,
};
pub use andthen_core::content::{
    Asset, Availability, ContentRef, FileRef, Kind, Occurrence, Origin, Permission, Representation,
    Results, Retention, Revision, Role, Selected, Selection, access,
};
pub use andthen_storage::content::Material;
use andthen_storage::live::Live;
pub use sources::imports::Committed;
pub use sources::{Acquisition, Reader, SearchHit, SearchPage};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use uuid::Uuid;

use andthen_core::content::{Authority, Publication};
use andthen_storage::content::OutputState;
use std::{
    ops::Range,
    sync::{
        Mutex, Weak,
        atomic::{AtomicU8, AtomicU64},
    },
};

type Output = (Uuid, usize);
const AVAILABLE: u8 = 0;
const SUSPENDED: u8 = 1;
const DELETED: u8 = 2;

#[derive(Clone, Default)]
pub(crate) struct Content {
    issuer: Authority,
    pub(crate) imports: sources::imports::Imports,
    #[cfg(any(test, feature = "operation-probe"))]
    pub(crate) fail_notes: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(test)]
    pub(crate) fail_readback: Arc<std::sync::atomic::AtomicBool>,
    // This counts active ordinary handlers and actual material lent to them,
    // never uncommitted results owned by the user or a pending save.
    handlers: Arc<AtomicUsize>,
    lent: Arc<AtomicUsize>,
    aliases: Arc<Mutex<HashMap<Output, Weak<AtomicU8>>>>,
    versions: Arc<Mutex<Versions>>,
}

// A version can be shared by distinct clipboard events. A deletion may
// revoke one member while leaving the same bytes available through another.
type VersionKey = (ContentRef, Option<(Uuid, usize)>);

#[derive(Default)]
struct Versions {
    // These keys never keep any material, occurrence or OCR result alive.
    issued: HashMap<VersionKey, Weak<AtomicU8>>,
    // Zero means the last transaction has returned but its outcome has not
    // yet been checked. New reads stay blocked through reconciliation.
    holds: HashMap<Uuid, usize>,
    deleted: HashSet<Uuid>,
}

/// Rows hold immutable references. The stamp is invalidated by the last
/// observer or a change of selection, independently of a running operation.
#[derive(Clone)]
pub struct View(Arc<Rows>);
struct Rows {
    revision: Arc<AtomicU64>,
    items: Vec<(Uuid, Selected)>,
}
impl Drop for Rows {
    fn drop(&mut self) {
        self.revision.store(0, Ordering::Release);
    }
}
impl View {
    pub fn revision(&self) -> u64 {
        self.0.revision.load(Ordering::Acquire)
    }
    pub fn invalidate(&self) {
        self.0.revision.store(0, Ordering::Release);
    }
    pub fn rows(&self) -> impl Iterator<Item = (Uuid, &Selected)> {
        self.positions()
            .filter_map(|(id, item)| item.map(|item| (id, item)))
    }
    /// Keep every original position, including repeats, after revocation.
    /// A retired row keeps its removal handle but exposes no material.
    pub fn positions(&self) -> impl Iterator<Item = (Uuid, Option<&Selected>)> {
        self.0
            .items
            .iter()
            .map(|(id, item)| (*id, (self.revision() != 0 && item.valid()).then_some(item)))
    }
    pub fn row(&self, row: Uuid) -> Pick {
        self.pick(self.0.items.iter().position(|(id, _)| *id == row))
    }
    /// One pass over the exact immutable projection, including revoked rows.
    /// A single invalid position rejects the group rather than shortening it.
    pub fn picks(&self) -> Vec<Pick> {
        (0..self.0.items.len())
            .map(|position| self.pick(Some(position)))
            .collect()
    }
    fn pick(&self, position: Option<usize>) -> Pick {
        Pick {
            view: Arc::downgrade(&self.0),
            revision: self.revision(),
            position,
            range: None,
            representation: None,
            role: None,
        }
    }
}

#[derive(Clone)]
pub struct Pick {
    view: Weak<Rows>,
    revision: u64,
    position: Option<usize>,
    pub range: Option<Range<usize>>,
    pub representation: Option<Representation>,
    pub role: Option<Role>,
}

pub(crate) struct Reservation(Arc<AtomicUsize>, usize);
impl Reservation {
    fn take(total: &Arc<AtomicUsize>, count: usize, limit: usize) -> Result<Self, Error> {
        total
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(count).filter(|&n| n <= limit)
            })
            .map_err(|_| Error::Rejected(Status::Forbidden(Reason::TooLarge)))?;
        Ok(Self(total.clone(), count))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::AcqRel);
    }
}

pub(crate) struct Lease {
    _reservation: Reservation,
    _images: Vec<media::transform::Allocation>,
    item: Selected,
    rendered: Option<media::Rendered>,
}
impl Lease {
    pub(crate) fn item(&self) -> &Selected {
        &self.item
    }
    pub(crate) fn rendered(&self) -> Option<&media::Rendered> {
        self.rendered.as_ref()
    }
}

impl Tasks {
    pub(crate) fn recognition_grant(&self) -> andthen_core::content::RecognitionGrant {
        self.content.issuer.recognition()
    }
    pub fn set_recognition_allowed(&self, allowed: bool) -> Result<(), Error> {
        self.check_open()?;
        self.content.issuer.set_recognition_allowed(allowed)?;
        if !allowed {
            let ids = self
                .executions
                .borrow()
                .iter()
                .filter_map(|(&id, entry)| {
                    (entry.purpose() == UsePurpose::Recognition
                        && matches!(entry.state, State::Running))
                    .then_some(id)
                })
                .collect::<Vec<_>>();
            for id in ids {
                self.cancel(id);
            }
        }
        Ok(())
    }

    pub(crate) fn pending_image(
        &self,
        key: Uuid,
        pixels: Arc<[u8]>,
        origin: Origin,
    ) -> Result<Selection, Error> {
        let revision =
            Revision::session_image(ContentRef::session(Uuid::new_v4())?, origin, pixels, None)?;
        Ok(self
            .content
            .pending(key, vec![revision.select()])?
            .select(&[0])?)
    }

    /// A shorter checkpoint cannot stand in for the actual answer.
    pub(crate) fn pending_text(&self, key: Uuid, text: &str) -> Result<Selection, Error> {
        self.check_open()?;
        if text.is_empty() || key.is_nil() {
            return Err(Error::Invalid);
        }
        let item = Revision::text(
            ContentRef::session(Uuid::new_v4())?,
            Origin::Operation,
            Retention::Session,
            text,
        )
        .select();
        Ok(self
            .content
            .issue_pending(key, vec![item], false)?
            .select(&[0])?)
    }

    pub fn open_results(&self, results: &Results) -> Result<View, Error> {
        self.check_open()?;
        if results.items().iter().any(Selected::deleted) {
            return Err(Error::Deleted);
        }
        if !results
            .items()
            .iter()
            .all(|s| self.content.issuer.owns_result(s))
        {
            return Err(Error::Stale);
        }
        Ok(Self::view(results.items().iter()))
    }
    pub fn open(&self, inputs: &[Selection]) -> Result<View, Error> {
        self.check_open()?;
        if inputs.is_empty() || !inputs.iter().all(|s| self.content.owns(s)) {
            return Err(Error::Stale);
        }
        Ok(Self::view(inputs.iter().flat_map(Selection::items)))
    }
    fn view<'a>(items: impl Iterator<Item = &'a Selected>) -> View {
        View(Arc::new(Rows {
            revision: Arc::new(AtomicU64::new(1)),
            items: items.map(|item| (Uuid::new_v4(), item.clone())).collect(),
        }))
    }
    pub fn pick(&self, positions: &[Pick]) -> Result<Selection, Error> {
        self.check_open()?;
        let items = positions
            .iter()
            .map(|p| {
                let view = View(p.view.upgrade().ok_or(Error::Stale)?);
                let mut item = view
                    .0
                    .items
                    .get(p.position.ok_or(Error::Stale)?)
                    .filter(|(_, item)| item.valid())
                    .ok_or(Error::Stale)?
                    .1
                    .clone();
                if let Some(representation) = p.representation {
                    item = item.restrict(representation)?;
                }
                if let Some(role) = p.role {
                    if item.role_restriction().is_some_and(|r| r != role) {
                        return Err(Error::Denied);
                    }
                    item = item.with_role(role);
                }
                if let Some(range) = &p.range {
                    item = item.fragment(range.clone())?;
                }
                self.content
                    .issuer
                    .pick(item, view.0.revision.clone(), p.revision)
                    .map_err(|_| Error::Stale)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let selection = Selection::new(items)?;
        self.content
            .owns(&selection)
            .then_some(selection)
            .ok_or(Error::Stale)
    }
    pub(crate) fn suspend_output(&self, key: Uuid, position: usize) {
        self.content.suspend(key, position);
    }
    pub(crate) fn resolve_output(&self, key: Uuid, position: usize, deleted: bool) {
        self.content.resolve(key, position, deleted);
    }
}

impl Content {
    pub(crate) fn preview_item(
        &self,
        item: Selected,
        grant: &andthen_core::content::UseGrant,
    ) -> Result<Selected, Error> {
        Ok(self.issuer.restrict_uses(item, grant)?)
    }

    pub(crate) fn owns(&self, input: &Selection) -> bool {
        self.issuer.owns(input) && input.items().iter().all(Selected::current)
    }

    /// Only validated session material can be introduced without storage.
    pub(crate) fn accept(&self, input: Selection) -> Result<Selection, Error> {
        let items = input
            .items()
            .iter()
            .cloned()
            .map(|item| {
                if item.reference().version().is_some() {
                    return Err(Error::Denied);
                }
                Ok(self.issuer.issue(item, None)?)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Selection::new(items)?)
    }

    pub(crate) fn pending(&self, key: Uuid, items: Vec<Selected>) -> Result<Results, Error> {
        self.issue_pending(key, items, true)
    }

    fn issue_pending(
        &self,
        key: Uuid,
        items: Vec<Selected>,
        recordable: bool,
    ) -> Result<Results, Error> {
        let mut aliases = self.aliases.lock().map_err(|_| Error::Retired)?;
        aliases.retain(|_, state| state.strong_count() != 0);
        let issued = items
            .into_iter()
            .enumerate()
            .map(|(position, item)| {
                if item.retention() != Retention::Session || aliases.contains_key(&(key, position))
                {
                    return Err(Error::Invalid);
                }
                let state = Arc::new(AtomicU8::new(AVAILABLE));
                aliases.insert((key, position), Arc::downgrade(&state));
                Ok(self.issuer.issue(
                    item,
                    Some(Publication {
                        key,
                        position,
                        recordable,
                        state,
                    }),
                )?)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Selection::new(issued)?.into())
    }

    pub(crate) fn suspend(&self, key: Uuid, position: usize) {
        if let Some(state) = self
            .aliases
            .lock()
            .unwrap()
            .get(&(key, position))
            .and_then(Weak::upgrade)
        {
            let _ =
                state.compare_exchange(AVAILABLE, SUSPENDED, Ordering::AcqRel, Ordering::Acquire);
        }
    }
    pub(crate) fn resolve(&self, key: Uuid, position: usize, deleted: bool) {
        if let Some(state) = self
            .aliases
            .lock()
            .unwrap()
            .get(&(key, position))
            .and_then(Weak::upgrade)
        {
            if deleted {
                state.store(DELETED, Ordering::Release);
            } else {
                let _ = state.compare_exchange(
                    SUSPENDED,
                    AVAILABLE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
    }

    /// Reserve a version before any storage read. A concurrent deletion can
    /// now suspend a reader even if that reader has not finished decoding.
    fn version_state(&self, key: VersionKey) -> Result<Arc<AtomicU8>, Error> {
        let reference = key.0;
        let mut versions = self.versions.lock().map_err(|_| Error::Retired)?;
        if versions.holds.contains_key(&reference.id())
            || versions.deleted.contains(&reference.id())
        {
            return Err(Error::Stale);
        }
        if let Some(state) = versions.issued.get(&key).and_then(Weak::upgrade) {
            return Ok(state);
        }
        if versions.issued.len() == versions.issued.capacity() {
            versions.issued.retain(|_, v| v.strong_count() != 0);
        }
        let state = Arc::new(AtomicU8::new(AVAILABLE));
        versions.issued.insert(key, Arc::downgrade(&state));
        Ok(state)
    }

    /// Synchronous commands already hold the displayed value. Reuse its
    /// deletion state without reloading the material or probing its files.
    pub(crate) fn member_available(
        &self,
        reference: ContentRef,
        event: Uuid,
        index: usize,
    ) -> bool {
        self.version_state((reference, Some((event, index))))
            .is_ok_and(|state| state.load(Ordering::Acquire) == AVAILABLE)
    }

    pub(crate) fn suspend_records(&self, ids: &[Uuid]) -> Result<(), Error> {
        let mut versions = self.versions.lock().map_err(|_| Error::Retired)?;
        for &id in ids {
            *versions.holds.entry(id).or_default() += 1;
        }
        for ((reference, _), handle) in &versions.issued {
            if versions.holds.contains_key(&reference.id())
                && let Some(state) = handle.upgrade()
            {
                let _ = state.compare_exchange(
                    AVAILABLE,
                    SUSPENDED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
        Ok(())
    }

    pub(crate) fn release_records(&self, ids: &[Uuid]) {
        let mut versions = self.versions.lock().unwrap();
        for id in ids {
            if let Some(holds) = versions.holds.get_mut(id) {
                *holds = holds.saturating_sub(1);
            }
        }
    }

    pub(crate) fn unresolved_records(&self) -> bool {
        !self.versions.lock().unwrap().holds.is_empty()
    }

    /// Called on the Tasks owner thread. No lock crosses a storage read.
    /// Check exact event membership or version existence, not currentness. A
    /// rolled back delete must preserve a previously frozen version.
    pub(crate) fn reconcile_records(&self, live: &Live) -> Result<(), Error> {
        let (ids, refs) = {
            let versions = self.versions.lock().map_err(|_| Error::Retired)?;
            let ids = versions
                .holds
                .iter()
                .filter_map(|(&id, &n)| (n == 0).then_some(id))
                .collect::<HashSet<_>>();
            if ids.is_empty() {
                return Ok(());
            }
            let refs = versions
                .issued
                .keys()
                .filter(|(r, _)| ids.contains(&r.id()))
                .copied()
                .collect::<Vec<_>>();
            (ids, refs)
        };
        let (deleted, missing) = live.read(|db, _| {
            let mut deleted = HashSet::new();
            for &id in &ids {
                if db.current(id)?.is_none() {
                    deleted.insert(id);
                }
            }
            let mut missing = HashSet::new();
            for &key @ (reference, member) in &refs {
                let exists = match member {
                    Some((event, index)) => db.member(reference, event, index)?.is_some(),
                    None => db.read_revision(reference)?.is_some(),
                };
                if !exists {
                    missing.insert(key);
                }
            }
            Ok((deleted, missing))
        })?;
        let mut versions = self.versions.lock().map_err(|_| Error::Retired)?;
        for key in refs {
            if versions.holds.get(&key.0.id()) == Some(&0)
                && let Some(state) = versions.issued.get(&key).and_then(Weak::upgrade)
            {
                let next = if missing.contains(&key) {
                    DELETED
                } else {
                    AVAILABLE
                };
                let _ =
                    state.compare_exchange(SUSPENDED, next, Ordering::AcqRel, Ordering::Acquire);
            }
        }
        for id in ids {
            if versions.holds.get(&id) == Some(&0) {
                versions.holds.remove(&id);
                if deleted.contains(&id) {
                    versions.deleted.insert(id);
                }
            }
        }
        versions.issued.retain(|_, v| v.strong_count() != 0);
        Ok(())
    }

    fn issue_version(&self, item: Selected, state: Arc<AtomicU8>) -> Result<Selected, Error> {
        let item = self.issuer.issue_version(item, state)?;
        item.valid().then_some(item).ok_or(Error::Stale)
    }

    /// The caller must hold the matching successful storage publication.
    pub(crate) fn certified(&self, item: Selected) -> Result<Selection, Error> {
        if item.retention() != Retention::Library || item.issued() {
            return Err(Error::Denied);
        }
        let state = self.version_state((item.reference(), item.event().zip(item.member())))?;
        Ok(Selection::from(self.issue_version(item, state)?))
    }

    pub(crate) fn persisted(
        &self,
        live: &Live,
        reference: ContentRef,
        event: Option<Uuid>,
        member: Option<usize>,
    ) -> Result<Selected, Error> {
        let state =
            self.version_state((reference, event.map(|id| (id, member.unwrap_or_default()))))?;
        let item = sources::stored(live, reference, event, member)?;
        self.issue_version(item, state)
    }
    pub(crate) fn stored(&self, live: &Live, refs: &[ContentRef]) -> Result<Results, Error> {
        #[cfg(test)]
        if self.fail_readback.load(Ordering::Acquire) {
            return Err(Error::Storage(-10));
        }
        if refs.is_empty() {
            return Ok(Results::default());
        }
        let items = refs
            .iter()
            .map(|r| self.persisted(live, *r, None, None))
            .collect::<Result<Vec<_>, _>>()?;
        let input = Selection::new(items)?;
        self.check(live, &input)?;
        Ok(input.into())
    }

    /// Recheck the material, not the source view. Once admitted, closing
    /// that view cannot revoke a request, while deletion still must.
    pub(crate) fn check(&self, live: &Live, input: &Selection) -> Result<(), Error> {
        self.validate(live, input, false)
    }
    pub(crate) fn frozen(&self, live: &Live, input: &Selection) -> Result<(), Error> {
        self.validate(live, input, true)
    }
    fn validate(&self, live: &Live, input: &Selection, frozen: bool) -> Result<(), Error> {
        if !self.issuer.owns(input) {
            return Err(Error::Stale);
        }
        if input
            .items()
            .iter()
            .any(|s| s.reference().version().is_some())
        {
            live.read(|db, _| {
                for item in input
                    .items()
                    .iter()
                    .filter(|s| s.reference().version().is_some())
                {
                    if frozen {
                        db.validate_frozen_input(item)?;
                    } else {
                        db.validate_input(item)?;
                    }
                }
                Ok(())
            })
            .map_err(|code| {
                if code == andthen_storage::VOLUME_STALE {
                    Error::Stale
                } else {
                    Error::Storage(code)
                }
            })?;
        }
        for item in input.items() {
            if let Some((key, position)) = item.revocation_target()
                // An in-process deletion suspends the shared permit before
                // storage is touched. Offline frozen bytes remain usable.
                && matches!(live.output_state(key, position),Ok(OutputState::Deleted))
            {
                self.resolve(key, position, true);
                return Err(Error::Stale);
            }
        }
        input.valid().then_some(()).ok_or(Error::Stale)
    }

    pub(crate) fn reserve_pixels(&self, bytes: usize) -> Result<Reservation, Error> {
        Reservation::take(&self.lent, bytes, 256 * 1024 * 1024)
    }

    pub(crate) fn enter_handler(&self) -> Result<Reservation, Error> {
        Reservation::take(&self.handlers, 1, 4)
    }
    #[cfg(test)]
    pub(crate) fn loaned_bytes(&self) -> usize {
        self.lent.load(Ordering::Acquire)
    }
    pub(crate) fn borrow(
        &self,
        live: &Live,
        binding: &execution::Verified<'_>,
        index: usize,
    ) -> Result<Lease, Error> {
        let pool = media::transform::Pool::new(self, Default::default());
        self.borrow_for(live, binding, index, &pool)
    }
    pub(crate) fn borrow_for(
        &self,
        live: &Live,
        binding: &execution::Verified<'_>,
        index: usize,
        pool: &media::transform::Pool,
    ) -> Result<Lease, Error> {
        let item = binding.authorized_slot(index)?.clone();
        let input = Selection::from(item.clone());
        self.frozen(live, &input)?;
        let mut images = Vec::new();
        let rendered = (item.representation() == Representation::RenderedImage)
            .then(|| media::render_with(live, &item, Some(pool), &mut images))
            .transpose()?;
        self.frozen(live, &input)?;
        Ok(Lease {
            _reservation: self.reserve_pixels(item.text().map_or(0, str::len))?,
            _images: images,
            item,
            rendered,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text() -> Selected {
        Revision::text(
            ContentRef::session(Uuid::new_v4()).unwrap(),
            Origin::Import,
            Retention::Session,
            "重复",
        )
        .select()
    }

    #[test]
    fn views_expire_independently_of_an_admitted_material() {
        let tasks = Tasks::with_directory(Vec::new());
        let forged = Selection::from(text());
        assert!(tasks.open(std::slice::from_ref(&forged)).is_err());
        let input = tasks.content.accept(forged).unwrap();
        assert!(!Content::default().owns(&input));
        let view = tasks.open(&[input]).unwrap();
        let pick = view.row(view.rows().next().unwrap().0);
        let positions = [pick.clone(), pick];
        let chosen = tasks.pick(&positions).unwrap();
        assert_eq!(chosen.items().len(), 2);
        let second = tasks.pick(&positions).unwrap();
        assert!(!chosen.same_instance(&second));
        assert!(chosen.same_inputs(&second));
        drop(view);
        assert!(tasks.pick(&positions).is_err());
        assert!(!tasks.content.owns(&chosen));
        assert!(chosen.valid());
    }

    #[test]
    fn picking_a_result_set_preserves_order_and_duplicates_and_expires_together() {
        let tasks = Tasks::default();
        let inputs = ["乙", "甲", "乙"].map(|s| tasks.temporary(s, Origin::Operation));
        let view = tasks.open(&inputs).unwrap();
        let positions = view.picks();
        let selection = tasks.pick(&positions).unwrap();
        assert_eq!(
            selection
                .items()
                .iter()
                .map(|i| i.text().unwrap())
                .collect::<Vec<_>>(),
            ["乙", "甲", "乙"]
        );
        assert!(tasks.pick(&[view.row(Uuid::new_v4())]).is_err());
        view.invalidate();
        assert!(tasks.pick(&positions).is_err());
    }

    #[test]
    fn deleting_one_publication_revokes_only_its_aliases_permanently() {
        let content = Content::default();
        let key = Uuid::new_v4();
        let published = content.pending(key, vec![text(), text()]).unwrap();
        let first = published.select(&[0, 0]).unwrap();
        let other = published.select(&[1]).unwrap();
        content.suspend(key, 0);
        assert!(!first.valid());
        assert!(other.valid());
        content.resolve(key, 0, false);
        assert!(first.valid());
        content.resolve(key, 0, true);
        content.resolve(key, 0, false);
        assert!(!first.valid());
        assert!(other.valid());
    }
}
