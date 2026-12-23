//! Version descriptors are data. Only the issuing workspace can recognize
//! its own authority. A generation never revives after its last owner closes.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

pub(super) fn next() -> u64 {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    SERIAL
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
        .expect("content identities exhausted")
}

#[derive(Clone)]
pub struct Authority(u64, Arc<AtomicU64>);

/// Permission for one purpose at acquisition. A later grant never revives
/// authority over an older snapshot.
#[derive(Clone)]
pub struct RecognitionGrant {
    epoch: Arc<AtomicU64>,
    generation: u64,
}
impl RecognitionGrant {
    pub fn valid(&self) -> bool {
        self.generation.is_multiple_of(2) && self.epoch.load(Ordering::Acquire) == self.generation
    }
}

impl Default for Authority {
    fn default() -> Self {
        Self(next(), Arc::new(AtomicU64::new(0)))
    }
}

#[derive(Clone)]
pub struct Publication {
    pub key: Uuid,
    pub position: usize,
    pub state: Arc<AtomicU8>,
    /// True only when the frozen payload can be reconciled byte for byte.
    pub recordable: bool,
}

#[derive(Clone)]
pub(super) struct Proof {
    issuer: u64,
    uses: UseGrant,
    publication: Option<(Uuid, usize)>,
    recordable: bool,
    state: Option<Arc<AtomicU8>>,
    view: Option<(Arc<AtomicU64>, u64)>,
}

/// Live restrictions that follow a copied representation. Holding them
/// retains neither the material nor its view, event or publication.
#[derive(Clone)]
pub struct UseGrant {
    recognition: RecognitionGrant,
    sources: Vec<Arc<AtomicBool>>,
    restrictions: Vec<(Permission, Arc<AtomicBool>)>,
}

impl From<RecognitionGrant> for UseGrant {
    fn from(recognition: RecognitionGrant) -> Self {
        Self {
            recognition,
            sources: Vec::new(),
            restrictions: Vec::new(),
        }
    }
}

impl UseGrant {
    pub fn recognition(&self) -> &RecognitionGrant {
        &self.recognition
    }
    pub fn can_recognize(&self) -> bool {
        self.recognition.valid() && self.allows(Permission::Process)
    }
    fn active(&self) -> bool {
        self.sources.iter().all(|flag| flag.load(Ordering::Acquire))
    }
    pub fn allows(&self, purpose: Permission) -> bool {
        self.active()
            && self
                .restrictions
                .iter()
                .all(|(kind, flag)| *kind != purpose || flag.load(Ordering::Acquire))
    }
}

impl Authority {
    pub fn recognition(&self) -> RecognitionGrant {
        RecognitionGrant {
            epoch: self.1.clone(),
            generation: self.1.load(Ordering::Acquire),
        }
    }
    pub fn set_recognition_allowed(&self, allowed: bool) -> Result<(), Error> {
        let current = self.1.load(Ordering::Acquire);
        if current.is_multiple_of(2) != allowed {
            self.1.store(
                current.checked_add(1).ok_or(Error::Identity)?,
                Ordering::Release,
            );
        }
        Ok(())
    }
    pub fn restrict_uses(
        &self,
        mut item: Selected,
        original: &UseGrant,
    ) -> Result<Selected, Error> {
        let proof = item.proof.as_mut().ok_or(Error::Identity)?;
        if proof.issuer != self.0
            || !Arc::ptr_eq(&self.1, &original.recognition.epoch)
            || !original.active()
        {
            return Err(Error::Identity);
        }
        if !original.recognition.valid() {
            proof.uses.recognition = original.recognition.clone()
        }
        proof.uses.sources.extend_from_slice(&original.sources);
        proof
            .uses
            .restrictions
            .extend_from_slice(&original.restrictions);
        Ok(item)
    }

    /// Each source and transfer supplies its own one-way liveness flag.
    /// Sharing, rebinding and closing a view cannot drop those restrictions.
    pub fn restrict_source(
        &self,
        mut item: Selected,
        active: Arc<AtomicBool>,
    ) -> Result<Selected, Error> {
        if item.issuer() != Some(self.0) || !item.valid() || !active.load(Ordering::Acquire) {
            return Err(Error::Identity);
        }
        item.proof
            .as_mut()
            .ok_or(Error::Identity)?
            .uses
            .sources
            .push(active);
        Ok(item)
    }

    /// A use can be revoked independently of the source lifetime. The
    /// issuer creates a fresh flag for each grant, never resetting old ones.
    pub fn restrict_use(
        &self,
        mut item: Selected,
        purpose: Permission,
        active: Arc<AtomicBool>,
    ) -> Result<Selected, Error> {
        if item.issuer() != Some(self.0) || !item.valid() {
            return Err(Error::Identity);
        }
        item.proof
            .as_mut()
            .ok_or(Error::Identity)?
            .uses
            .restrictions
            .push((purpose, active));
        Ok(item)
    }

    pub fn issue(
        &self,
        mut item: Selected,
        publication: Option<Publication>,
    ) -> Result<Selected, Error> {
        if item.proof.is_some() || publication.as_ref().is_some_and(|p| p.key.is_nil()) {
            return Err(Error::Identity);
        }
        item.proof = Some(Proof {
            issuer: self.0,
            uses: self.recognition().into(),
            recordable: publication.as_ref().is_some_and(|p| p.recordable),
            publication: publication.as_ref().map(|p| (p.key, p.position)),
            state: publication.map(|p| p.state),
            view: None,
        });
        Ok(item)
    }

    /// Persistent readers of the same version, occurrence and member share one revocation
    /// state, independently of the publication key of any temporary alias.
    pub fn issue_version(&self, item: Selected, state: Arc<AtomicU8>) -> Result<Selected, Error> {
        if item.reference().version().is_none() {
            return Err(Error::Identity);
        }
        let mut item = self.issue(item, None)?;
        item.proof.as_mut().ok_or(Error::Identity)?.state = Some(state);
        Ok(item)
    }

    pub fn pick(
        &self,
        mut item: Selected,
        view: Arc<AtomicU64>,
        revision: u64,
    ) -> Result<Selected, Error> {
        let proof = item.proof.as_mut().ok_or(Error::Identity)?;
        if proof.issuer != self.0 || revision == 0 || view.load(Ordering::Acquire) != revision {
            return Err(Error::Identity);
        }
        proof.view = Some((view, revision));
        Ok(item)
    }
    pub fn owns_result(&self, item: &Selected) -> bool {
        item.issuer() == Some(self.0) && item.valid()
    }
    pub fn owns(&self, input: &Selection) -> bool {
        input
            .items()
            .iter()
            .all(|item| item.issuer() == Some(self.0) && item.valid())
    }
}

impl Selected {
    /// A persisted job may not replace these live grants with library access
    /// after restart, even if the grants were valid at staging time.
    pub fn requires_grant(&self, purpose: Permission) -> bool {
        self.use_grant().is_some_and(|proof| {
            !proof.sources.is_empty() || proof.restrictions.iter().any(|(kind, _)| *kind == purpose)
        })
    }
    pub fn allows(&self, purpose: Permission) -> bool {
        self.live_version() && self.use_grant().is_none_or(|grant| grant.allows(purpose))
    }
    pub fn use_grant(&self) -> Option<&UseGrant> {
        self.proof.as_ref().map(|proof| &proof.uses)
    }
    pub fn recognition_allowed(&self) -> bool {
        self.recognition_grant().is_none_or(RecognitionGrant::valid)
    }
    pub fn recognition_grant(&self) -> Option<&RecognitionGrant> {
        self.use_grant().map(UseGrant::recognition)
    }

    pub(super) fn issuer(&self) -> Option<u64> {
        self.proof.as_ref().map(|p| p.issuer)
    }
    pub fn issued(&self) -> bool {
        self.proof.is_some()
    }
    pub fn current(&self) -> bool {
        self.valid()
            && self
                .proof
                .as_ref()
                .and_then(|p| p.view.as_ref())
                .is_none_or(|(view, revision)| view.load(Ordering::Acquire) == *revision)
    }
    /// A deletion hold can still be rolled back. Only a confirmed
    /// tombstone releases the dependent delivery responsibility.
    pub fn deleted(&self) -> bool {
        self.proof
            .as_ref()
            .and_then(|p| p.state.as_ref())
            .is_some_and(|state| state.load(Ordering::Acquire) == 2)
    }
    pub fn valid(&self) -> bool {
        self.live_version() && self.use_grant().is_none_or(UseGrant::active)
    }
    fn live_version(&self) -> bool {
        self.proof.as_ref().is_none_or(|proof| {
            proof
                .state
                .as_ref()
                .is_none_or(|state| state.load(Ordering::Acquire) == 0)
        })
    }
    pub fn publication(&self) -> Option<(Uuid, usize)> {
        let proof = self.proof.as_ref()?;
        proof.publication.filter(|_| proof.recordable)
    }
    /// A revocation address alone grants no right to log a delivery.
    pub fn revocation_target(&self) -> Option<(Uuid, usize)> {
        self.proof.as_ref()?.publication
    }
    pub fn with_ocr(
        mut self,
        text: impl Into<Arc<str>>,
        protection: Option<&[u8]>,
    ) -> Result<Self, Error> {
        if self.proof.is_some()
            || self.ocr.is_some()
            || self.representation != Representation::RenderedImage
        {
            return Err(Error::Representation);
        }
        let text = text.into();
        let asset = self.asset().ok_or(Error::Representation)?;
        let revision = ocr_revision(self.reference(), &asset.digest, &text, protection);
        self.ocr = Some((text, revision));
        Ok(self)
    }
    pub fn ocr(&self) -> Option<&str> {
        if !self.supports(Representation::OcrText) {
            return None;
        }
        let (text, _) = self.ocr.as_ref()?;
        match self.range.clone() {
            Some(range) => text.get(range),
            None => Some(text),
        }
    }
    /// Frozen validation needs the original field to check its revision,
    /// while consumers can only borrow the selected fragment.
    pub fn matches_ocr(&self, digest: &str, protection: Option<&[u8]>) -> bool {
        self.ocr.as_ref().is_some_and(|(text, revision)| {
            *revision == ocr_revision(self.reference(), digest, text, protection)
        })
    }
    pub fn ocr_revision(&self) -> Option<[u8; 32]> {
        self.ocr.as_ref().map(|(_, revision)| *revision)
    }
}

/// A recognition result may change independently of the rendered version.
pub fn ocr_revision(
    reference: ContentRef,
    digest: &str,
    text: &str,
    protection: Option<&[u8]>,
) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(reference.id().as_bytes());
    hash.update(reference.version().unwrap_or_default().to_le_bytes());
    hash.update([u8::from(protection.is_some())]);
    for value in [
        digest.as_bytes(),
        text.as_bytes(),
        protection.unwrap_or_default(),
    ] {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value);
    }
    hash.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::access::{Access, Purpose};

    #[test]
    fn independent_grants_and_origin_positions_survive_rebinding() {
        let issuer = Authority::default();
        let item = issuer
            .issue(
                Revision::text(
                    ContentRef::new(Uuid::from_u128(111), 1).unwrap(),
                    Origin::Import,
                    Retention::Library,
                    "text",
                )
                .select(),
                None,
            )
            .unwrap();
        let other = Revision::text(
            ContentRef::new(Uuid::from_u128(222), 1).unwrap(),
            Origin::Import,
            Retention::Library,
            "other",
        )
        .select();
        let other = issuer.issue(other, None).unwrap();
        assert!(Selection::bound(vec![item.clone(), other], vec![0, 0]).is_err());
        assert!(Selection::bound(vec![item.clone()], vec![]).is_err());
        let active = Arc::new(AtomicBool::new(true));
        let transfer = Arc::new(AtomicBool::new(true));
        let save = Arc::new(AtomicBool::new(true));
        let model = Arc::new(AtomicBool::new(true));
        let board = Arc::new(AtomicBool::new(true));
        assert!(!item.requires_grant(Permission::Save));
        let source = issuer.restrict_source(item, active.clone()).unwrap();
        assert!(source.requires_grant(Permission::Save));
        let item = issuer
            .restrict_source(source.clone(), transfer.clone())
            .unwrap();
        let item = issuer
            .restrict_use(item, Permission::Save, save.clone())
            .unwrap();
        let item = issuer
            .restrict_use(item, Permission::Model, model.clone())
            .unwrap();
        let item = issuer
            .restrict_use(item, Permission::Clipboard, board.clone())
            .unwrap();
        let items = vec![item.clone(), item];
        let uses = Selection::bound(items.clone(), vec![0, 0]).unwrap();
        assert!(!uses.same_inputs(&Selection::new(items).unwrap()));
        assert!(Access::publish(&uses, Purpose::Ai).is_ok());
        board.store(false, Ordering::Release);
        assert!(!uses.allows(Permission::Clipboard));
        assert!(uses.allows(Permission::Model));
        model.store(false, Ordering::Release);
        assert!(Access::publish(&uses, Purpose::Ai).is_err());
        assert_eq!(
            Access::publish(&uses, Purpose::Derived)
                .unwrap()
                .retention(),
            Retention::Library
        );
        save.store(false, Ordering::Release);
        assert!(Access::publish(&uses, Purpose::SaveSelected).is_err());
        assert_eq!(
            Access::publish(&uses, Purpose::Derived)
                .unwrap()
                .retention(),
            Retention::Session
        );
        transfer.store(false, Ordering::Release);
        assert!(!uses.valid());
        assert!(source.valid());
        active.store(false, Ordering::Release);
        assert!(!source.valid());
        assert!(source.requires_grant(Permission::Save));
    }
}
