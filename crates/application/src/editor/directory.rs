//! A single action directory serves GPUI, floating script editors and the
//! input toolbars. Only a successful durable write replaces a definition.
//! The AI book is shared, so a prompt edit never resubmits service settings.
use super::*;
use crate::ai::service::Book;
use crate::{operations::Definition, workspace::tasks::Tasks};
use andthen_storage::live::Live;
use std::{collections::HashSet, rc::Rc};

impl Entry {
    // The menu carries the full digest. Tasks also compares the operation's
    // actual definition before reusing an entry with the same revision.
    pub(crate) fn operation_revision(&self) -> Option<u64> {
        self.revision_number("")
    }

    fn revision_number(&self, language: &str) -> Option<u64> {
        let digest = self.revision(language)?;
        u64::from_str_radix(digest.get(..16)?, 16)
            .ok()
            .filter(|n| *n != 0)
    }

    pub(super) fn definition(&self, language: &str) -> Option<Definition> {
        let revision = self.revision_number(language)?;
        let fields = self.inputs(Some(language));
        Some(match &self.body {
            Body::Script { code, enabled } => Definition::script(
                self.id,
                self.name.clone(),
                revision,
                code.clone(),
                fields,
                *enabled,
            ),
            Body::Prompt { body, .. } => Definition::template(
                self.id,
                self.name.clone(),
                revision,
                body.clone(),
                fields,
                true,
            ),
        })
    }
}

fn definitions(entries: &[Entry], language: &str) -> Option<Vec<Definition>> {
    entries
        .iter()
        .map(|entry| entry.definition(language))
        .collect()
}

#[derive(Deserialize)]
pub(super) struct Environment {
    #[serde(default)]
    titles: Values,
    #[serde(default)]
    shortcuts: Values,
    issue: String,
    english: bool,
}

impl Environment {
    pub(super) fn local(english: bool) -> Self {
        Self {
            titles: Values::new(),
            shortcuts: Values::new(),
            issue: String::new(),
            english,
        }
    }
}

pub(super) struct ScriptEdit {
    pub(super) original: Option<Entry>,
    pub(super) draft: Entry,
    pub(super) delete: bool,
    pub(super) english: bool,
}

pub(super) enum Change {
    Templates(Vec<Entry>),
    Scripts(Vec<Entry>),
    Toolbar(Vec<String>),
}
impl Change {
    pub(super) fn install(self, catalog: &mut Catalog) {
        match self {
            Self::Templates(entries) => catalog.templates = entries,
            Self::Scripts(entries) => catalog.scripts = entries,
            Self::Toolbar(order) => {
                catalog.toolbar = order;
                return;
            }
        }
        let keys: HashSet<_> = catalog
            .templates
            .iter()
            .chain(&catalog.scripts)
            .map(Entry::key)
            .collect();
        catalog.toolbar.retain(|id| keys.contains(id));
    }
    pub(super) fn payload(&self) -> Result<Vec<u8>, serde_json::Error> {
        match self {
            Self::Templates(entries) | Self::Scripts(entries) => serde_json::to_vec(entries),
            Self::Toolbar(order) => serde_json::to_vec(order),
        }
    }
}

pub(super) struct Directory {
    pub(super) store: Arc<Live>,
    pub(super) tasks: Rc<Tasks>,
    scripts: Vec<Entry>,
    pub(super) script_generation: u64,
    toolbar: Vec<String>,
}

impl Directory {
    pub(super) fn open(store: Arc<Live>, book: Option<&Book>, tasks: Rc<Tasks>) -> Option<Self> {
        let (scripts, order) = store
            .read(|db, _| {
                Ok((
                    db.preference("scripts", "library")?,
                    db.preference("followUps", "toolbar")?,
                ))
            })
            .ok()?;
        let mut pinned = HashSet::new();
        let defaults = library::builtin_scripts()
            .map(|(id, name, code, pin)| {
                if pin {
                    pinned.insert(id);
                }
                Entry {
                    id,
                    name: name.into(),
                    parameters: None,
                    body: Body::Script {
                        code: code.into(),
                        enabled: true,
                    },
                }
            })
            .collect::<Vec<_>>();
        let scripts = match scripts {
            Some(bytes) => serde_json::from_slice(&bytes).ok()?,
            None => defaults,
        };
        let toolbar = match order {
            Some(bytes) => serde_json::from_slice(&bytes).ok()?,
            None => {
                let templates = book
                    .map(Book::templates)
                    .transpose()
                    .ok()?
                    .unwrap_or_default();
                let ids = templates
                    .iter()
                    .filter(|e| e.pinned())
                    .chain(scripts.iter().filter(|e| pinned.contains(&e.id)))
                    .map(Entry::key)
                    .collect::<Vec<_>>();
                if book.is_some() {
                    let bytes = serde_json::to_vec(&ids).ok()?;
                    store
                        .write(|db| db.set_preference("followUps", "toolbar", &bytes))
                        .ok()?;
                }
                ids
            }
        };
        if let Some(book) = book {
            let actions = book.actions().ok()?;
            tasks
                .replace_templates_with(definitions(&actions.templates, &actions.language)?, || {
                    Ok(())
                })
                .ok()?;
        }
        tasks.replace_scripts(definitions(&scripts, "")?).ok()?;
        Some(Self {
            store,
            tasks,
            scripts,
            script_generation: 0,
            toolbar,
        })
    }

    pub(super) fn layout(&self, templates: &[Entry]) -> actions::Layout {
        let items = templates
            .iter()
            .chain(&self.scripts)
            .map(|e| actions::Definition {
                id: e.key(),
                pinned: false,
            })
            .collect::<Vec<_>>();
        actions::catalog(&items, Some(&self.toolbar))
    }

    pub(super) fn catalog(&self, book: Option<&Book>, meta: Environment) -> Option<Catalog> {
        let mut c = Catalog {
            titles: meta.titles,
            shortcuts: meta.shortcuts,
            issue: meta.issue,
            english: meta.english,
            scripts: self.scripts.clone(),
            ..Default::default()
        };
        c.default_label = c.text("跟随默认模型", "Follow default model").into();
        if let Some(book) = book {
            let actions = book.actions().ok()?;
            c.language = actions.language;
            c.templates = actions.templates;
            for (id, label, max_images) in actions.targets {
                if actions.default == Some(id) {
                    c.default_label = format!("{} · {label}", c.text("默认", "Default"));
                }
                let cap = match max_images {
                    0 => c.text("仅文字", "Text only").to_owned(),
                    1 => c.text("单图", "Single image").to_owned(),
                    n if c.english => format!("Up to {n} images"),
                    n => format!("最多 {n} 张图片"),
                };
                c.targets.push(Target {
                    id,
                    label: format!("{label} · {cap}"),
                    max_images,
                });
            }
        }
        if c.english {
            let menu = self.project(&c.templates, &c.language)?;
            for item in menu.items.iter().filter(|i| i.stock) {
                let key = format!(
                    "{}.{}",
                    if item.script { "script" } else { "template" },
                    item.id.to_string().to_ascii_uppercase()
                );
                c.titles.insert(key, menu::stock_title(&item.name).into());
            }
        }
        c.toolbar = self
            .toolbar
            .iter()
            .filter(|id| c.find(id).is_some())
            .cloned()
            .collect();
        Some(c)
    }

    pub(super) fn scripts(&self) -> &[Entry] {
        &self.scripts
    }

    pub(super) fn publish(
        &mut self,
        book: Option<&Book>,
        expected: &Catalog,
        change: &Change,
        bytes: &[u8],
    ) -> Option<()> {
        if self.scripts != expected.scripts {
            return None;
        }
        match change {
            Change::Toolbar(ids) => {
                self.store
                    .write(|db| db.set_preference("followUps", "toolbar", bytes))
                    .ok()?;
                self.toolbar.clone_from(ids);
            }
            Change::Scripts(entries) => {
                self.tasks
                    .replace_scripts_with(definitions(entries, "")?, || {
                        self.store
                            .write(|db| db.set_preference("scripts", "library", bytes))?;
                        Ok(())
                    })
                    .ok()?;
                self.scripts.clone_from(entries);
                self.script_generation = self.script_generation.wrapping_add(1);
            }
            Change::Templates(entries) => {
                let book = book?;
                let current = book.actions().ok()?;
                if current.language != expected.language
                    || current.targets.len() != expected.targets.len()
                    || !current.targets.iter().zip(&expected.targets).all(
                        |((id, _, images), target)| {
                            *id == target.id && *images == target.max_images
                        },
                    )
                {
                    return None;
                }
                self.tasks
                    .replace_templates_with(definitions(entries, &current.language)?, || {
                        book.commit_actions(&expected.templates, entries)
                            .map_err(|_| crate::workspace::tasks::Error::Stale)
                    })
                    .ok()?;
            }
        }
        Some(())
    }

    pub(super) fn edit(&mut self, mut edit: ScriptEdit) -> Result<Option<Entry>, String> {
        let catalog = Catalog {
            scripts: self.scripts.clone(),
            english: edit.english,
            ..Default::default()
        };
        let draft = &mut edit.draft;
        let stale = || catalog.stale(true).to_owned();
        if !draft.script()
            || catalog.saved(draft) != edit.original.as_ref()
            || (edit.delete && edit.original.is_none())
        {
            return Err(stale());
        }
        let plan = catalog.plan(
            draft,
            if edit.delete {
                library::Operation::Remove
            } else {
                library::Operation::Save
            },
        )?;
        if let Some(name) = plan.name {
            draft.name = name;
        }
        let entries = plan
            .order
            .into_iter()
            .map(|item| match item {
                Some(index) => catalog.scripts.get(index).cloned(),
                None => Some(draft.clone()),
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(stale)?;
        let change = Change::Scripts(entries);
        let bytes = change.payload().map_err(|_| stale())?;
        self.publish(None, &catalog, &change, &bytes)
            .ok_or_else(|| {
                catalog
                    .text("未能保存修改。", "Could not save changes.")
                    .to_owned()
            })?;
        Ok(self
            .scripts
            .iter()
            .find(|e| e.id == draft.id)
            .or_else(|| self.scripts.first())
            .cloned())
    }
}
