//! A toolbar retains a presentation and revision for each action. A native
//! panel only routes the identity of the invocation and its selected values.
mod projection;
use super::*;
use crate::ai::service::Book;
use andthen_core::intelligence::{template_menu, template_usage};
pub use projection::{Button, Launch, Projection};
pub(crate) use projection::{language_selector, option_label, stock_title};
use uuid::Uuid;

#[derive(Serialize)]
pub struct MenuItem {
    pub id: Uuid,
    pub revision: String,
    pub name: String,
    pub script: bool,
    pub enabled: bool,
    pub stock: bool,
    pub parameters: Vec<ActionParameter>,
    pub allowed: u8,
    pub tip: bool,
    #[serde(skip)]
    destination: Option<Option<String>>,
}

#[derive(Serialize)]
pub struct Menu {
    pub items: Vec<MenuItem>,
    pub layout: actions::Layout,
}

#[derive(Clone, Deserialize)]
pub struct Selection {
    pub id: Uuid,
    pub revision: String,
    pub overrides: Option<Values>,
}

impl Entry {
    pub(crate) fn preferred_model(&self) -> Option<Uuid> {
        match self.body {
            Body::Prompt { model, .. } => model,
            _ => None,
        }
    }

    pub(crate) fn prompt(&self) -> Option<(Uuid, &str, &str, &[ActionParameter])> {
        let Body::Prompt { body, .. } = &self.body else {
            return None;
        };
        Some((self.id, &self.name, body, self.fields()))
    }

    pub(super) fn revision(&self, language: &str) -> Option<String> {
        // Include language in prompts: the displayed default may have changed.
        let bytes = serde_json::to_vec(&(self, if self.script() { "" } else { language })).ok()?;
        Some(andthen_storage::pins::digest(&bytes))
    }

    fn item(&self, language: &str, stock: &[Entry]) -> Option<MenuItem> {
        let parameters = self.inputs(Some(language));
        let allowed = match &self.body {
            Body::Script { .. } => 0,
            Body::Prompt { body, .. } => template_menu(body, &parameters),
        };
        Some(MenuItem {
            id: self.id,
            name: self.name.clone(),
            enabled: self.enabled_as(self.id),
            revision: self.revision(language)?,
            script: self.script(),
            stock: stock.contains(self),
            tip: matches!(&self.body, Body::Prompt {body,pinned:true,..} if andthen_core::intelligence::template_tip(body, &parameters)),
            parameters,
            allowed,
            destination: None,
        })
    }
}

impl directory::Directory {
    pub(super) fn menu(&self, book: Option<&Book>) -> Option<Menu> {
        let Some(book) = book else {
            return self.project(&[], "");
        };
        let data = book.actions().ok()?;
        let mut menu = self.project(&data.templates, &data.language)?;
        for (item, entry) in menu.items.iter_mut().zip(&data.templates) {
            if let Body::Prompt { model, .. } = entry.body {
                item.destination = model
                    .or(data.default)
                    .map(|id| data.targets.iter().find(|m| m.0 == id).map(|m| m.1.clone()));
            }
        }
        Some(menu)
    }
    pub(super) fn project(&self, templates: &[Entry], language: &str) -> Option<Menu> {
        let stock = library::builtin_prompts()
            .into_iter()
            .map(Entry::from)
            .chain(library::builtin_scripts().map(|(id, name, code, _)| Entry {
                id,
                name: name.into(),
                parameters: None,
                body: Body::Script {
                    code: code.into(),
                    enabled: true,
                },
            }))
            .collect::<Vec<_>>();
        let items = templates
            .iter()
            .chain(self.scripts())
            .map(|entry| entry.item(language, &stock))
            .collect::<Option<Vec<_>>>()?;
        Some(Menu {
            items,
            layout: self.layout(templates),
        })
    }
}

impl Session {
    pub fn menu(&self) -> Option<Menu> {
        self.directory
            .as_ref()?
            .try_borrow()
            .ok()?
            .menu(self.book.as_deref())
    }

    pub(crate) fn invocation(
        &self,
        script: bool,
        selection: &Selection,
    ) -> Option<crate::follow_up::Parameters> {
        let resolve = |entry: &Entry, language: &str| {
            if !entry.enabled_as(selection.id) || entry.revision(language)? != selection.revision {
                return None;
            }
            let body = match &entry.body {
                Body::Prompt { body, .. } => Some(body.clone()),
                _ => None,
            };
            Some(crate::follow_up::Parameters {
                body,
                language: Some(language.to_owned()),
                fields: entry.fields().to_vec(),
                overrides: selection.overrides.clone(),
            })
        };
        if script {
            let directory = self.directory.as_ref()?.try_borrow().ok()?;
            resolve(
                directory.scripts().iter().find(|e| e.id == selection.id)?,
                "",
            )
        } else {
            self.book.as_ref()?.inventory(|items, language| {
                resolve(items.iter().find(|e| e.id == selection.id)?, language)
            })?
        }
    }

    pub(crate) fn supports_ocr(&self) -> bool {
        self.book
            .as_ref()
            .and_then(|book| {
                book.inventory(|items, language| {
                    items.iter().any(|entry| {
                        let Some((_, _, body, _)) = entry.prompt() else {
                            return false;
                        };
                        let parameters = entry.inputs(Some(language));
                        template_usage(body, &parameters, false, 1, true, &Values::new())
                            .is_ok_and(|usage| usage.contains("ocr"))
                    })
                })
            })
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_excludes_executable_bodies_and_a_dismissal_cannot_replace_the_selected_script() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let live = andthen_storage::live::Live::open(&root, false, 4096).unwrap();
        let editor = Session::open(live);
        let menu = editor.menu().unwrap();
        let wire = serde_json::to_string(&menu).unwrap();
        assert!(!wire.contains("\"body\"") && !wire.contains("\"code\""));
        let item = menu.items.iter().find(|item| item.script).unwrap();
        let selection = Selection {
            id: item.id,
            revision: item.revision.clone(),
            overrides: None,
        };
        assert!(editor.invocation(true, &selection).is_some());
        let original = editor.directory.as_ref().unwrap().borrow().scripts()[0].clone();
        let mut replacement = original.clone();
        replacement.body = Body::Script {
            code: "return 'replacement'".into(),
            enabled: true,
        };
        let edit = directory::ScriptEdit {
            draft: replacement,
            original: Some(original),
            english: true,
            delete: false,
        };
        editor
            .directory
            .as_ref()
            .unwrap()
            .borrow_mut()
            .edit(edit)
            .unwrap();
        assert!(editor.invocation(true, &selection).is_none());
        drop(editor);
        std::fs::remove_dir_all(root).unwrap();
    }
}
