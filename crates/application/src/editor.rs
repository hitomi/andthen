//! Workspace-long action editor. A catalog refresh never replaces a dirty
//! draft, and an interrupted confirmation cannot authorize a later edit.
mod bridge;
mod directory;
pub mod menu;
pub mod pad;
mod view;
pub use bridge::Session;
pub(crate) use view::parameter_issue;
pub use view::{Action, Field, View};

use andthen_core::{
    ActionParameter,
    actions::{self, editor::Toolbar, library, script},
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, ops::Range, sync::Arc};
use uuid::Uuid;

type Values = HashMap<String, String>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Body {
    Prompt {
        body: String,
        pinned: bool,
        #[serde(rename = "modelID", skip_serializing_if = "Option::is_none")]
        model: Option<Uuid>,
    },
    Script {
        code: String,
        enabled: bool,
    },
}

// None inherits the prompt defaults. An empty list explicitly opts out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    id: Uuid,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    parameters: Option<Vec<ActionParameter>>,
    #[serde(flatten)]
    body: Body,
}

impl From<library::Prompt> for Entry {
    fn from(prompt: library::Prompt) -> Self {
        Self {
            id: prompt.id,
            name: prompt.name.to_owned(),
            parameters: prompt.parameters,
            body: Body::Prompt {
                body: prompt.body,
                pinned: prompt.pinned,
                model: None,
            },
        }
    }
}

impl Entry {
    fn blank(script: bool, id: Uuid) -> Self {
        let body = if script {
            Body::Script {
                code: library::STARTER_CODE.into(),
                enabled: true,
            }
        } else {
            Body::Prompt {
                body: String::new(),
                pinned: false,
                model: None,
            }
        };
        Self {
            id,
            name: String::new(),
            body,
            parameters: None,
        }
    }

    pub(crate) fn enabled_as(&self, id: Uuid) -> bool {
        self.id == id && !matches!(self.body, Body::Script { enabled: false, .. })
    }

    pub(crate) fn script(&self) -> bool {
        matches!(self.body, Body::Script { .. })
    }

    fn key(&self) -> String {
        let kind = if self.script() { "script" } else { "template" };
        format!("{kind}.{}", self.id.to_string().to_ascii_uppercase())
    }

    fn fields(&self) -> &[ActionParameter] {
        self.parameters.as_deref().unwrap_or_default()
    }

    fn inputs(&self, language: Option<&str>) -> Vec<ActionParameter> {
        let fields = self.parameters.clone().unwrap_or_default();
        match &self.body {
            Body::Prompt { body, .. } => actions::inputs(body, fields, language),
            Body::Script { .. } => fields,
        }
    }

    pub(crate) fn pinned(&self) -> bool {
        matches!(self.body, Body::Prompt { pinned: true, .. })
    }
}

#[derive(Clone, Deserialize)]
struct Target {
    id: Uuid,
    label: String,
    #[serde(rename = "maxImages")]
    max_images: i64,
}

#[derive(Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    templates: Vec<Entry>,
    scripts: Vec<Entry>,
    toolbar: Vec<String>,
    targets: Vec<Target>,
    default_label: String,
    language: String,
    titles: Values,
    shortcuts: Values,
    issue: String,
    english: bool,
}

impl Catalog {
    fn group(&self, script: bool) -> &[Entry] {
        if script {
            &self.scripts
        } else {
            &self.templates
        }
    }
    fn find(&self, key: &str) -> Option<&Entry> {
        self.group(key.starts_with("script."))
            .iter()
            .find(|item| item.key() == key)
    }
    fn saved(&self, draft: &Entry) -> Option<&Entry> {
        self.group(draft.script())
            .iter()
            .find(|item| item.id == draft.id)
    }
    fn ordered(&self) -> Vec<&Entry> {
        let items: Vec<_> = self.templates.iter().chain(&self.scripts).collect();
        let definitions = items
            .iter()
            .map(|e| actions::Definition {
                id: e.key(),
                pinned: false,
            })
            .collect::<Vec<_>>();
        let layout = actions::catalog(&definitions, Some(&self.toolbar));
        layout
            .toolbar
            .into_iter()
            .chain(layout.other)
            .map(|i| items[i])
            .collect()
    }
    fn title<'a>(&'a self, item: &'a Entry) -> &'a str {
        self.titles.get(&item.key()).unwrap_or(&item.name)
    }
    fn target(&self, id: Uuid) -> Option<&Target> {
        self.targets.iter().find(|model| model.id == id)
    }
    fn text<'a>(&self, zh: &'a str, en: &'a str) -> &'a str {
        if self.english { en } else { zh }
    }
}

struct Draft {
    original: Option<Entry>,
    entry: Entry,
    arguments: Values,
    input: String,
    original_input: Option<String>,
    input_selection: Option<crate::content::Selection>,
    revision: Uuid,
    instance: Uuid,
    execution: Option<pad::Execution>,
    produced: Option<crate::content::Selection>,
}

impl Draft {
    fn new(entry: Entry, saved: bool) -> Self {
        Self {
            original: saved.then(|| entry.clone()),
            entry,
            arguments: Values::new(),
            input: String::new(),
            original_input: None,
            input_selection: None,
            revision: Uuid::new_v4(),
            instance: Uuid::new_v4(),
            execution: None,
            produced: None,
        }
    }
    fn dirty(&self) -> bool {
        match &self.original {
            Some(base) => base != &self.entry,
            None => self.entry != Entry::blank(self.entry.script(), self.entry.id),
        }
    }
    fn stale(&self, catalog: &Catalog) -> bool {
        catalog.saved(&self.entry) != self.original.as_ref()
    }
    fn running(&self) -> bool {
        self.execution.as_ref().is_some_and(pad::Execution::running)
    }

    fn output(&self) -> Option<&str> {
        self.produced.as_ref()?.single()?.text()
    }

    fn invalidate(&mut self) {
        self.execution.take();
        self.produced = None;
        self.revision = Uuid::new_v4();
    }
}

#[derive(Default)]
struct Editor {
    catalog: Catalog,
    draft: Option<Draft>,
    issue: String,
    parameter_issue: String,
    generation: u64,
    closed: bool,
}

impl Editor {
    fn load(&mut self, entry: Option<Entry>, saved: bool) {
        self.generation = self.generation.wrapping_add(1);
        self.draft = entry.map(|value| Draft::new(value, saved));
        self.issue.clear();
        self.parameter_issue.clear();
    }

    fn load_at(&mut self, index: usize) {
        let items = self.catalog.ordered();
        let next = items
            .get(index)
            .or_else(|| items.last())
            .map(|item| (*item).clone());
        self.load(next, true);
    }

    fn sync(&mut self, catalog: Catalog, committing: bool) -> bool {
        if self.closed
            || catalog.templates.iter().any(Entry::script)
            || catalog.scripts.iter().any(|e| !e.script())
        {
            return false;
        }
        self.catalog = catalog;
        if committing {
            return true;
        }
        if let Some(draft) = self.draft.as_mut() {
            if !draft.stale(&self.catalog) {
                return true;
            }
            draft.invalidate();
            if draft.dirty() {
                self.issue = self.catalog.stale(draft.entry.script()).into();
            } else if let Some(updated) = self.catalog.saved(&draft.entry) {
                let input = std::mem::take(&mut draft.input);
                self.load(Some(updated.clone()), true);
                if let Some(draft) = self.draft.as_mut() {
                    draft.input = input;
                }
            } else {
                self.load_at(0);
            }
        } else {
            self.load_at(0);
        }
        true
    }

    fn current(&self, id: &str) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.entry.key() == id)
    }

    fn duplicate(&mut self) -> bool {
        let Some(draft) = &self.draft else {
            return false;
        };
        if draft.dirty() || draft.stale(&self.catalog) || draft.original.is_none() {
            return false;
        }
        let mut entry = draft.entry.clone();
        let base = format!("{} {}", entry.name, self.catalog.text("副本", "copy"));
        entry.name = actions::editor::duplicate_name(
            base,
            self.catalog
                .ordered()
                .iter()
                .map(|item| item.name.clone())
                .collect(),
        );
        entry.id = Uuid::new_v4();
        if let Body::Prompt { pinned, .. } = &mut entry.body {
            *pinned = false;
        }
        self.load(Some(entry), false);
        true
    }

    fn define_parameters(&mut self, fields: Vec<ActionParameter>) -> bool {
        let Some(draft) = &mut self.draft else {
            return false;
        };
        if let Err(error) = ActionParameter::validate(&fields) {
            self.parameter_issue = self.catalog.field_issue(error, &fields);
            return false;
        }
        draft.entry.parameters = (!fields.is_empty()).then_some(fields);
        self.parameter_issue.clear();
        draft.arguments.clear();
        draft.invalidate();
        self.generation = self.generation.wrapping_add(1);
        self.issue.clear();
        true
    }

    fn edit(&mut self, op: &str, value: &str) -> bool {
        let Some(draft) = &mut self.draft else {
            return false;
        };
        let entry = &mut draft.entry;
        match op {
            "name" => {
                if entry.name != value {
                    value.clone_into(&mut entry.name);
                    draft.invalidate();
                }
            }
            "body" => {
                match &mut entry.body {
                    Body::Prompt { body, .. } => value.clone_into(body),
                    Body::Script { code, .. } => value.clone_into(code),
                }
                draft.invalidate();
            }
            "toggle" => match &mut entry.body {
                Body::Prompt { pinned, .. } => *pinned = !*pinned,
                Body::Script { enabled, .. } => {
                    *enabled = !*enabled;
                    draft.invalidate();
                }
            },
            "target" => {
                let Body::Prompt { model, .. } = &mut entry.body else {
                    return false;
                };
                *model = if value.is_empty() {
                    None
                } else {
                    let Some(model) = Uuid::parse_str(value)
                        .ok()
                        .and_then(|id| self.catalog.target(id))
                    else {
                        return false;
                    };
                    Some(model.id)
                };
            }
            "input" if entry.script() => {
                value.clone_into(&mut draft.input);
                draft.input_selection = None;
                draft.invalidate();
            }
            "preview" if !entry.script() => {
                let Ok(arguments) = serde_json::from_str(value) else {
                    return false;
                };
                draft.arguments = arguments;
            }
            "dismissParameters" => {
                self.parameter_issue.clear();
                return true;
            }
            "definitions" => {
                // GPUI sends an empty id only for newly added fields.
                let Ok(mut fields) = serde_json::from_str::<Vec<serde_json::Value>>(value) else {
                    return false;
                };
                for field in &mut fields {
                    if field.get("id").and_then(|s| s.as_str()) == Some("") {
                        field["id"] = Uuid::new_v4().to_string().into();
                    }
                }
                let Ok(fields) = serde_json::from_value::<Vec<ActionParameter>>(fields.into())
                else {
                    return false;
                };
                return self.define_parameters(fields);
            }
            _ => return false,
        }
        self.generation = self.generation.wrapping_add(1);
        self.issue.clear();
        true
    }

    // Both editors borrow the frozen result, even while its save is pending.
    // An empty text is a result. A missing or stale item is not.
    fn result(
        &self,
        state: &str,
        range: Option<Range<usize>>,
    ) -> Option<crate::content::Selection> {
        let draft = self.draft.as_ref()?;
        if !draft.entry.script()
            || draft.stale(&self.catalog)
            || Uuid::parse_str(state).ok() != Some(draft.revision)
        {
            return None;
        }
        let result = draft.produced.as_ref().filter(|item| item.valid())?;
        Some(match range {
            Some(range) => result.single()?.clone().fragment(range).ok()?.into(),
            None => result.clone(),
        })
    }

    fn use_result(
        &mut self,
        state: &str,
        range: Option<Range<usize>>,
    ) -> Option<crate::content::Selection> {
        let selected = self.result(state, range)?;
        let draft = self.draft.as_mut()?;
        let value = selected.single()?.text()?;
        draft
            .original_input
            .get_or_insert_with(|| std::mem::take(&mut draft.input));
        value.clone_into(&mut draft.input);
        draft.input_selection = Some(selected.clone());
        draft.invalidate();
        self.issue.clear();
        Some(selected)
    }

    fn clear_output(&mut self, op: &str, state: &str) -> Option<()> {
        let draft = self.draft.as_mut()?;
        if !draft.entry.script() || Uuid::parse_str(state).ok() != Some(draft.revision) {
            return None;
        }
        match op {
            "stop" if draft.running() => draft.invalidate(),
            "restore" => {
                draft.input = draft.original_input.take()?;
                draft.input_selection = None;
                draft.invalidate();
            }
            _ => return None,
        }
        self.issue.clear();
        Some(())
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    use super::*;
    use crate::{script::Runner, workspace::jobs};
    use std::{path::PathBuf, sync::OnceLock};

    thread_local! {
        static JOBS: std::cell::RefCell<Option<async_channel::Receiver<jobs::Job>>> = const { std::cell::RefCell::new(None) };
    }

    pub fn worker() -> Runner {
        static PATH: OnceLock<PathBuf> = OnceLock::new();
        let path = PATH.get_or_init(|| {
            let exe = std::env::current_exe().unwrap();
            let name = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            let profile = exe.ancestors().find(|dir| dir.ends_with(name)).unwrap();
            let binary = format!("andthen-worker{}", std::env::consts::EXE_SUFFIX);
            let mut path = profile.join(&binary);
            // A package-only cargo test does not build other workspace binaries.
            if !path.is_file() {
                // Build into an independent target, since the parent cargo
                // process may hold its build lock until tests have returned.
                let target = profile.join("editor-test-worker");
                path = target.join(name).join(binary);
                let mut build = std::process::Command::new(env!("CARGO"));
                build.arg("build").arg("--target-dir").arg(target);
                build.args(["--locked", "-p", "andthen-worker"]);
                if !cfg!(debug_assertions) {
                    build.arg("--release");
                }
                assert!(build.status().unwrap().success());
            }
            assert!(path.is_file());
            path
        });
        Runner::new(path, true)
    }

    pub fn bind(session: &Session) {
        JOBS.replace(Some(jobs::bind()));
        session.tasks.configure_worker(Some(worker()));
    }

    pub fn drive() {
        let job = JOBS.with_borrow(|jobs| jobs.as_ref().unwrap().try_recv().unwrap());
        jobs::drive(job).unwrap();
    }

    pub fn drain() {
        while let Ok(job) = JOBS.with_borrow(|jobs| jobs.as_ref().unwrap().try_recv()) {
            jobs::drive(job).unwrap();
        }
        JOBS.take();
        jobs::shutdown();
    }
}
