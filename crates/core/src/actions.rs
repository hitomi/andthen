//! Portable follow-up catalog and execution policies. Callers retain the
//! original definitions: menus and shortcuts must execute the same snapshot.
pub mod editor;
pub mod library;
pub mod script;
pub mod service;

use crate::{ActionParameter, DefaultSource, ParameterKind, whitespace};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct Definition {
    // Persistent shortcut key, including the type namespace.
    pub id: String,
    pub pinned: bool,
}

#[derive(Serialize, Default, Debug, PartialEq, Eq)]
pub struct Layout {
    pub toolbar: Vec<usize>,
    pub other: Vec<usize>,
}

pub fn catalog(items: &[Definition], order: Option<&[String]>) -> Layout {
    let mut available = HashMap::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        available.entry(item.id.as_str()).or_insert(i);
    }
    let mut result = Layout::default();
    let mut pin = |key: &str| {
        if let Some(i) = available.remove(key) {
            result.toolbar.push(i);
        }
    };
    if let Some(order) = order {
        for key in order {
            pin(key);
        }
    } else {
        for item in items.iter().filter(|item| item.pinned) {
            pin(&item.id);
        }
    }
    result.other = items
        .iter()
        .filter_map(|item| available.remove(item.id.as_str()))
        .collect();
    result
}

// A recommendation requires a complete, unmodified stock script, checked
// by the host against the stored UTF-8 source. Names alone are insufficient.
#[repr(C)]
pub struct Candidate {
    pub id: [u8; 16],
    pub script: bool,
    pub enabled: bool,
    pub original: bool,
    pub template_allowed: bool,
}

const FORMAT_JSON: Uuid = Uuid::from_u128(0x00000000_0000_4000_8000_000000000103);
const COMPACT_JSON: Uuid = Uuid::from_u128(0x00000000_0000_4000_8000_000000000104);

pub fn choices(
    items: &[Candidate],
    pinned: usize,
    text: bool,
    files: bool,
    suggestion: Option<Uuid>,
) -> (Layout, usize) {
    let mut result = Layout::default();
    if files {
        return (result, 0);
    }
    let mut seen = HashSet::new();
    if text && let Some(id) = suggestion {
        for wanted in [Some(id), (id == FORMAT_JSON).then_some(COMPACT_JSON)]
            .into_iter()
            .flatten()
        {
            if let Some(i) = items.iter().position(|item| {
                item.script && item.enabled && item.original && item.id == *wanted.as_bytes()
            }) {
                result.toolbar.push(i);
                seen.insert((true, items[i].id));
            }
        }
    }
    let promoted = result.toolbar.len();
    for (i, item) in items.iter().enumerate() {
        let accepts = if item.script {
            text
        } else {
            item.template_allowed
        };
        if item.enabled && accepts && seen.insert((item.script, item.id)) {
            if i < pinned {
                result.toolbar.push(i);
            } else {
                result.other.push(i);
            }
        }
    }
    (result, promoted)
}

pub fn inputs(
    body: &str,
    fields: Vec<ActionParameter>,
    language: Option<&str>,
) -> Vec<ActionParameter> {
    let language = language.filter(|s| !s.trim_matches(whitespace).is_empty());
    if fields.is_empty() {
        return fields;
    }
    let variables = crate::intelligence::template_variables(body);
    fields
        .into_iter()
        .filter(|field| variables.contains(&format!("param.{}", field.key)))
        .map(|mut field| {
            if field.kind == ParameterKind::Choice
                && field.default_source == Some(DefaultSource::TargetLanguage)
                && let Some(value) = language
            {
                field.default_value = value.to_owned();
                if !field.options.iter().any(|s| s.nfc().eq(value.nfc())) {
                    field.options.push(value.to_owned());
                }
            }
            field
        })
        .collect()
}
