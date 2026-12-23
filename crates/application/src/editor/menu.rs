//! A toolbar retains a presentation and revision for each action. A native
//! panel only routes the identity of the invocation and its selected values.
mod projection;
use super::*;
use crate::ai::service::Book;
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
    #[serde(skip)]
    pub(super) definition: Arc<crate::operations::Definition>,
    pub tip: bool,
    #[serde(skip)]
    destination: Option<Option<(String, usize)>>,
}

#[derive(Serialize)]
pub struct Menu {
    pub items: Vec<MenuItem>,
    pub layout: actions::Layout,
    #[serde(skip)]
    scope: Uuid,
    #[serde(skip)]
    settings: Option<isize>,
}

#[derive(Clone, Deserialize)]
pub struct Selection {
    pub id: Uuid,
    pub revision: String,
    pub overrides: Option<Values>,
}

impl Selection {
    /// Resolve the menu identity after acquisition. Toolbar placement never
    /// grants use of a field or permits an invocation with stale arguments.
    pub(crate) fn resolve(
        &self,
        app: &crate::workspace::Application,
        script: bool,
        input: &crate::content::Selection,
    ) -> Result<crate::operations::Choice, crate::workspace::tasks::Error> {
        use crate::{operations::Status, workspace::tasks::Error};
        let choice = self.candidate(app, script, input).ok_or(Error::Stale)?;
        if !choice.can_configure() {
            return Err(Error::Rejected(choice.offer.status));
        }
        if let Some(values) = &self.overrides {
            let status = app.tasks.preflight_choice(&choice, values);
            if status != Status::Ready {
                return Err(Error::Rejected(status));
            }
        }
        Ok(choice)
    }

    fn candidate(
        &self,
        app: &crate::workspace::Application,
        script: bool,
        input: &crate::content::Selection,
    ) -> Option<crate::operations::Choice> {
        use crate::operations::OperationId;
        app.editor().invocation(script, self, |_, _| ())?;
        let id = if script {
            OperationId::Script(self.id)
        } else {
            OperationId::Template(self.id)
        };
        let revision = u64::from_str_radix(self.revision.get(..16)?, 16).ok()?;
        app.tasks
            .action(id, input)
            .filter(|choice| choice.offer.revision == revision && choice.applies_to(input))
    }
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

    fn item(
        &self,
        language: &str,
        stock: &[Entry],
        definitions: &[Arc<crate::operations::Definition>],
    ) -> Option<MenuItem> {
        let parameters = self.inputs(Some(language));
        let operation = if self.script() {
            crate::operations::OperationId::Script(self.id)
        } else {
            crate::operations::OperationId::Template(self.id)
        };
        let definition = definitions
            .iter()
            .find(|d| d.operation.id() == operation)?
            .clone();
        Some(MenuItem {
            id: self.id,
            name: self.name.clone(),
            enabled: self.enabled_as(self.id),
            revision: self.revision(language)?,
            script: self.script(),
            stock: stock.contains(self),
            tip: matches!(&self.body, Body::Prompt {body,pinned:true,..} if andthen_core::intelligence::template_tip(body, &parameters)),
            parameters,
            definition,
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
        menu.settings = Some(book.revision());
        for (item, entry) in menu.items.iter_mut().zip(&data.templates) {
            if let Body::Prompt { model, .. } = entry.body {
                item.destination = model.or(data.default).map(|id| {
                    data.targets
                        .iter()
                        .find(|m| m.0 == id)
                        .map(|m| (m.1.clone(), m.2.max(0) as usize))
                });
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
        let definitions = self.tasks.directory.try_borrow().ok()?;
        let items = templates
            .iter()
            .chain(self.scripts())
            .map(|entry| entry.item(language, &stock, &definitions))
            .collect::<Option<Vec<_>>>()?;
        Some(Menu {
            items,
            layout: self.layout(templates),
            scope: self.tasks.scope,
            settings: None,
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

    /// Borrow only the exact revision behind the painted command.
    fn invocation<T>(
        &self,
        script: bool,
        selection: &Selection,
        use_entry: impl FnOnce(&Entry, &str) -> T,
    ) -> Option<T> {
        let resolve = |items: &[Entry], language: &str| {
            let entry = items.iter().find(|e| e.enabled_as(selection.id))?;
            (entry.revision(language)? == selection.revision).then(|| use_entry(entry, language))
        };
        if script {
            let directory = self.directory.as_ref()?.try_borrow().ok()?;
            resolve(directory.scripts(), "")
        } else {
            self.book.as_ref()?.inventory(resolve)?
        }
    }

    pub(crate) fn template_arguments(
        &self,
        selected: &Selection,
        english: bool,
    ) -> Option<Option<Values>> {
        self.invocation(false, selected, |entry, language| {
            entry.arguments(language, selected.overrides.as_ref(), english)
        })?
        .ok()
    }
}

impl Entry {
    fn arguments(
        &self,
        language: &str,
        overrides: Option<&Values>,
        english: bool,
    ) -> Result<Option<Values>, String> {
        let fields = self.inputs(Some(language));
        // No override opens a prompt. An explicit empty map freezes defaults.
        match overrides {
            Some(values) => ActionParameter::values(&fields, values, None).map(Some),
            None => ActionParameter::validate(&fields).map(|_| None),
        }
        .map_err(|issue| parameter_issue(issue, &fields, english))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_defaults_are_frozen_and_error_labels_follow_original_fields() {
        let entry = Entry {
            id: Uuid::new_v4(),
            name: "Translate".into(),
            body: Body::Prompt { body: "{{param.lang}} {{text}}".into(), pinned: false, model: None },
            parameters: Some(serde_json::from_value(serde_json::json!([
                {"id":"00000000-0000-4000-8000-000000000001","key":"unused","label":"Other","kind":"text"},
                {"id":"00000000-0000-4000-8000-000000000002","key":"lang","label":"Language",
                 "kind":"choice","options":["English"],"defaultValue":"English","defaultSource":"targetLanguage"}
            ])).unwrap()),
        };
        let plan = |values: Option<&Values>| entry.arguments("Français", values, true);
        assert_eq!(plan(None), Ok(None));
        assert_eq!(
            plan(Some(&Values::new())),
            Ok(Some(Values::from([("lang".into(), "Français".into())])))
        );
        let invalid = Values::from([("lang".into(), "invalid".into())]);
        assert_eq!(plan(Some(&invalid)), Err("Choose Language again.".into()));
    }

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
        assert!(editor.invocation(true, &selection, |_, _| ()).is_some());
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
        assert!(editor.invocation(true, &selection, |_, _| ()).is_none());
        drop(editor);
        std::fs::remove_dir_all(root).unwrap();
    }
}
