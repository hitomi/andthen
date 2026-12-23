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
pub struct Authority(u64);

impl Default for Authority {
    fn default() -> Self {
        Self(next())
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
    publication: Option<(Uuid, usize)>,
    recordable: bool,
    state: Option<Arc<AtomicU8>>,
    view: Option<(Arc<AtomicU64>, u64)>,
}

impl Authority {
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
    fn selection_preserves_positions_and_version_across_view_changes() {
        let issuer = Authority::default();
        let state = Arc::new(AtomicU8::new(0));
        let item = issuer
            .issue_version(
                Revision::text(
                    ContentRef::new(Uuid::from_u128(111), 1).unwrap(),
                    Origin::Import,
                    Retention::Library,
                    "text",
                )
                .select(),
                state.clone(),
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
        let view = Arc::new(AtomicU64::new(2));
        let picked = issuer.pick(item.clone(), view.clone(), 2).unwrap();
        let items = vec![picked.clone(), picked.clone()];
        let uses = Selection::bound(items.clone(), vec![0, 0]).unwrap();
        assert!(!uses.same_inputs(&Selection::new(items).unwrap()));
        assert!(issuer.owns(&uses));
        assert!(!Authority::default().owns(&uses));
        let admitted = Access::publish(&uses, Purpose::Derived).unwrap();
        assert_eq!(admitted.retention(), Retention::Library);

        view.store(3, Ordering::Release);
        assert!(!picked.current());
        assert!(item.current() && admitted.inputs().valid());
        state.store(1, Ordering::Release);
        assert!(!admitted.inputs().valid() && !picked.deleted());
        assert!(Access::publish(&uses, Purpose::SaveSelected).is_err());
        state.store(0, Ordering::Release);
        assert!(admitted.inputs().valid() && !picked.current());
        state.store(2, Ordering::Release);
        assert!(item.deleted() && !issuer.owns(&uses));
        assert!(Access::publish(&uses, Purpose::Ai).is_err());
    }
}
