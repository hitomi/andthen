use super::*;
use crate::ai::{archive::FREE, session::Session};

#[repr(C)]
#[derive(Default)]
pub struct Binding {
    pub preferred_changed: bool,
    pub changed_target: bool,
    pub has_target: bool,
    pub available: bool,
}

impl Session {
    pub fn select_model(&self, book: &Book, id: Uuid) -> bool {
        if !book.available(id) || self.running.borrow().is_some() {
            return false;
        }
        self.target.set(Some(id));
        true
    }

    /// A template or default change may rebind an idle draft. A manual model
    /// change remains specific to the conversation and never starts a request.
    pub fn model_binding(&self, book: &Book, template: Uuid, apply: bool) -> Binding {
        let Ok(settings) = book.current.try_borrow() else {
            return Binding::default();
        };
        let pinned = if template.to_string() == FREE {
            None
        } else {
            let Some(entry) = settings.templates.iter().find(|e| e.enabled_as(template)) else {
                return Binding::default();
            };
            entry.preferred_model()
        };
        let preferred = pinned.or(settings.default);
        let previous = self.preferred.get();
        let journal = self.journal.borrow();
        if apply && journal.is_none() && self.running.borrow().is_none() {
            self.preferred.set(preferred);
            self.target.set(preferred);
        }
        let selected = self.target.get();
        Binding {
            preferred_changed: previous != preferred,
            changed_target: selected != journal.as_ref().and_then(|j| j.selected_model()),
            has_target: selected.is_some(),
            available: selected.is_none_or(|id| book.available(id)),
        }
    }
}
