use andthen_core::{
    ActionParameter, DefaultSource, ParameterKind,
    actions::{
        Candidate, Definition, Layout, catalog, choices, inputs,
        service::{Change, KeyPlan, Model, Service},
    },
};
use uuid::Uuid;

#[test]
fn catalog_persists_an_explicit_empty_layout_and_separates_action_kinds() {
    let items = ["template.x", "script.x", "script.x", "template.y"].map(|id| Definition {
        id: id.into(),
        pinned: id == "script.x",
    });
    assert_eq!(
        catalog(&items, None),
        Layout {
            toolbar: vec![1],
            other: vec![0, 3]
        }
    );
    assert_eq!(
        catalog(&items, Some(&[])),
        Layout {
            toolbar: vec![],
            other: vec![0, 1, 3]
        }
    );
    let saved = ["removed", "template.x", "template.x", "script.x"].map(String::from);
    assert_eq!(
        catalog(&items, Some(&saved)),
        Layout {
            toolbar: vec![0, 1],
            other: vec![3]
        }
    );
}

#[test]
fn original_json_tools_are_suggested_once_even_across_the_toolbar_boundary() {
    let format = Uuid::parse_str("00000000-0000-4000-8000-000000000103").unwrap();
    let compact = Uuid::parse_str("00000000-0000-4000-8000-000000000104").unwrap();
    let script = |id: Uuid| Candidate {
        id: *id.as_bytes(),
        script: true,
        enabled: true,
        original: true,
        template_allowed: false,
    };
    let mut items = [
        Candidate {
            script: false,
            template_allowed: true,
            ..script(format)
        },
        script(compact),
        script(format),
    ];
    let (result, promoted) = choices(&items, 2, true, false, Some(format));
    assert_eq!(promoted, 2);
    assert_eq!(
        result,
        Layout {
            toolbar: vec![2, 1, 0],
            other: vec![]
        }
    );
    items[2].original = false;
    items[1].enabled = false;
    assert_eq!(
        choices(&items, 2, true, false, Some(format)),
        (
            Layout {
                toolbar: vec![0],
                other: vec![2]
            },
            0
        )
    );
    assert_eq!(
        choices(&items, 2, false, false, Some(format)).0,
        Layout {
            toolbar: vec![0],
            other: vec![]
        }
    );
    assert_eq!(
        choices(&items, 2, true, true, Some(format)).0,
        Layout::default()
    );
}

#[test]
fn script_invocation_needs_a_live_explicit_text_source() {
    use andthen_core::{content::*, operation::*};
    let reference = ContentRef::new(Uuid::from_u128(1), 1).unwrap();
    let op = Operation::script(Uuid::from_u128(2), 1, vec![]);
    let caps = Capabilities {
        scripts: true,
        ..Default::default()
    };
    let text = Selection::one(Revision::text(
        reference,
        Origin::Selection,
        Retention::Session,
        "ok",
    ));
    assert_eq!(op.offer(&text, &caps).status, Status::Ready);
    let files = Selection::one(
        Revision::files(
            reference,
            Origin::Clipboard,
            Retention::Session,
            vec![FileRef {
                path: "example".into(),
                availability: Availability::Ready,
                identity: (2, 3),
                revision: None,
            }],
        )
        .unwrap(),
    );
    let image = Selection::one(Revision::image(
        reference,
        Origin::Screenshot,
        Retention::Session,
        Asset {
            digest: "image".into(),
            bytes: Some(1),
            availability: Availability::Ready,
        },
    ));
    for input in [&files, &image] {
        assert_eq!(
            op.offer(input, &caps).status,
            Status::Forbidden(Reason::Representation)
        )
    }
    assert_eq!(
        op.clone().with_enabled(false).offer(&text, &caps).status,
        Status::Forbidden(Reason::Disabled)
    );
    assert_eq!(
        op.offer(
            &text,
            &Capabilities {
                automatic: true,
                ..caps
            }
        )
        .status,
        Status::Forbidden(Reason::ExplicitInvocation)
    );
}

#[test]
fn language_override_preserves_original_option_bytes_and_hides_unused_fields() {
    let value = ActionParameter {
        id: Uuid::nil(),
        key: "language".into(),
        label: "目标语言".into(),
        kind: ParameterKind::Choice,
        options: vec!["中文".into(), "é".into()],
        default_value: "中文".into(),
        default_source: Some(DefaultSource::TargetLanguage),
    };
    let hidden = ActionParameter {
        key: "unused".into(),
        ..value.clone()
    };
    let fields = inputs(
        "{{param.language}}",
        vec![hidden, value.clone()],
        Some("e\u{301}"),
    );
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].options, value.options);
    assert_eq!(fields[0].default_value, "e\u{301}");
}

#[test]
fn changed_address_retires_the_old_key_and_renamed_models_get_new_ids() {
    let service = |name: &str| Service {
        id: Uuid::nil(),
        name: "供应商".into(),
        models: vec![Model {
            id: Uuid::nil(),
            name: name.into(),
            context_characters: 4096,
            max_images: 0,
        }],
    };
    let mut change = Change {
        service: service("first"),
        services: vec![],
        has_default: false,
        endpoint_changed: false,
        replace_key: false,
    };
    let initial = change.plan();
    assert!(initial.make_default);
    assert_eq!(initial.key, KeyPlan::Keep);
    change.services.push(service("previous"));
    change.endpoint_changed = true;
    let next = change.plan();
    assert_eq!(next.key, KeyPlan::Move);
    assert_eq!(next.reset_ids, vec![0]);
    assert!(!next.make_default);
    change.service.models[0].max_images = -1;
    assert!(change.plan().invalid_models);
}
