//! Workspace-owned storage operations. The same transaction spans file
//! selection, preparation, confirmation and commit, even if a window closes.
pub mod backup;
mod grants;
mod local;
pub use grants::Selections;
mod operation;
mod port;
mod report;
mod view;
use port::{Reading, Receipt, StorageCommand};
pub use port::{Reply, Request, Services};
use std::{
    cell::{Cell, RefCell},
    sync::Arc,
};
pub use view::{PendingSave, Restored, View, Volume};

pub const CAPACITIES: [i64; 7] = [1, 2, 4, 8, 16, 32, 64];

#[derive(Default)]
pub struct Manager {
    local: std::cell::OnceCell<Arc<local::Local>>,
    tasks: std::cell::OnceCell<std::rc::Weak<crate::workspace::tasks::Tasks>>,
    view: RefCell<Arc<View>>,
    transfer: RefCell<Option<Receipt>>,
    active: Cell<bool>,
    epoch: Cell<u64>,
    queued: Cell<bool>,
    waiting: RefCell<Option<async_channel::Sender<()>>>,
    include_restore: Cell<bool>,
    english: Cell<bool>,
}

impl Manager {
    pub fn snapshot(&self) -> Arc<View> {
        self.view.borrow().clone()
    }
    pub fn busy(&self) -> bool {
        self.view.borrow().busy
    }
    pub fn epoch(&self) -> u64 {
        self.epoch.get()
    }
    pub fn visible(&self) -> bool {
        self.active.get()
    }
    pub fn visibility(&self, visible: bool, english: bool) -> bool {
        self.english.set(english);
        if self.active.replace(visible) == visible {
            return false;
        }
        self.epoch.set(self.epoch.get().wrapping_add(1));
        visible
    }
    fn edit(&self, f: impl FnOnce(&mut View)) {
        f(Arc::make_mut(&mut self.view.borrow_mut()));
    }
    fn publish(&self, port: &impl Services) {
        if self.visible() {
            port.publish(self.snapshot());
        }
    }
    fn tr<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.english.get() { en } else { zh }
    }
    fn changed_error(&self) -> String {
        self.tr(
            "资料库或卷状态已变化，请刷新并重新核对。",
            "Library or volume changed. Refresh and check again.",
        )
        .into()
    }

    pub async fn refresh(&self, port: &impl Services, include_restoration: bool) {
        if include_restoration {
            self.include_restore.set(true);
        }
        if self.busy() || self.view.borrow().refreshing {
            self.queued.set(true);
            return;
        }
        if !self.visible() {
            return;
        }
        self.edit(|s| s.refreshing = true);
        self.publish(port);
        loop {
            self.queued.set(false);
            let restored = self.include_restore.replace(false);
            let mut reply = self.run_job(port, StorageCommand::Inventory).await;
            let restored_data = if restored && !self.snapshot().restored.is_empty() && !self.busy()
            {
                Some(self.run_job(port, StorageCommand::ReadRestored).await)
            } else {
                None
            };
            if self.busy() {
                self.edit(|s| s.refreshing = false);
                self.queued.set(true);
                if let Some(waiter) = self.waiting.take() {
                    let _ = waiter.try_send(());
                }
                return;
            }
            if self.queued.get() && self.visible() {
                if restored {
                    self.include_restore.set(true);
                }
                continue;
            }
            let report =
                restored_data.map(|data| self.report(data, &self.snapshot().restored, None));
            self.edit(|s| {
                s.refreshing = false;
                match report {
                    Some(Ok(data)) => s.restore(data),
                    Some(Err(issue)) if s.error.is_empty() => s.error = issue,
                    _ => {}
                }
                if let Some(Reading::Overview(data)) = reply.reading.take()
                    && reply.error.is_empty()
                {
                    s.update(
                        data,
                        reply,
                        self.transfer.borrow().as_ref(),
                        self.english.get(),
                    );
                } else {
                    s.loaded = false;
                    s.error = if reply.error.is_empty() {
                        self.changed_error()
                    } else {
                        reply.error
                    };
                }
            });
            self.publish(port);
            break;
        }
    }

    pub async fn dispatch(&self, port: &impl Services, command: &str, id: &str, value: &str) {
        let Some(op) = command.strip_prefix("storage.") else {
            return;
        };
        if !self.visible() {
            return;
        }
        if op == "refresh" {
            self.refresh(port, true).await;
            return;
        }
        if op == "dismiss" {
            self.edit(|s| {
                if !s.error.is_empty() {
                    s.error.clear()
                } else if !s.busy {
                    s.status.clear()
                }
            });
            self.publish(port);
            return;
        }
        if self.busy() {
            return;
        }
        if matches!(op, "volumes" | "backups") {
            self.edit(|s| s.backups = op == "backups");
            self.publish(port);
            return;
        }
        let snapshot = self.snapshot();
        if op == "show"
            || (op == "latest" && !snapshot.latest.is_empty())
            || (op == "openRestored" && !value.is_empty() && value == snapshot.restored)
        {
            let path = match op {
                "show" => &snapshot.path,
                "latest" => &snapshot.latest,
                _ => &snapshot.restored,
            };
            if !path.is_empty() {
                port.request(Request::Show {
                    path: path.clone(),
                    select: op == "latest",
                })
                .await;
            }
            return;
        }
        let Some(job) = operation::Job::resolve(&snapshot, op, id, value) else {
            return;
        };
        if snapshot.refreshing {
            // A refresh can never install a new inventory over an admitted
            // mutation. A second read after commit observes the resulting disk.
            self.queued.set(true);
        }
        let epoch = self.epoch.get();
        // A grant belongs to exactly one transaction. Wait for an in-flight
        // inventory to relinquish it before opening a panel or starting I/O.
        let drain = snapshot.refreshing.then(|| {
            let (tx, rx) = async_channel::bounded(1);
            self.waiting.replace(Some(tx));
            rx
        });
        self.edit(|s| {
            s.busy = true;
            s.error.clear();
            s.status = self.tr("正在核对所选内容…", "Checking selection…").into();
        });
        self.publish(port);
        if let Some(read) = drain {
            let _ = read.recv().await;
        }
        let result = if self.visible() && self.epoch() == epoch {
            self.execute(port, job, &snapshot, epoch).await
        } else {
            Err(String::new())
        };
        port.request(Request::Release).await;
        self.edit(|s| {
            s.busy = false;
            s.status.clear();
            match &result {
                Ok(done) => s.status.clone_from(&done.status),
                Err(issue) => s.error.clone_from(issue),
            }
        });
        self.publish(port);
        match result {
            Ok(done) if done.switch => {
                if self.epoch.get() == epoch {
                    port.request(Request::Switch {
                        path: snapshot.restored.clone(),
                    })
                    .await;
                }
                return;
            }
            Ok(done) if done.changed => {
                port.request(Request::Changed).await;
            }
            Err(ref issue) if issue.is_empty() && !self.queued.get() => return,
            _ => {}
        }
        self.refresh(port, true).await;
    }
}

#[cfg(test)]
pub(crate) mod tests;
