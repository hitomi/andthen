//! Workspace-owned queue. The foreground receipt consumer outlives all
//! observing windows. Rejecting a job drops its guard back into the workspace.
use super::*;
use crate::{
    script::Runner,
    workspace::{Application, jobs},
};
use std::rc::Rc;

impl Application {
    pub fn save_selection(&self, selection: Selection) -> Result<Subscription, Error> {
        self.tasks.save_note(selection)
    }
    pub fn pin_selection(&self, selection: Selection) -> Result<Subscription, Error> {
        self.tasks.pin_at(selection, None)
    }
    /// A persistent view stays open while the target is mounting. Observe
    /// the final receipt even if the initiating control goes away.
    pub fn pin_from_view(&self, selection: Selection, english: bool) -> Result<(), Error> {
        let pin = self.pin_selection(selection)?;
        let scope = self.tasks.scope;
        if !jobs::task(async move {
            let result = pin.mounted().await;
            if !crate::workspace::DesktopWorkspace::application()
                .is_some_and(|app| app.tasks.scope == scope)
            {
                return Ok(());
            }
            result.map_err(|err| err.message(english))
        }) {
            return Err(Error::Retired);
        }
        Ok(())
    }
}
impl Tasks {
    pub(crate) fn save_note(self: &Rc<Self>, selection: Selection) -> Result<Subscription, Error> {
        let selection = self.bind(selection)?;
        let choice = self
            .menu(&selection)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::SaveNote))
            .ok_or(Error::Missing)?;
        self.invoke(Uuid::new_v4(), &choice, HashMap::new())
    }
}

impl Tasks {
    pub fn configure_worker(&self, worker: Option<Runner>) {
        self.worker.replace(worker);
    }
    /// Accept and schedule on the owning event loop. Neither a runnable
    /// nor a completion authority escapes into the window.
    pub fn dispatch(
        self: &Rc<Self>,
        intent: Uuid,
        choice: &Choice,
        selection: Selection,
        values: HashMap<String, String>,
        caps: &Capabilities,
    ) -> Result<Subscription, Error> {
        if !choice.definition.ordinary() {
            return Err(Error::Denied);
        }
        let Submission::Compute(run) = self.submit(intent, choice, selection, values, caps)? else {
            return Err(Error::Invalid);
        };
        let worker = self.worker.borrow().clone();
        self.queue(run, worker)
    }
    pub fn rerun_dispatch(
        self: &Rc<Self>,
        id: ExecutionId,
        intent: Uuid,
        caps: &Capabilities,
    ) -> Result<Subscription, Error> {
        let run = self.rerun(id, intent, caps)?;
        let worker = self.worker.borrow().clone();
        self.queue(run, worker)
    }
    pub fn begin_delivery(
        &self,
        intent: Uuid,
        choice: &Choice,
        selection: Selection,
        caps: &Capabilities,
    ) -> Result<Batch, Error> {
        if !matches!(
            choice.definition.implementation,
            catalog::Implementation::Delivery(_)
        ) {
            return Err(Error::Denied);
        }
        match self.submit(intent, choice, selection, HashMap::new(), caps)? {
            Submission::Delivery(batch) => Ok(batch),
            _ => Err(Error::Invalid),
        }
    }
    pub(crate) fn queue(
        self: &Rc<Self>,
        run: Run,
        runner: Option<Runner>,
    ) -> Result<Subscription, Error> {
        if run.scope != self.scope {
            return Err(Error::Retired);
        }
        let receiver = self.subscribe(run.id())?;
        let owner = self.clone();
        let runtime = jobs::runtime().ok_or(Error::Invalid)?;
        if !jobs::task(async move {
            let result = runtime
                .spawn_blocking(move || match runner {
                    Some(runner) => run.execute(&runner),
                    None => run.execute_builtin(),
                })
                .await;
            match result {
                Ok(completion) => {
                    let _ = owner.finish(completion);
                }
                Err(_) => owner.drain(),
            }
            owner.refresh();
            Ok(())
        }) {
            self.drain();
            return Err(Error::Retired);
        }
        Ok(receiver)
    }
}
