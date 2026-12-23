//! A hint is evidence about the selected composite and its exact mask,
//! never just a property of the source digest or a filename.
use super::{
    Card, Library,
    delivery::{ActiveSource, Job},
};
use crate::{
    content::{Permission, Selected},
    workspace::DesktopWorkspace,
};
use andthen_core::content::RecognitionGrant;
use std::sync::Arc;
use uuid::Uuid;

pub(super) struct Probe {
    image: Arc<Card>,
    event: Option<Uuid>,
    grant: RecognitionGrant,
    token: Uuid,
    found: Option<Selected>,
}
impl Probe {
    fn matches(&self, card: &Arc<Card>, event: Option<Uuid>) -> bool {
        self.grant.valid()
            && self.event == event
            && (Arc::ptr_eq(card, &self.image) || self.image.same_picture(card))
            && self.found.as_ref().is_none_or(authorized)
    }
}

fn authorized(item: &Selected) -> bool {
    item.recognition_allowed() && item.allows(Permission::Process)
}

pub enum Hint {
    Idle,
    Cancel,
    Detected(String),
    Inspect(Uuid),
}

pub struct Input {
    token: Uuid,
    job: Job,
    item: Selected,
    bytes: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
}
impl Input {
    /// Recheck the actual event after the worker returns, before handing
    /// any bytes to the native reader.
    pub fn recognize<T>(&self, read: impl FnOnce(Arc<[u8]>, Option<Arc<[u8]>>) -> T) -> Option<T> {
        (DesktopWorkspace::library()?.probe_active(self.token) && authorized(&self.item))
            .then(|| read(self.bytes.clone(), self.markup.clone()))
    }
    pub fn validate(&self) -> bool {
        authorized(&self.item) && self.job.verify_preview(true).is_ok()
    }
}

impl Library {
    pub fn code_hint(&self) -> Hint {
        let mut slot = self.probe.borrow_mut();
        let Some((card, grant)) = self
            .active_card()
            .filter(|card| card.picture && !card.offline)
            .zip(DesktopWorkspace::application().map(|app| app.tasks.recognition_grant()))
            .filter(|(_, grant)| grant.valid())
        else {
            return if slot.take().is_some() {
                Hint::Cancel
            } else {
                Hint::Idle
            };
        };
        let event = self.copy_id(&card);
        if let Some(active) = slot.as_mut()
            && active.matches(&card, event)
        {
            active.image = card;
            return if active.found.is_some() {
                Hint::Detected(active.image.id.clone())
            } else {
                Hint::Idle
            };
        }
        let token = Uuid::new_v4();
        *slot = Some(Probe {
            image: card,
            event,
            grant,
            token,
            found: None,
        });
        Hint::Inspect(token)
    }

    fn probe_current(&self, token: Uuid) -> Option<Arc<Card>> {
        let current = self.active_card()?;
        let slot = self.probe.borrow();
        let owner = slot.as_ref()?;
        (owner.token == token && owner.matches(&current, self.copy_id(&current))).then_some(current)
    }
    pub fn probe_reader(
        &self,
        token: Uuid,
    ) -> Option<impl FnOnce() -> Option<Input> + Send + use<>> {
        let image = self.probe_current(token)?;
        let app = DesktopWorkspace::application()?;
        let grant = self.probe.borrow().as_ref()?.grant.clone();
        let reader = app.tasks.reader().ok()?;
        let select = ActiveSource::selected(self)?
            .selection_job(None, None)
            .ok()?;
        let job = Job::preview(app.store()?, image.clone());
        Some(move || {
            let input = select().ok()?;
            let item = input.single()?;
            if !grant.valid()
                || !authorized(item)
                || Some(&item.asset()?.digest) != image.payload.image.as_ref()
            {
                return None;
            }
            // The library card is a projection of the latest copy. Load the
            // seal and the pixels together from the selected member.
            let frame = reader.rendered(&input).ok()?;
            Some(Input {
                token,
                job,
                item: item.clone(),
                bytes: frame.pixels,
                markup: frame.markup,
            })
        })
    }
    pub fn probe_active(&self, token: Uuid) -> bool {
        self.probe_current(token).is_some()
    }
    pub fn mark_code(&self, input: Input) -> bool {
        if !self.probe_active(input.token) || !authorized(&input.item) {
            return false;
        }
        let mut slot = self.probe.borrow_mut();
        let Some(probe) = slot.as_mut() else {
            return false;
        };
        probe.found = Some(input.item);
        true
    }
}
