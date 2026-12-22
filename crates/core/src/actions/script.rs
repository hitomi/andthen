//! Validate script definitions without running code. Only metadata crosses
//! this boundary; QuickJS remains isolated in the separate worker process.
use crate::{ActionParameter, ParameterIssue, ParameterKind, whitespace};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Script {
    pub id: Uuid,
    pub name: String,
    pub blank: bool,
    pub code_bytes: usize,
    pub parameters: Vec<ActionParameter>,
}

#[derive(Serialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Failure {
    DuplicateId,
    MissingName,
    DuplicateName,
    EmptyCode,
    InvalidFields,
    TooLong,
}

#[derive(Serialize, Debug, Eq, PartialEq)]
pub struct Issue {
    pub index: usize,
    pub failure: Failure,
}

pub(super) fn validate_one(script: &Script, duplicate: bool) -> Option<Failure> {
    let failure = if script.name.trim_matches(whitespace).is_empty() {
        Failure::MissingName
    } else if duplicate {
        Failure::DuplicateName
    } else if script.blank {
        Failure::EmptyCode
    } else if ActionParameter::validate(&script.parameters).is_err() {
        Failure::InvalidFields
    } else if script.code_bytes > 128 * 1024 {
        Failure::TooLong
    } else {
        return None;
    };
    Some(failure)
}

pub fn validate(scripts: &[Script]) -> Option<Issue> {
    let mut ids = HashSet::new();
    let mut names = HashMap::new();
    let names_in_order: Vec<_> = scripts
        .iter()
        .map(|s| {
            let name = s.name.trim_matches(whitespace).nfc().collect::<String>();
            *names.entry(name.clone()).or_insert(0) += 1usize;
            name
        })
        .collect();
    if let Some(index) = scripts.iter().position(|s| !ids.insert(s.id)) {
        return Some(Issue {
            index,
            failure: Failure::DuplicateId,
        });
    }
    for (index, script) in scripts.iter().enumerate() {
        let name = &names_in_order[index];
        let Some(failure) = validate_one(script, names[name] > 1) else {
            continue;
        };
        return Some(Issue { index, failure });
    }
    None
}

/// Script parameters are JSON strings or booleans on the worker pipe.
#[derive(Serialize, Debug, Eq, PartialEq)]
#[serde(untagged)]
pub enum Argument {
    Text(String),
    Toggle(bool),
}

pub fn arguments(
    fields: &[ActionParameter],
    overrides: &HashMap<String, String>,
) -> Result<HashMap<String, Argument>, ParameterIssue> {
    let mut values = ActionParameter::values(fields, overrides, None)?;
    let mut result = HashMap::with_capacity(fields.len());
    for field in fields {
        let value = values
            .remove(&field.key)
            .ok_or(ParameterIssue::UnknownOverride)?;
        let argument = match field.kind {
            ParameterKind::Toggle => Argument::Toggle(value == "true"),
            _ => Argument::Text(value),
        };
        result.insert(field.key.clone(), argument);
    }
    Ok(result)
}
