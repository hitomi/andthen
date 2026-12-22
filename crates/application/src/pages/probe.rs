//! A hint is evidence about the selected composite and its exact mask,
//! never just a property of the source digest or a filename.
use super::{Card, Library, delivery::Job};
use std::sync::Arc;
use uuid::Uuid;

pub(super) struct Probe {
    image: Arc<Card>,
    token: Uuid,
    found: bool,
}

pub enum Hint {
    Idle,
    Cancel,
    Detected(String),
    Inspect(Uuid),
}

pub struct Reader {
    job: Job,
    image: Arc<Card>,
}

pub struct Input {
    reader: Reader,
    bytes: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
}
impl Reader {
    pub fn load(self) -> Option<Input> {
        let bytes = self.job.preview_bytes(true).ok()??;
        Some(Input {
            markup: self.image.payload.markup.as_deref().map(Arc::from),
            reader: self,
            bytes: bytes.into(),
        })
    }
}
impl Input {
    pub fn pixels(&self) -> Arc<[u8]> {
        self.bytes.clone()
    }
    pub fn markup(&self) -> Option<Arc<[u8]>> {
        self.markup.clone()
    }
    pub fn validate(self) -> bool {
        self.reader.job.verify_preview(true).is_ok()
    }
}

impl Library {
    pub fn code_hint(&self) -> Hint {
        let mut slot = self.probe.borrow_mut();
        let Some(card) = self
            .active_card()
            .filter(|card| card.picture && !card.offline)
        else {
            return if slot.take().is_some() {
                Hint::Cancel
            } else {
                Hint::Idle
            };
        };
        if let Some(active) = slot.as_mut()
            && (Arc::ptr_eq(&card, &active.image) || active.image.same_picture(&card))
        {
            active.image = card;
            return if active.found {
                Hint::Detected(active.image.id.clone())
            } else {
                Hint::Idle
            };
        }
        let token = Uuid::new_v4();
        *slot = Some(Probe {
            image: card,
            token,
            found: false,
        });
        Hint::Inspect(token)
    }

    fn probe_current(&self, token: Uuid) -> Option<Arc<Card>> {
        let current = self.active_card()?;
        let slot = self.probe.borrow();
        let owner = slot.as_ref()?;
        (owner.token == token
            && (Arc::ptr_eq(&current, &owner.image) || owner.image.same_picture(&current)))
        .then_some(current)
    }
    pub fn probe_reader(&self, token: Uuid) -> Option<Reader> {
        let image = self.probe_current(token)?;
        let job = Job::preview(crate::workspace::DesktopWorkspace::store()?, image.clone());
        Some(Reader { job, image })
    }
    pub fn probe_active(&self, token: Uuid) -> bool {
        self.probe_current(token).is_some()
    }
    pub fn mark_code(&self, token: Uuid) -> bool {
        if !self.probe_active(token) {
            return false;
        }
        let mut slot = self.probe.borrow_mut();
        let Some(probe) = slot.as_mut() else {
            return false;
        };
        probe.found = true;
        true
    }
}
