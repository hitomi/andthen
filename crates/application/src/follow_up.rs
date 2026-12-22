//! A menu may be invalidated by a synchronous platform callback. Its only
//! responsibility here is to validate the still-selected definition and freeze
//! submitted arguments. Content matching and execution are owned by Tasks.
use andthen_core::{ActionParameter, actions};
use serde::Deserialize;
use std::{cell::Cell, collections::HashMap};
#[derive(Deserialize, Default)]
pub struct Parameters {
    pub body: Option<String>,
    pub language: Option<String>,
    #[serde(default)]
    pub fields: Vec<ActionParameter>,
    pub overrides: Option<HashMap<String, String>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Superseded,
    Stale,
    Files,
    Text,
    Deleted,
    Invalid(String),
    Platform,
}

type Values = HashMap<String, String>;

impl Parameters {
    pub(crate) fn plan(self, script: bool, english: bool) -> Result<Option<Values>, Failure> {
        let fields = if script {
            self.fields
        } else {
            actions::inputs(
                self.body.as_deref().unwrap_or_default(),
                self.fields,
                self.language.as_deref(),
            )
        };
        let error =
            |issue| Failure::Invalid(crate::editor::parameter_issue(issue, &fields, english));
        // Absence opens a parameter prompt. An explicit empty map is an
        // instruction to validate and freeze all defaults now.
        match self.overrides {
            Some(values) => ActionParameter::values(&fields, &values, None)
                .map(Some)
                .map_err(error),
            None => ActionParameter::validate(&fields)
                .map(|_| None)
                .map_err(error),
        }
    }
}

/// The user's immutable selection. A later async image edit must not redirect
/// the action to a different revision or change the text sent by OCR.
pub struct Source<'a> {
    pub record: uuid::Uuid,
    pub digest: Option<&'a str>,
    pub markup: Option<&'a [u8]>,
    pub ocr: Option<&'a str>,
}

#[derive(Default)]
pub struct Dispatcher(Cell<u64>);

impl Dispatcher {
    pub fn begin(&self) -> u64 {
        let generation = self.0.get().wrapping_add(1);
        self.0.set(generation);
        generation
    }
    pub fn check(&self, generation: u64) -> Result<(), Failure> {
        if self.0.get() == generation {
            Ok(())
        } else {
            Err(Failure::Superseded)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reentrant_dismissal_supersedes_outer_launch() {
        let gate = Dispatcher::default();
        let outer = gate.begin();
        let inner = gate.begin();
        assert_eq!(gate.check(outer), Err(Failure::Superseded));
        assert_eq!(gate.check(inner), Ok(()));
    }

    #[test]
    fn language_defaults_are_frozen_and_error_labels_follow_original_fields() {
        let metadata = serde_json::json!({
            "body":"{{param.lang}} {{text}}","language":"Français",
            "fields":[
                {"id":"00000000-0000-4000-8000-000000000001","key":"unused","label":"Other","kind":"text"},
                {"id":"00000000-0000-4000-8000-000000000002","key":"lang","label":"Language",
                    "kind":"choice","options":["English"],"defaultValue":"English","defaultSource":"targetLanguage"}
            ]
        });
        let params = || serde_json::from_value::<Parameters>(metadata.clone()).unwrap();
        assert_eq!(params().plan(false, true).unwrap(), None);
        let mut defaults = params();
        defaults.overrides = Some(HashMap::new());
        assert_eq!(
            defaults.plan(false, true).unwrap(),
            Some(HashMap::from([("lang".into(), "Français".into())]))
        );
        let mut invalid = params();
        invalid.overrides = Some(HashMap::from([("lang".into(), "invalid".into())]));
        assert_eq!(
            invalid.plan(false, true),
            Err(Failure::Invalid("Choose Language again.".into()))
        );
    }
}
