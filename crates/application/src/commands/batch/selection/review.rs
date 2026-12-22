//! A sheet-local review binds exact source positions to proposed filenames.
//! Neither the path nor a caller-supplied row index authorizes a write.
use super::*;
use crate::{content::ContentRef, content::Reader};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Review {
    pub keys: Vec<Uuid>,
    pub intents: Vec<Uuid>,
    pub events: Vec<Option<Uuid>>,
    pub invalid: Vec<bool>,
    pub input: Option<crate::content::Selection>,
    pub order: Vec<usize>,
    pub targets: HashMap<Uuid, String>,
    pub confirmation: Option<Uuid>,
    pub confirming: bool,
    pub writer: Option<Arc<Exporter>>,
    pub attempted: HashSet<usize>,
    pub unknown: HashSet<usize>,
    pub approved: bool,
}

pub(super) struct Inspection {
    reader: Reader,
    events: Vec<Option<Uuid>>,
    keys: Vec<Uuid>,
    permitted: Vec<bool>,
    directory: Option<(PathBuf, Option<(u64, u64)>)>,
    prior: Option<Arc<Exporter>>,
}

pub(super) struct Checked {
    revision: u64,
    pub selection: crate::content::Selection,
    pub positions: Vec<usize>,
    pub writer: Option<Arc<Exporter>>,
    pub targets: HashMap<Uuid, String>,
}

impl Review {
    pub fn inspect(
        &self,
        selection: &Selection,
        plan: &Reply,
        complete: &HashMap<String, String>,
    ) -> Option<Inspection> {
        let dir = selection.path.clone().map(|path| (path, selection.folder));
        Some(Inspection {
            reader: DesktopWorkspace::application()?.tasks.reader().ok()?,
            directory: dir,
            prior: self.writer.clone(),
            events: plan.ordered.iter().map(|&i| self.events[i]).collect(),
            keys: plan.ordered.iter().map(|&i| self.keys[i]).collect(),
            permitted: plan
                .ordered
                .iter()
                .map(|&i| {
                    self.approved && !self.invalid[i] && !complete.contains_key(&key(self.keys[i]))
                })
                .collect(),
        })
    }

    pub fn start(
        &mut self,
        plan: &Reply,
    ) -> Option<(Uuid, String, Result<crate::delivery::Batch, i32>)> {
        let i = plan.index;
        let key = *self.keys.get(i)?;
        let intent = *self.intents.get(i)?;
        let item = self
            .input
            .as_ref()?
            .items()
            .get(self.order.iter().position(|&p| p == i)?)?;
        let name = self.targets.get(&key)?.clone();
        let retry = self.attempted.contains(&i);
        let batch = DesktopWorkspace::application()?
            .tasks
            .export_item(intent, i, item, retry)
            .map_err(|_| -202);
        if batch.is_ok() {
            self.attempted.insert(i);
        }
        Some((key, name, batch))
    }

    pub fn authorize(&self, value: &str, revision: &str) -> Option<()> {
        #[derive(Deserialize)]
        struct Confirm {
            confirmation: Uuid,
            revision: String,
            ids: Vec<Uuid>,
        }
        let payload: Confirm = serde_json::from_str(value).ok()?;
        if !self.approved
            || payload.revision != revision
            || self.confirmation != Some(payload.confirmation)
            || self.writer.is_none()
            || !self.order.iter().map(|&i| self.keys[i]).eq(payload.ids)
        {
            return None;
        }
        Some(())
    }

    pub fn accept(
        &mut self,
        chat: bool,
        checked: Checked,
        event: &mut Event,
        completed: &HashMap<String, String>,
    ) -> Option<Option<crate::content::Selection>> {
        let app = DesktopWorkspace::application()?;
        if app.store()?.revision() != checked.revision {
            return None;
        }
        let (eligible, draft) = app.tasks.image_preflight(&checked.selection, chat).ok()?;
        let mut invalid = vec![true; self.keys.len()];
        let writer = checked.writer.or_else(|| self.writer.clone());
        let targets = if checked.targets.is_empty() {
            self.targets.clone()
        } else {
            checked.targets
        };
        let issues = event.issues.as_mut()?;
        for (&index, applicable) in checked.positions.iter().zip(eligible) {
            let id = self.keys[index];
            invalid[index] =
                !applicable || issues.contains_key(&key(id)) || self.unknown.contains(&index);
        }
        if self.confirming {
            if invalid != self.invalid || checked.positions != self.order || !self.approved {
                return None;
            }
            for &i in &checked.positions {
                if !invalid[i]
                    && !completed.contains_key(&key(self.keys[i]))
                    && !targets.contains_key(&self.keys[i])
                {
                    return None;
                }
            }
        }
        self.invalid = invalid;
        self.approved = true;
        self.input = Some(checked.selection);
        self.order = checked.positions;
        self.writer = writer;
        self.targets = targets;
        self.confirmation =
            (!self.confirming && !chat && self.writer.is_some() && !self.targets.is_empty())
                .then(Uuid::new_v4);
        Some(draft)
    }
}

pub(super) fn key(id: Uuid) -> String {
    id.to_string().to_uppercase()
}

impl Inspection {
    pub fn execute(&self, work: &Work, event: &mut Event) -> Result<Checked, i32> {
        let store = &work.store;
        let revision = store.revision();
        let cancelled = || work.cancelled.load(Ordering::Acquire);
        store.check()?;
        let mut items = Vec::with_capacity(work.cards.len());
        let mut images = vec![];
        for (i, card) in work.cards.iter().enumerate() {
            if cancelled() {
                return Err(-202);
            }
            let reference = ContentRef::new(
                Uuid::from_bytes(card.key),
                u64::try_from(card.version).map_err(|_| -202)?,
            )
            .map_err(|_| -202)?;
            if store.read(|db, _| db.current(reference.id()))? != Some(reference) {
                return Err(-202);
            }
            let input = self
                .reader
                .select(reference, self.events[i], None)
                .map_err(|_| -202)?;
            let item = input.single().ok_or(-202)?;
            if item.asset().map(|a| &a.digest) != card.payload.image.as_ref() {
                return Err(-202);
            }
            if item.asset().is_some() {
                images.push(card.as_ref());
            }
            items.push(item.clone());
        }
        let selection = crate::content::Selection::new(items).map_err(|_| -202)?;
        let port = Adapter::Live {
            store: store.clone(),
            cancelled: work.cancelled.clone(),
            source: String::new(),
            tag: String::new(),
            localize: None,
        };
        let observed = inspect::check(&port, &images, work.en).ok_or(-202)?;
        let mut issues = HashMap::new();
        let mut targets = HashMap::new();
        let mut writer = if let Some(writer) = &self.prior {
            writer.checked_directory()?;
            None
        } else if let Some((path, stamp)) = &self.directory {
            Some(Exporter::new(path, work.en, *stamp)?)
        } else {
            None
        };
        for (i, card) in work.cards.iter().enumerate() {
            if cancelled() {
                return Err(-202);
            }
            if let Some(problem) = observed.get(&card.id) {
                issues.insert(key(self.keys[i]), problem.clone());
            } else if self.permitted[i]
                && let Some(writer) = &mut writer
            {
                match writer.target(store, card) {
                    Ok(name) => {
                        targets.insert(self.keys[i], name);
                    }
                    Err(code) => {
                        issues.insert(key(self.keys[i]), error(code, work.en));
                    }
                }
            }
        }
        event.checked = Some(self.keys.clone());
        event.issues = Some(issues);
        Ok(Checked {
            revision,
            selection,
            positions: work.plan.ordered.clone(),
            writer: writer.map(Arc::new),
            targets,
        })
    }
}
