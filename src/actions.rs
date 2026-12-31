//! An action is a saved set of parameters for a script. Both built-in and
//! user scripts declare their fields and initial actions in the module.
mod run;

use anyhow::{Result, bail, ensure};
use async_io::Timer;
use futures_util::{FutureExt, select_biased};
pub use run::{Invocation, Request};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;

pub const BUILTINS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/scripts.rs"));
pub type Definitions = indexmap::IndexMap<String, Field>;
pub type Values = serde_json::Map<String, Value>;
pub type Variables = BTreeMap<String, Variable>;
pub type Credentials = BTreeMap<String, Uuid>;

fn accepts(types: &[String], image: bool) -> bool {
    let kind = if image { "image" } else { "text" };
    types.is_empty() || types.iter().any(|t| t == kind)
}

#[derive(Clone, Default, Deserialize)]
pub struct Variable {
    pub secret: bool,
    #[serde(default)]
    id: String,
    #[serde(default)]
    pub credential: Option<Uuid>,
    #[serde(default)]
    pub value: String,
}

impl Variable {
    pub fn new(value: String, secret: bool) -> Self {
        let id = if secret {
            Uuid::new_v4().to_string()
        } else {
            String::new()
        };
        Self {
            secret,
            id,
            value,
            credential: None,
        }
    }

    pub fn binding(&self, name: &str) -> Value {
        if self.id.is_empty() {
            json!({ "ref": name })
        } else {
            json!({ "ref": name, "id": self.id })
        }
    }
}

impl Serialize for Variable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut var =
            serializer.serialize_struct("Variable", 2 + usize::from(self.credential.is_some()))?;
        var.serialize_field("secret", &self.secret)?;
        if self.secret {
            var.serialize_field("id", &self.id)?;
            if let Some(id) = self.credential {
                var.serialize_field("credential", &id)?;
            }
        } else {
            var.serialize_field("value", &self.value)?;
        }
        var.end()
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Localized {
    Text(String),
    Translations(BTreeMap<String, String>),
}

impl Default for Localized {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl Localized {
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Translations(map) => map
                .get(&*rust_i18n::locale())
                .or_else(|| map.get("en"))
                .or_else(|| map.values().next())
                .cloned()
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    #[default]
    Text,
    Textarea,
    Template,
    Secret,
    Number,
    Switch,
    Select,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    #[serde(rename = "type")]
    pub kind: FieldType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub label: Localized,
    pub hint: Localized,
    pub placeholder: Localized,
    pub default: Value,
    pub options: Vec<String>,
    pub suggestions: Option<String>,
    /// Opt in to showing an input only when a template references it.
    #[serde(rename = "whenReferenced", skip_serializing_if = "std::ops::Not::not")]
    pub when_referenced: bool,
    /// Return {text, image: bool} instead of a string for this template.
    #[serde(rename = "withImage", skip_serializing_if = "std::ops::Not::not")]
    pub with_image: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Output {
    pub format: String,
    pub preserve_breaks: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub name: Localized,
    pub icon: String,
    pub accepts: Vec<String>,
    pub settings: Definitions,
    pub params: Definitions,
    pub inputs: Definitions,
    pub output: Output,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Action {
    #[serde(skip, default = "Uuid::new_v4")]
    pub id: Uuid,
    pub name: Localized,
    pub params: Arc<Values>,
    pub credentials: Credentials,
    pub preserve_breaks: Option<bool>,
    pub inactive: Vec<InactiveField>,
}

// Keep values across temporary schema edits, out of the script's arguments.
#[derive(Clone, Serialize, Deserialize)]
pub struct InactiveField {
    name: String,
    kind: FieldType,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    pub credential: Option<Uuid>,
}

#[derive(Clone, Deserialize)]
pub struct Script {
    // Stable across edits in this session, including unsaved trial runs.
    #[serde(skip, default = "Uuid::new_v4")]
    pub id: Uuid,
    pub source: Arc<str>,
    pub meta: Meta,
    pub settings: Values,
    #[serde(default)]
    pub credentials: Credentials,
    #[serde(default)]
    pub inactive: Vec<InactiveField>,
    pub actions: Vec<Action>,
}

fn reconcile(
    values: &mut Values,
    ids: &mut Credentials,
    inactive: &mut Vec<InactiveField>,
    before: &Definitions,
    after: &Definitions,
) {
    for (name, field) in before {
        if after.get(name).is_some_and(|f| f.kind == field.kind) {
            continue;
        }
        let credential = ids.remove(name);
        let value = values
            .remove(name)
            .filter(|v| field.kind != FieldType::Secret || v.is_object());
        if value.is_some() || credential.is_some() {
            inactive.push(InactiveField {
                name: name.clone(),
                kind: field.kind,
                value,
                credential,
            });
        }
    }
    inactive.retain_mut(|entry| {
        if !after.get(&entry.name).is_some_and(|f| f.kind == entry.kind) {
            return true;
        }
        if let Some(id) = entry.credential {
            ids.insert(entry.name.clone(), id);
            values.insert(entry.name.clone(), Value::Null);
        } else if let Some(value) = entry.value.take() {
            values.insert(entry.name.clone(), value);
        }
        false
    });
}

impl Action {
    pub fn preserve_breaks(&self, output: &Output) -> bool {
        self.preserve_breaks.unwrap_or(output.preserve_breaks)
    }

    pub fn update_fields(&mut self, before: &Definitions, after: &Definitions) {
        if before != after {
            reconcile(
                Arc::make_mut(&mut self.params),
                &mut self.credentials,
                &mut self.inactive,
                before,
                after,
            );
        }
    }
}

impl Script {
    pub async fn load(name: String, source: String) -> Result<Self> {
        #[derive(Deserialize)]
        struct Exports {
            meta: Option<Meta>,
            presets: Vec<Action>,
        }
        // Loading metadata runs top-level JS. Dropping describe interrupts its worker.
        let description = select_biased! {
            result = andthen_javascript::describe(source.clone()).fuse() => result?,
            _ = Timer::after(Duration::from_secs(5)).fuse() => bail!("Script initialization timed out"),
        };
        let Exports { meta, mut presets } = serde_json::from_value(description)?;
        let mut meta = meta.unwrap_or_default();
        if meta.name.text().trim().is_empty() {
            meta.name = Localized::Text(name);
        }
        // A reference is a user choice, never an instruction from imported JS.
        for field in meta
            .settings
            .values()
            .chain(meta.params.values())
            .chain(meta.inputs.values())
        {
            ensure!(
                !field.default.is_object(),
                "Field defaults must be literal values"
            );
        }
        for action in &presets {
            ensure!(
                action.credentials.is_empty()
                    && action.inactive.is_empty()
                    && !action.params.values().any(Value::is_object),
                "Preset parameters must be literal values"
            );
        }
        if presets.is_empty() {
            presets.push(Action {
                id: Uuid::new_v4(),
                name: meta.name.clone(),
                ..Default::default()
            });
        }
        Ok(Self {
            id: Uuid::new_v4(),
            source: source.into(),
            meta,
            settings: Values::new(),
            credentials: Credentials::new(),
            inactive: Vec::new(),
            actions: presets,
        })
    }

    // A bundled script may replace an exact earlier version, never a user's edits.
    pub fn updated_builtin(&self) -> Option<(&'static str, &'static str)> {
        let hash = hex::encode(Sha256::digest(self.source.as_bytes()));
        BUILTINS.iter().copied().find(|(_, source)| {
            source
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("// replaces: "))
                .is_some_and(|versions| versions.split_whitespace().any(|v| v == hash))
        })
    }

    pub fn accepts(&self, image: bool) -> bool {
        accepts(&self.meta.accepts, image)
    }

    pub fn replace(&mut self, old: &Script) {
        self.id = old.id;
        self.meta.name = old.meta.name.clone();
        self.credentials = old.credentials.clone();
        self.settings = old.settings.clone();
        self.inactive = old.inactive.clone();
        reconcile(
            &mut self.settings,
            &mut self.credentials,
            &mut self.inactive,
            &old.meta.settings,
            &self.meta.settings,
        );
        self.actions = old.actions.clone();
        for action in &mut self.actions {
            action.update_fields(&old.meta.params, &self.meta.params);
        }
    }
}

impl Serialize for Script {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Persist references, never literal credentials. Borrow the source and metadata.
        fn saved<'a>(fields: &Definitions, values: &'a Values) -> BTreeMap<&'a String, &'a Value> {
            values
                .iter()
                .filter(|(key, value)| {
                    fields.get(*key).is_some_and(|field| {
                        field.kind != FieldType::Secret || value.get("ref").is_some()
                    })
                })
                .collect()
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Preset<'a> {
            name: &'a Localized,
            params: BTreeMap<&'a String, &'a Value>,
            #[serde(skip_serializing_if = "Credentials::is_empty")]
            credentials: &'a Credentials,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            inactive: &'a Vec<InactiveField>,
            preserve_breaks: Option<bool>,
        }
        let actions: Vec<_> = self
            .actions
            .iter()
            .map(|action| Preset {
                name: &action.name,
                params: saved(&self.meta.params, &action.params),
                credentials: &action.credentials,
                inactive: &action.inactive,
                preserve_breaks: action.preserve_breaks,
            })
            .collect();
        let mut script = serializer.serialize_struct(
            "Script",
            4 + usize::from(!self.credentials.is_empty()) + usize::from(!self.inactive.is_empty()),
        )?;
        script.serialize_field("source", &self.source)?;
        script.serialize_field("meta", &self.meta)?;
        script.serialize_field("settings", &saved(&self.meta.settings, &self.settings))?;
        if !self.credentials.is_empty() {
            script.serialize_field("credentials", &self.credentials)?;
        }
        if !self.inactive.is_empty() {
            script.serialize_field("inactive", &self.inactive)?;
        }
        script.serialize_field("actions", &actions)?;
        script.end()
    }
}
