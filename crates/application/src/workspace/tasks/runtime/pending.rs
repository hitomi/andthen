//! Owners publish immutable actions. The workspace validates the scope and
//! current ticket, then calls the owner without keeping a registry borrow.
use super::*;
use crate::delivery::ExportFolder;

type Abandon = fn(&Tasks, Pending) -> Result<(), Error>;
type Retry = fn(&Rc<Tasks>, Pending, Option<ExportFolder>) -> Result<Option<Subscription>, Error>;
pub(crate) struct Actions {
    pub label: (&'static str, &'static str),
    pub retry: Option<Retry>,
    pub abandon: Option<Abandon>,
    pub folder: bool,
}

#[derive(Clone, Copy)]
pub struct Pending {
    scope: Uuid,
    pub(crate) key: Uuid,
    pub(crate) token: Uuid,
    pub(crate) slot: Option<u32>,
    actions: &'static Actions,
}
impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Pending")
            .field(&self.key)
            .field(&self.slot)
            .finish()
    }
}
impl PartialEq for Pending {
    fn eq(&self, other: &Self) -> bool {
        (self.scope, self.key, self.token, self.slot)
            == (other.scope, other.key, other.token, other.slot)
            && self.handled_by(other.actions)
    }
}
impl Eq for Pending {}
impl Pending {
    pub(crate) fn new(owner: &Tasks, key: Uuid, token: Uuid, actions: &'static Actions) -> Self {
        Self {
            scope: owner.scope,
            key,
            token,
            slot: None,
            actions,
        }
    }
    pub(crate) fn handled_by(&self, actions: &'static Actions) -> bool {
        std::ptr::eq(self.actions, actions)
    }
    pub fn execution(self) -> Option<ExecutionId> {
        self.handled_by(&SAVE).then_some(ExecutionId(self.key))
    }
    pub fn needs_folder(self) -> bool {
        self.actions.folder
    }
    pub fn can_retry(self) -> bool {
        self.actions.retry.is_some()
    }
    pub fn can_abandon(self) -> bool {
        self.actions.abandon.is_some()
    }
    pub fn label(self, english: bool) -> String {
        let (zh, en) = self.actions.label;
        let mut label = format!(
            "{} · {}",
            if english { en } else { zh },
            &self.key.simple().to_string()[..8]
        );
        if let Some(slot) = self.slot {
            label.push_str(&format!(" #{}", u64::from(slot) + 1));
        }
        label
    }
    pub(crate) fn check(self, owner: &Tasks) -> Result<(), Error> {
        owner.check_open()?;
        if owner.scope != self.scope {
            return Err(Error::Retired);
        }
        if !owner.pending().contains(&self) {
            return Err(Error::Stale);
        }
        Ok(())
    }
}
static SAVE: Actions = Actions {
    label: (
        "保存失败，结果仍在此工作区",
        "Save failed. The result is still in this workspace.",
    ),
    retry: Some(|owner, item, _| {
        let id = item.execution().ok_or(Error::Stale)?;
        owner.queue(owner.retry_save(id)?, None).map(Some)
    }),
    abandon: Some(Tasks::discard_save),
    folder: false,
};
impl Tasks {
    pub fn pending(&self) -> Vec<Pending> {
        self.drain();
        let mut list = self
            .executions
            .borrow()
            .iter()
            .filter(|(_, entry)| matches!(entry.state, State::PendingSave(_)))
            .map(|(&id, entry)| {
                Pending::new(self, id.0, Uuid::from_u128(entry.sequence.into()), &SAVE)
            })
            .collect::<Vec<_>>();
        self.deliveries.borrow().append_pending(self, &mut list);
        self.history.append_pending(self, &mut list);
        self.captures.append_pending(self, &mut list);
        self.content.imports.append_pending(self, &mut list);
        crate::pins::registry::managed::append_pending(self, &mut list);
        list.sort_by_key(|item| (item.key, item.slot));
        list
    }
    pub fn retry(self: &Rc<Self>, item: Pending) -> Result<Option<Subscription>, Error> {
        self.resume_at(item, None)
    }
    pub fn resume_at(
        self: &Rc<Self>,
        item: Pending,
        folder: Option<ExportFolder>,
    ) -> Result<Option<Subscription>, Error> {
        item.check(self)?;
        if item.needs_folder() != folder.is_some() {
            return Err(Error::Denied);
        }
        let result = (item.actions.retry.ok_or(Error::Denied)?)(self, item, folder)?;
        self.refresh();
        Ok(result)
    }
    pub fn abandon(&self, item: Pending) -> Result<(), Error> {
        item.check(self)?;
        (item.actions.abandon.ok_or(Error::Denied)?)(self, item)?;
        self.refresh();
        Ok(())
    }
    fn discard_save(&self, item: Pending) -> Result<(), Error> {
        let id = item.execution().ok_or(Error::Invalid)?;
        let mut table = self.executions.borrow_mut();
        let entry = table.get_mut(&id).ok_or(Error::Missing)?;
        let save = entry.publication.current().ok_or(Error::Stale)?;
        let live = self.live.get().ok_or(Error::Retired)?;
        live.abandon_publication(save.key)?;
        entry.state = State::Complete(save.ready.clone());
        entry.publication.release();

        entry.sequence += 1;
        if entry.disposable() {
            table.remove(&id);
        }
        drop(table);
        self.mailbox.notify();
        self.refresh();
        Ok(())
    }
}
