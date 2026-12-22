use andthen_core::{
    ActionParameter, CaptureDelivery, ClipboardCategory, ClipboardFilter, ParameterIssue,
    ParameterKind,
};
use serde::Deserialize;
use std::collections::HashMap;
use uuid::Uuid;

const PARAMETERS: &str = include_str!("fixtures/parameters.json");
const CONFIRMATION: &str = include_str!("fixtures/confirmation.json");

#[test]
fn clipboard_scope_is_explicit() {
    use ClipboardCategory::*;
    for category in [All, Text, Image, Files, Favorites] {
        let blank = ClipboardFilter {
            query: " \n\u{200b}\u{3000}",
            category,
        };
        assert_eq!(blank.term(), "");
        assert_eq!(blank.is_filtered(), category != All);
        let search = ClipboardFilter {
            query: "\t %_\0 汉 \r\n",
            category,
        };
        assert_eq!(search.term(), "%_\0 汉");
        assert!(search.is_filtered());
    }
    for invalid in ["Unknown", "全部", "Text", ""] {
        assert!(serde_json::from_value::<ClipboardCategory>(invalid.into()).is_err());
    }
}

#[test]
fn capture_confirmation() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    enum Step {
        CopyText,
        CopyFailed,
        Edit,
    }
    #[derive(Deserialize)]
    struct Scenario {
        steps: Vec<Step>,
        confirm: CaptureDelivery,
    }
    let cases: Vec<Scenario> = serde_json::from_str(CONFIRMATION).unwrap();
    assert!(!cases.is_empty());
    for sample in cases {
        let mut delivery = CaptureDelivery::default();
        for step in sample.steps {
            delivery = match step {
                Step::CopyText => delivery.after_text_copy(true),
                Step::CopyFailed => delivery.after_text_copy(false),
                Step::Edit => delivery,
            };
        }
        assert_eq!(delivery, sample.confirm);
    }
}

fn field(key: &str, id: u128) -> ActionParameter {
    ActionParameter {
        id: Uuid::from_u128(id),
        key: key.into(),
        label: key.into(),
        kind: ParameterKind::Text,
        options: vec![],
        default_value: String::new(),
        default_source: None,
    }
}

#[test]
fn parameter_examples_resolve_values_and_reject_invalid_input() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Example {
        key: String,
        kind: ParameterKind,
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        default_value: String,
        value: String,
        expected: Option<String>,
        error: Option<String>,
    }
    let examples: Vec<Example> = serde_json::from_str(PARAMETERS).unwrap();
    assert!(!examples.is_empty());
    for ex in examples {
        let parameter = ActionParameter {
            kind: ex.kind,
            options: ex.options,
            default_value: ex.default_value,
            ..field(&ex.key, 1)
        };
        let overrides = HashMap::from([(ex.key.clone(), ex.value)]);
        let result = ActionParameter::values(&[parameter], &overrides, None);
        use ParameterIssue::*;
        let expected = match ex.error.as_deref() {
            Some("invalidKey") => Err(InvalidKey),
            Some("required") => Err(Required(0)),
            Some("invalidChoice") => Err(InvalidChoice(0)),
            Some("invalidToggle") => Err(InvalidToggle(0)),
            Some(other) => panic!("unknown case {other}"),
            None => Ok(HashMap::from([(ex.key, ex.expected.unwrap())])),
        };
        assert_eq!(result, expected);
    }
}

#[test]
fn validation_order_and_preview() {
    use ParameterIssue::*;
    let mut a = field("key", 1);
    a.label = " ".into();
    let b = field("other", 1);
    assert_eq!(ActionParameter::validate(&[a.clone(), b]), Err(Duplicate));
    assert_eq!(ActionParameter::validate(&[a]), Err(MissingLabel));
    let lang = ActionParameter {
        kind: ParameterKind::Choice,
        options: vec!["é".into()],
        default_value: "e\u{301}".into(),
        ..field("lang", 2)
    };
    let mut invalid = lang.clone();
    invalid.options.push("e\u{301}".into());
    assert_eq!(ActionParameter::validate(&[invalid]), Err(InvalidOptions));
    assert_eq!(lang.token(), "{{param.lang}}");
    assert_eq!(lang.script_expression(), "params.lang");
    let fields = [lang, field("name", 3)];
    let extra = HashMap::from([("stale".to_owned(), "abc".to_owned())]);
    assert_eq!(
        ActionParameter::values(&fields, &extra, None),
        Err(Required(1))
    );
    let preview = |key: &str| format!("[{key}]");
    assert_eq!(
        ActionParameter::values(&fields, &extra, Some(&preview)),
        Err(UnknownOverride)
    );
    let values = ActionParameter::values(&fields, &HashMap::new(), Some(&preview)).unwrap();
    assert_eq!(values["name"], "[name]");
    assert_eq!(values["lang"], "e\u{301}");
}

#[test]
fn clipboard_identity_keeps_v1_bytes_and_separates_content_kinds() {
    use andthen_core::storage::ClipboardIdentity::*;
    assert_eq!(Image("abc").fingerprint(), "image:abc");
    assert_eq!(
        Text("abc").fingerprint(),
        "text:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        Paths(b"abc").fingerprint(),
        "files:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_ne!(Text("é").fingerprint(), Text("e\u{301}").fingerprint());
    assert_ne!(Text("a").fingerprint(), Text("a\0").fingerprint());
}
