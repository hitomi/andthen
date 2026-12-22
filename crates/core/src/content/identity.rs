//! Version descriptors are data. Only the issuing workspace can recognize
//! its own authority. A generation never revives after its last owner closes.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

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
    recognition: RecognitionGrant,
    publication: Option<(Uuid, usize)>,
    recordable: bool,
    state: Option<Arc<AtomicU8>>,
    view: Option<(Arc<AtomicU64>, u64)>,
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
    pub fn restrict_recognition(
        &self,
        mut item: Selected,
        original: &RecognitionGrant,
    ) -> Result<Selected, Error> {
        let proof = item.proof.as_mut().ok_or(Error::Identity)?;
        if proof.issuer != self.0 || !Arc::ptr_eq(&self.1, &original.epoch) {
            return Err(Error::Identity);
        }
        if !original.valid() {
            proof.recognition = original.clone()
        }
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
            recognition: self.recognition(),
            recordable: publication.as_ref().is_some_and(|p| p.recordable),
            publication: publication.as_ref().map(|p| (p.key, p.position)),
            state: publication.map(|p| p.state),
            view: None,
        });
        Ok(item)
    }

    /// Persistent readers of the same exact version share one revocation
    /// state, independently of the publication key of any temporary alias.
    pub fn issue_version(&self, item: Selected, state: Arc<AtomicU8>) -> Result<Selected, Error> {
        if item.retention() != Retention::Library {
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
    pub fn recognition_allowed(&self) -> bool {
        self.proof
            .as_ref()
            .is_none_or(|proof| proof.recognition.valid())
    }
    pub fn recognition_grant(&self) -> Option<&RecognitionGrant> {
        self.proof.as_ref().map(|proof| &proof.recognition)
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
        self.proof
            .as_ref()
            .and_then(|p| p.state.as_ref())
            .is_none_or(|state| state.load(Ordering::Acquire) == 0)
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
        self.ocr.as_ref().map(|(text, _)| text.as_ref())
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
