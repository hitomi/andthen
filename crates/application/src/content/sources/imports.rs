//! An intake owns the immutable acquisition before the writer starts. A
//! committed receipt only authorizes a read, even if that read later fails.
use super::*;

#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_NEXT_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

use andthen_storage::content::{CommitFact, Receipt};

#[derive(Clone)]
pub struct Committed {
    scope: Uuid,
    key: Uuid,
    pub(crate) removed: bool,
    rights: Option<Arc<SourceRights>>,
    // Retain the issued leases, never the writer, processor or its inputs.
    pub(crate) ready: Option<Results>,
}
impl std::fmt::Debug for Committed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Committed")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}
impl Committed {
    pub(crate) fn revoked(&self) -> bool {
        self.rights.as_ref().is_some_and(|rights| !rights.active())
    }
    pub fn can_reread(&self) -> bool {
        !self.revoked()
            && !self.removed
            && self
                .ready
                .as_ref()
                .is_none_or(|results| !results.items().iter().any(Selected::deleted))
    }
    pub(crate) fn batch(scope: Uuid, key: Uuid, ready: Results, error: Error) -> Self {
        Self {
            scope,
            key,
            removed: error == Error::Deleted,
            ready: Some(ready),
            rights: None,
        }
    }
}
impl PartialEq for Committed {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope && self.key == other.key
    }
}
impl Eq for Committed {}

#[derive(Default, Clone)]
pub(crate) struct Imports(Arc<Mutex<HashMap<Uuid, Attempt>>>);
struct Attempt {
    plan: Arc<Ingest>,
    writes: WriteSnapshot,
    rights: Option<Arc<SourceRights>>,
    running: bool,
    revision: Uuid,
}
impl Imports {
    pub(crate) fn busy(&self) -> bool {
        self.0.lock().map_or(true, |entries| !entries.is_empty())
    }
    pub(crate) fn pending(&self) -> Vec<(Uuid, Uuid)> {
        self.0
            .lock()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|(id, work)| (!work.running).then_some((*id, work.revision)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Reader {
    fn read_receipt(&self, receipt: &Committed) -> Result<Receipt, Error> {
        self.check()?;
        if receipt.scope != self.scope {
            return Err(Error::Retired);
        }
        if receipt.revoked() {
            return Err(Error::Denied);
        }
        #[cfg(test)]
        if FAIL_NEXT_READ.take() {
            return Err(Error::Missing);
        }
        // Only issued for a confirmed commit. Deleting a committed position
        // removes the complete receipt, while offline I/O returns an error.
        self.live.receipt(receipt.key)?.ok_or(Error::Deleted)
    }

    pub(crate) fn reread_results(&self, receipt: &Committed) -> Result<Results, Error> {
        let record = self.read_receipt(receipt)?;
        if receipt.ready.is_none() || record.event().is_some() {
            return Err(Error::Invalid);
        }
        self.content.stored(&self.live, record.outputs())
    }

    pub fn reread(&self, receipt: &Committed) -> Result<Selection, Error> {
        // Both the initial read and a later retry carry proof of commit.
        // Loss of source authority can never turn this into a failed write.
        self.read_import(receipt).map_err(|err| match err {
            Error::Retired | Error::Deleted => err,
            _ => Error::CommittedUnavailable(receipt.clone()),
        })
    }

    fn read_import(&self, receipt: &Committed) -> Result<Selection, Error> {
        let record = self.read_receipt(receipt)?;
        let [reference] = record.outputs() else {
            return Err(Error::Stale);
        };
        let selection = self.select_member(
            *reference,
            Some(record.event().ok_or(Error::Stale)?),
            Some(0),
            None,
        )?;
        // A committed import promises a readable result, beyond discovery's
        // metadata-only check of the volume header and receipt.
        if let Some(asset) = selection.single().and_then(Selected::asset)
            && (asset.availability != Availability::Ready
                || !self
                    .live
                    .repository(|repo| repo.original_available(&asset.digest))?)
        {
            return Err(Error::Missing);
        }
        self.restrict_import(selection, receipt.rights.as_deref())
    }

    fn committed(&self, plan: &Ingest, receipt: Receipt) -> Result<(), Error> {
        let [_] = receipt.outputs() else {
            return Err(Error::Invalid);
        };
        if receipt.key() != plan.key() || receipt.event() != Some(plan.event().id) {
            return Err(Error::Stale);
        }
        Ok(())
    }

    pub(super) fn ingest(&self, plan: Ingest, source: &Acquisition) -> Result<Selection, Error> {
        let plan = if source.rights.is_some() {
            plan.require_source()
        } else {
            plan
        };
        let key = plan.key();
        let revision = Uuid::new_v4();
        let mut entries = self.content.imports.0.lock().map_err(|_| Error::Retired)?;
        if entries.contains_key(&key) {
            return Err(Error::Duplicate);
        }
        entries.insert(
            key,
            Attempt {
                plan: Arc::new(plan),
                writes: source.writes.clone(),
                rights: source.rights.clone(),
                running: false,
                revision,
            },
        );
        drop(entries);
        self.resolve_import(key, revision, false)?
            .ok_or(Error::Stale)
    }

    pub(crate) fn resolve_import(
        &self,
        key: Uuid,
        revision: Uuid,
        abandon: bool,
    ) -> Result<Option<Selection>, Error> {
        self.check()?;
        let (plan, writes, rights) = {
            let mut entries = self.content.imports.0.lock().map_err(|_| Error::Retired)?;
            let work = entries.get_mut(&key).ok_or(Error::Stale)?;
            if work.running || work.revision != revision {
                return Err(Error::Stale);
            }
            work.running = true;
            (work.plan.clone(), work.writes.clone(), work.rights.clone())
        };
        // No lock on the import registry is held across storage calls.
        let authorized = || {
            self.active.load(Ordering::Acquire)
                && writes.valid()
                && rights.as_ref().is_none_or(|r| r.writable())
        };
        let committed = || Committed {
            scope: self.scope,
            key,
            removed: false,
            rights: rights.clone(),
            ready: None,
        };
        let outcome = (|| {
            match self.live.commit_fact(key)? {
                CommitFact::Committed => {
                    return Ok(Some(committed()));
                }
                CommitFact::Retired => return Ok(None),
                CommitFact::Uncommitted if abandon => {
                    self.live.abandon_publication(key)?;
                    return Ok(None);
                }
                CommitFact::Uncommitted => {}
            }
            if !authorized() {
                return Err(Error::Denied);
            }
            match self.live.ingest_content(&plan, || !authorized()) {
                Ok(receipt) => {
                    self.committed(&plan, receipt)?;
                    Ok(Some(committed()))
                }
                Err(code) => match self.live.commit_fact(key)? {
                    CommitFact::Committed => Ok(Some(committed())),
                    CommitFact::Retired => Ok(None),
                    CommitFact::Uncommitted if !authorized() => Err(Error::Denied),
                    CommitFact::Uncommitted => Err(Error::Storage(code)),
                },
            }
        })();
        {
            let mut entries = self.content.imports.0.lock().map_err(|_| Error::Retired)?;
            match outcome {
                Ok(_) => {
                    entries.remove(&key);
                }
                Err(_) => {
                    let attempt = entries.get_mut(&key).ok_or(Error::Stale)?;
                    attempt.running = false;
                    attempt.revision = Uuid::new_v4();
                }
            }
        }
        match outcome {
            Ok(Some(committed)) => self.reread(&committed).map(Some),
            Ok(None) if abandon => Ok(None),
            Ok(None) => Err(Error::Stale),
            Err(Error::Denied) => Err(Error::Denied),
            Err(_) => Err(Error::ImportPending(key)),
        }
    }
}

use crate::workspace::tasks::runtime::Actions;
static REPAIR: Actions = Actions {
    label: (
        "导入尚未结清。重试只核对并恢复原批。",
        "Import pending. Retry checks and resumes the original batch.",
    ),
    retry: Some(|owner, item, _| recover(owner, item, false).map(|()| None)),
    abandon: Some(|owner, item| recover(owner, item, true)),
    folder: false,
};
impl Imports {
    pub(crate) fn append_pending(&self, owner: &Tasks, out: &mut Vec<Pending>) {
        out.extend(
            self.pending()
                .into_iter()
                .map(|(key, token)| Pending::new(owner, key, token, &REPAIR)),
        );
    }
}
fn recover(owner: &Tasks, item: Pending, discard: bool) -> Result<(), Error> {
    use crate::workspace::jobs;
    let scope = owner.scope;
    let reader = owner.reader()?;
    let runtime = jobs::runtime().ok_or(Error::Retired)?;
    if !jobs::task(async move {
        let result = runtime
            .spawn_blocking(move || reader.resolve_import(item.key, item.token, discard))
            .await;
        let Some(app) = crate::workspace::DesktopWorkspace::application()
            .filter(|app| app.tasks.scope == scope)
        else {
            return Ok(());
        };
        app.tasks.refresh();
        let english = app
            .preferences
            .get()
            .is_some_and(|p| p.language().english(false));
        result
            .map_err(|_| Error::Retired)
            .and_then(|x| x)
            .map(drop)
            .map_err(|e| e.message(english))
    }) {
        return Err(Error::Retired);
    }
    Ok(())
}
