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

pub const BUILTINS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/scripts.rs"));
pub type Definitions = indexmap::IndexMap<String, Field>;
pub type Values = serde_json::Map<String, Value>;
pub type Variables = BTreeMap<String, Variable>;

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
    pub value: String,
}

impl Variable {
    pub fn new(value: String, secret: bool) -> Self {
        let id = if secret {
            uuid::Uuid::new_v4().to_string()
        } else {
            String::new()
        };
        Self { secret, id, value }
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
        let mut var = serializer.serialize_struct("Variable", 2)?;
        var.serialize_field("secret", &self.secret)?;
        if self.secret {
            var.serialize_field("id", &self.id)?;
        } else {
            var.serialize_field("value", &self.value)?;
        }
        var.end()
    }
}

#[derive(Clone, Serialize, Deserialize)]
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

#[derive(Clone, Default, Serialize, Deserialize)]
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

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Action {
    pub name: Localized,
    pub params: Arc<Values>,
    pub preserve_breaks: Option<bool>,
}

#[derive(Deserialize)]
pub struct Script {
    pub source: Arc<str>,
    pub meta: Meta,
    pub settings: Values,
    pub actions: Vec<Action>,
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
                !action.params.values().any(Value::is_object),
                "Preset parameters must be literal values"
            );
        }
        if presets.is_empty() {
            presets.push(Action {
                name: meta.name.clone(),
                ..Default::default()
            });
        }
        Ok(Self {
            source: source.into(),
            meta,
            settings: Values::new(),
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

    // A changed script must be explicitly given its credentials again.
    pub fn replace(&mut self, old: &Script) {
        fn retain(values: &mut Values, before: &Definitions, after: &Definitions) {
            values.retain(|key, _| {
                after.get(key).is_some_and(|f| {
                    f.kind != FieldType::Secret
                        && before.get(key).is_some_and(|old| old.kind == f.kind)
                })
            });
        }
        self.meta.name = old.meta.name.clone();
        self.settings = old.settings.clone();
        retain(&mut self.settings, &old.meta.settings, &self.meta.settings);
        self.actions = old.actions.clone();
        for action in &mut self.actions {
            retain(
                Arc::make_mut(&mut action.params),
                &old.meta.params,
                &self.meta.params,
            );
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
            preserve_breaks: Option<bool>,
        }
        let actions: Vec<_> = self
            .actions
            .iter()
            .map(|action| Preset {
                name: &action.name,
                params: saved(&self.meta.params, &action.params),
                preserve_breaks: action.preserve_breaks,
            })
            .collect();
        let mut script = serializer.serialize_struct("Script", 4)?;
        script.serialize_field("source", &self.source)?;
        script.serialize_field("meta", &self.meta)?;
        script.serialize_field("settings", &saved(&self.meta.settings, &self.settings))?;
        script.serialize_field("actions", &actions)?;
        script.end()
    }
}

#[derive(Clone)]
pub enum Input {
    Text(Arc<str>),
    Image {
        bytes: Arc<Vec<u8>>,
        mime: &'static str,
    },
}
