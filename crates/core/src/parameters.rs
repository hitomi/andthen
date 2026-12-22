use crate::whitespace;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParameterKind {
    Choice,
    Text,
    Toggle,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DefaultSource {
    TargetLanguage,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ActionParameter {
    pub id: Uuid,
    pub key: String,
    pub label: String,
    pub kind: ParameterKind,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub default_value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_source: Option<DefaultSource>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParameterIssue {
    Duplicate,
    MissingLabel,
    InvalidKey,
    InvalidOptions,
    InvalidDefault,
    InvalidChoice(usize),
    InvalidToggle(usize),
    Required(usize),
    UnknownOverride,
}

/// A preview needs to know which localized placeholders to insert. The original
/// input bytes stay in the caller, including canonically equivalent overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Source {
    Default = 0,
    Override = 1,
    Placeholder = 2,
}

fn blank(value: &str) -> bool {
    value.chars().all(whitespace)
}

// Compare canonically equivalent strings without rewriting the values sent to scripts.
fn canonical(value: &str) -> String {
    value.nfc().collect()
}

fn valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    key != "__proto__"
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl ActionParameter {
    pub fn token(&self) -> String {
        format!("{{{{param.{}}}}}", self.key)
    }

    pub fn script_expression(&self) -> String {
        format!("params.{}", self.key)
    }

    pub fn validate(fields: &[Self]) -> Result<(), ParameterIssue> {
        use ParameterIssue::*;
        let mut keys = HashSet::new();
        let mut ids = HashSet::new();
        if fields
            .iter()
            .any(|f| !keys.insert(canonical(&f.key)) || !ids.insert(f.id))
        {
            return Err(Duplicate);
        }
        for field in fields {
            if blank(&field.label) {
                return Err(MissingLabel);
            }
            if !valid_key(&field.key) {
                return Err(InvalidKey);
            }
            match field.kind {
                ParameterKind::Choice => {
                    let mut choices = HashSet::new();
                    if field
                        .options
                        .iter()
                        .any(|s| blank(s) || !choices.insert(canonical(s)))
                        || !choices.contains(&canonical(&field.default_value))
                    {
                        return Err(InvalidOptions);
                    }
                }
                ParameterKind::Toggle
                    if !matches!(field.default_value.as_str(), "true" | "false") =>
                {
                    return Err(InvalidDefault);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(
        fields: &[Self],
        overrides: &HashMap<String, String>,
        preview: bool,
    ) -> Result<Vec<Source>, ParameterIssue> {
        use ParameterIssue::*;
        Self::validate(fields)?;
        let mut sources = Vec::with_capacity(fields.len());
        let mut used = 0;
        for (index, field) in fields.iter().enumerate() {
            let (value, mut source) = match overrides.get(&field.key) {
                Some(s) => {
                    used += 1;
                    (s, Source::Override)
                }
                None => (&field.default_value, Source::Default),
            };
            match field.kind {
                ParameterKind::Choice => {
                    if !field.options.iter().any(|s| s.nfc().eq(value.nfc())) {
                        return Err(InvalidChoice(index));
                    }
                }
                ParameterKind::Toggle if !matches!(value.as_str(), "true" | "false") => {
                    return Err(InvalidToggle(index));
                }
                ParameterKind::Text if blank(value) => {
                    if !preview {
                        return Err(Required(index));
                    }
                    source = Source::Placeholder;
                }
                _ => {}
            }
            sources.push(source);
        }
        if used != overrides.len() {
            return Err(UnknownOverride);
        }
        Ok(sources)
    }

    pub fn values(
        fields: &[Self],
        overrides: &HashMap<String, String>,
        placeholder: Option<&dyn Fn(&str) -> String>,
    ) -> Result<HashMap<String, String>, ParameterIssue> {
        let sources = Self::resolve(fields, overrides, placeholder.is_some())?;
        Ok(fields
            .iter()
            .zip(sources)
            .map(|(field, source)| {
                let value = match source {
                    Source::Default => field.default_value.clone(),
                    Source::Override => overrides[&field.key].clone(),
                    Source::Placeholder => {
                        placeholder.expect("preview has a formatter")(&field.label)
                    }
                };
                (field.key.clone(), value)
            })
            .collect())
    }
}
