use super::*;
use crate::{
    ParameterKind,
    content::{
        Asset, Availability, ContentRef, FileRef, Origin, Retention, Revision, Role, Selection,
    },
};
use Status::*;
use std::collections::HashMap;

fn reference(version: u64) -> ContentRef {
    ContentRef::new(Uuid::from_u128(0xab), version).unwrap()
}
fn text() -> Revision {
    Revision::text(reference(1), Origin::Operation, Retention::Session, "a答案")
}
fn image(origin: Origin, availability: Availability) -> Revision {
    Revision::image(
        reference(2),
        origin,
        Retention::Library,
        Asset {
            digest: "aa".repeat(32),
            availability,
            bytes: Some(512),
        },
    )
}
fn script() -> Operation {
    Operation::script(reference(1).id(), 2, vec![])
}
fn caps() -> Capabilities {
    Capabilities {
        scripts: true,
        ai: true,
        max_images: Some(1),
        ocr: true,
        barcode: true,
        library: true,
        ..Default::default()
    }
}
#[test]
fn result_and_new_source_do_not_change_the_catalog() {
    let local = Operation::text_transform("local", 1, Quantity::One).unwrap();
    let ops = [
        local,
        script(),
        Operation::template(reference(1).id(), 1, "translate {{text}}", vec![], None),
    ];
    for origin in [
        Origin::Clipboard,
        Origin::Selection,
        Origin::Import,
        Origin::Authored,
        Origin::Operation,
    ] {
        for retention in [Retention::Session, Retention::Library] {
            let selected = Revision::text(reference(1), origin, retention, "a答案")
                .select()
                .fragment(1..7)
                .unwrap();
            let selection = Selection::from(selected);
            for op in &ops {
                assert_eq!(op.offer(&selection, &caps()).status, Ready);
            }
            let disabled = Capabilities {
                automatic: true,
                ..caps()
            };
            assert_eq!(ops[0].offer(&selection, &disabled).status, Ready);
            for op in &ops[1..] {
                assert_eq!(
                    op.offer(&selection, &disabled).status,
                    Forbidden(Reason::ExplicitInvocation)
                );
            }
        }
    }
    for origin in [
        Origin::Screenshot,
        Origin::Snapshot,
        Origin::Import,
        Origin::Operation,
    ] {
        let op = Operation::new(
            OperationId::Builtin(Builtin::RecognizeText),
            1,
            Shape::List(Quantity::One, IMAGE),
            Outputs::Content(Kind::Text, Quantity::ZeroOrMore),
            UsePurpose::Recognition,
        )
        .requiring(&[Requirement::Ocr]);
        for (state, status) in [
            (Availability::Ready, Ready),
            (Availability::Offline, Unavailable(Reason::Offline)),
            (Availability::Missing, Unavailable(Reason::Missing)),
            (Availability::Replaced, Forbidden(Reason::Replaced)),
            (Availability::Unreadable, Unavailable(Reason::Unreadable)),
        ] {
            let input = Selection::one(image(origin, state));
            assert_eq!(op.offer(&input, &caps()).status, status);
        }
    }
}

#[test]
fn files_require_explicit_paths_and_protected_images_never_fall_back_to_originals() {
    let input = Revision::files(
        reference(1),
        Origin::Clipboard,
        Retention::Session,
        vec![FileRef {
            path: "/synthetic/测试".into(),
            identity: (1, 2),
            revision: None,
            availability: Availability::Ready,
        }],
    )
    .unwrap()
    .select();
    assert_eq!(
        script().offer(&input.clone().into(), &caps()).status,
        Forbidden(Reason::Representation)
    );
    let explicit = input.restrict(Rep::FilePaths).unwrap();
    assert_eq!(script().offer(&explicit.into(), &caps()).status, Ready);
    let asset = |availability| Asset {
        digest: "ff".repeat(32),
        availability,
        bytes: Some(1),
    };
    let protected = Revision::editable_image(
        reference(1),
        Origin::Screenshot,
        Retention::Session,
        asset(Availability::Offline),
        asset(Availability::Ready),
    )
    .select();
    let qr = Operation::new(
        OperationId::Builtin(Builtin::ReadQr),
        1,
        Shape::List(Quantity::One, IMAGE),
        Outputs::Content(Kind::Text, Quantity::ZeroOrMore),
        UsePurpose::Recognition,
    )
    .requiring(&[Requirement::Barcode]);
    assert_eq!(
        qr.offer(&protected.clone().into(), &caps()).status,
        Unavailable(Reason::Offline)
    );
    let original = protected.restrict(Rep::OriginalImage).unwrap();
    assert_eq!(
        qr.offer(&original.into(), &caps()).status,
        Forbidden(Reason::Representation)
    );
}

#[test]
fn templates_use_referenced_fields_only_and_refuse_partial_image_input() {
    let field = |id, key: &str| ActionParameter {
        id: Uuid::from_u128(id),
        key: key.into(),
        label: key.into(),
        kind: ParameterKind::Text,
        options: vec![],
        default_value: String::new(),
        default_source: None,
    };
    let op = Operation::template(
        reference(1).id(),
        7,
        "{{text}} {{image}} {{param.style}}",
        vec![field(1, "unused"), field(2, "style")],
        None,
    );
    let picture = image(Origin::Import, Availability::Ready)
        .select()
        .with_role(Role::Attachment);
    let input = Selection::new(vec![text().select(), picture.clone()]).unwrap();
    let offer = op.offer(&input, &caps());
    assert_eq!(offer.revision, 7);
    assert_eq!(offer.status, Parameters(vec!["style".into()]));
    assert_eq!(op.preflight(&input, &caps(), &HashMap::new()), offer.status);
    assert_eq!(
        op.preflight(
            &input,
            &caps(),
            &HashMap::from([("style".into(), "short".into())])
        ),
        Ready
    );
    assert_eq!(
        op.preflight(
            &input,
            &caps(),
            &HashMap::from([
                ("style".into(), "short".into()),
                ("unused".into(), "extra".into())
            ])
        ),
        Forbidden(Reason::InvalidParameters)
    );
    let pair = Selection::new(vec![text().select(), picture.clone(), picture]).unwrap();
    assert_eq!(
        op.offer(&pair, &caps()).status,
        Forbidden(Reason::ImageLimit)
    );
    assert_eq!(
        op.offer(
            &pair,
            &Capabilities {
                max_images: Some(2),
                ..caps()
            }
        )
        .status,
        offer.status
    );
    assert_eq!(op.id.key(), "template.00000000-0000-0000-0000-0000000000AB");
    assert_ne!(script().id.key(), op.id.key());
}

#[test]
fn conditional_templates_bind_only_the_selected_representation() {
    let translate = Operation::template(reference(1).id(), 1, "{{ text or image }}", vec![], None);
    let only_text = Capabilities {
        max_images: Some(0),
        ..caps()
    };
    let picture = image(Origin::Import, Availability::Ready).select();
    let mixed = Selection::new(vec![text().select(), picture.clone()]).unwrap();
    let plans = translate.plans(&mixed, &only_text).unwrap();
    assert_eq!(plans[0].uses.len(), 1);
    assert_eq!(plans[0].uses[0].representation, Rep::PlainText);
    let picture = Selection::from(picture.with_ocr("abc", None).unwrap());
    assert_eq!(
        translate.offer(&picture, &only_text).status,
        Forbidden(Reason::ImageLimit)
    );
    let plans = translate.plans(&picture, &caps()).unwrap();
    assert_eq!(plans[0].uses[0].representation, Rep::RenderedImage);

    let mode = ActionParameter {
        id: Uuid::from_u128(42),
        label: "Mode".into(),
        key: "mode".into(),
        kind: ParameterKind::Choice,
        options: vec!["image".into(), "ocr".into()],
        default_value: "image".into(),
        default_source: None,
    };
    let op = Operation::template(
        reference(1).id(),
        1,
        "{% if text %}{{ text }}{% elif param.mode == 'ocr' %}{{ ocr }}{% else %}{{ image }}{% endif %}",
        vec![mode],
        None,
    );
    assert_eq!(op.parameters().len(), 1);
    let offer = op.offer(&picture, &only_text);
    assert_eq!(offer.status, Parameters(vec!["mode".to_string()]));
    assert!(offer.plans.is_empty());
    assert_eq!(
        op.preflight(&picture, &only_text, &HashMap::new()),
        Forbidden(Reason::ImageLimit)
    );
    for limits in [
        Capabilities {
            automatic: true,
            ..only_text
        },
        Capabilities {
            ai: false,
            ..only_text
        },
        Capabilities {
            library: false,
            ..only_text
        },
        Capabilities {
            max_images: None,
            ..only_text
        },
    ] {
        assert!(!matches!(
            op.offer(&picture, &limits).status,
            Parameters(_) | Ready
        ));
    }
    let ocr = HashMap::from([("mode".into(), "ocr".into())]);
    assert_eq!(op.preflight(&picture, &only_text, &ocr), Ready);
    let plans = op.plans_with_arguments(&picture, &only_text, &ocr).unwrap();
    assert_eq!(plans[0].uses.len(), 1);
    assert_eq!(plans[0].uses[0].representation, Rep::OcrText);
    assert!(plans[0].uses[0].ocr_revision.is_some());
}

#[test]
fn inactive_clipboard_and_lookalike_tokens_do_not_require_permission() {
    let op = Operation::template(
        reference(1).id(),
        1,
        "{% if text %}{{ text }}{% else %}{{ image }} {{ clipboard }}{% endif %}",
        vec![],
        None,
    );
    assert_eq!(op.offer(&Selection::one(text()), &caps()).status, Ready);
    let picture = Selection::one(image(Origin::Import, Availability::Ready));
    assert_eq!(
        op.offer(&picture, &caps()).status,
        Forbidden(Reason::ClipboardRead)
    );
    let literal = Operation::template(
        reference(1).id(),
        1,
        r#"{{ text or "{{clipboard}}" }} {{ image }}"#,
        vec![],
        None,
    );
    assert_eq!(literal.offer(&picture, &caps()).status, Ready);
}

#[test]
fn note_edit_requires_current_writable_base_and_whole_text() {
    let op = Operation::new(
        OperationId::Builtin(Builtin::ToggleTask),
        1,
        Shape::List(Quantity::One, TEXT),
        Outputs::Content(Kind::Text, Quantity::One),
        UsePurpose::Edit,
    )
    .requiring(&[Requirement::WritableNote]);
    let note = |version| {
        Revision::note(
            reference(1),
            Origin::Authored,
            "- [ ] a",
            reference(version),
        )
    };
    assert_eq!(op.offer(&Selection::one(note(1)), &caps()).status, Ready);
    assert_eq!(
        op.offer(&Selection::one(note(2)), &caps()).status,
        Forbidden(Reason::ReadOnly)
    );
    assert_eq!(
        op.offer(&Selection::one(text()), &caps()).status,
        Forbidden(Reason::ReadOnly)
    );
    let fragment = note(1).select().fragment(0..1).unwrap();
    assert_eq!(
        op.offer(&fragment.into(), &caps()).status,
        Forbidden(Reason::Fragment)
    );
}

#[test]
fn quantity_limits_and_output_contracts_are_checked_before_publication() {
    let input = Selection::one(text());
    let qr = Operation::new(
        OperationId::Builtin(Builtin::GenerateQr),
        1,
        Shape::List(Quantity::One, TEXT),
        Outputs::Content(Kind::Image, Quantity::One),
        UsePurpose::Edit,
    )
    .with_limit(2331);
    let long = Revision::text(
        reference(1),
        Origin::Authored,
        Retention::Session,
        "码".repeat(778),
    );
    assert_eq!(
        qr.offer(&Selection::one(long), &caps()).status,
        Forbidden(Reason::TooLarge)
    );
    assert!(qr.accepts_content(&input, [Kind::Image].into_iter()));
    assert!(!qr.accepts_content(&input, [Kind::Text].into_iter()));
    let read = Operation::new(
        OperationId::Builtin(Builtin::ReadQr),
        1,
        Shape::List(Quantity::One, IMAGE),
        Outputs::Content(Kind::Text, Quantity::ZeroOrMore),
        UsePurpose::Recognition,
    )
    .requiring(&[Requirement::Barcode]);
    assert!(read.accepts_content(&input, [].into_iter()));
    assert!(read.accepts_content(&input, [Kind::Text, Kind::Text].into_iter()));
    let merge = Operation::new(
        OperationId::Builtin(Builtin::MergeText),
        1,
        Shape::List(Quantity::AtLeast(2), TEXT),
        Outputs::Content(Kind::Text, Quantity::One),
        UsePurpose::Transform,
    );
    assert_eq!(
        merge.offer(&Selection::one(text()), &caps()).status,
        Forbidden(Reason::Quantity)
    );
    let repeated = Selection::new(vec![text().select(), text().select()]).unwrap();
    assert_eq!(merge.offer(&repeated, &caps()).status, Ready);
    let copy = Operation::delivery(Delivery::Copy);
    assert!(copy.valid());
    assert!(!copy.accepts_content(&input, [].into_iter()));
    let mut mismatch = copy.clone();
    mismatch.outputs = Outputs::Delivery(Delivery::Paste);
    assert!(!mismatch.valid());
    let capture = Operation::new(
        OperationId::Builtin(Builtin::ConfirmCapture),
        1,
        Shape::List(Quantity::One, IMAGE),
        Outputs::Content(Kind::Image, Quantity::One),
        UsePurpose::Edit,
    );
    assert!(capture.accepts_content(&input, [Kind::Image].into_iter()));
    for operation in [Delivery::Copy, Delivery::Pin] {
        let mut mismatch = capture.clone();
        mismatch.outputs = Outputs::Delivery(operation);
        assert!(!mismatch.valid());
    }
}

#[test]
fn ai_send_requires_durable_admission_and_ocr_bound_to_the_primary_image() {
    let op = Operation::template(reference(1).id(), 1, "{{ocr}}", vec![], None);
    let picture = Selection::from(
        image(Origin::Operation, Availability::Ready)
            .select()
            .with_ocr("abc", None)
            .unwrap(),
    );
    let ready = Capabilities {
        max_images: Some(0),
        ..caps()
    };
    assert_eq!(op.offer(&picture, &ready).status, Ready);
    let offline = Selection::from(
        image(Origin::Import, Availability::Offline)
            .select()
            .with_ocr("abc", None)
            .unwrap(),
    );
    assert_eq!(op.offer(&offline, &ready).status, Ready);
    let image_and_text =
        Operation::template(reference(1).id(), 2, "{{ocr}} {{image}}", vec![], None);
    assert_eq!(
        image_and_text.offer(&offline, &ready).status,
        Unavailable(Reason::Offline)
    );
    assert_eq!(
        op.offer(
            &picture,
            &Capabilities {
                library: false,
                ..ready
            }
        )
        .status,
        Unavailable(Reason::Library)
    );
    assert_eq!(
        op.offer(
            &Selection::one(image(Origin::Import, Availability::Ready)),
            &ready
        )
        .status,
        Unavailable(Reason::Ocr)
    );
    assert_eq!(
        op.offer(&Selection::one(text()), &ready).status,
        Unavailable(Reason::Ocr)
    );
    let automatic = Capabilities {
        automatic: true,
        ..ready
    };
    assert_eq!(
        op.offer(&picture, &automatic).status,
        Forbidden(Reason::ExplicitInvocation)
    );
    let send = Operation::template(reference(1).id(), 1, "{{image}}", vec![], None);
    let original = Asset {
        availability: Availability::Ready,
        digest: "22".repeat(32),
        bytes: None,
    };
    let selected = Revision::editable_image(
        reference(2),
        Origin::Import,
        Retention::Session,
        original.clone(),
        original,
    )
    .select()
    .restrict(Rep::OriginalImage)
    .unwrap();
    assert_eq!(
        send.offer(&selected.into(), &caps()).status,
        Forbidden(Reason::Representation)
    );
}

#[test]
fn stale_disabled_and_invalid_catalog_entries_cannot_be_run() {
    for op in [
        Operation::script(Uuid::nil(), 1, vec![]),
        Operation::template(Uuid::nil(), 1, "{{text}}", vec![], None),
        Operation::script(reference(1).id(), 0, vec![]),
    ] {
        assert_eq!(
            op.preflight(&Selection::one(text()), &caps(), &HashMap::new()),
            Forbidden(Reason::InvalidDefinition)
        );
    }
    assert_eq!(
        script()
            .with_enabled(false)
            .offer(&Selection::one(text()), &caps())
            .status,
        Forbidden(Reason::Disabled)
    );
}

#[test]
fn registration_and_output_arity_are_validated() {
    assert!(Operation::text_transform("script.x", 1, Quantity::One).is_none());
    assert!(Operation::text_transform("ok", 0, Quantity::One).is_none());
    let input = Selection::one(text());
    let lines = Operation::text_transform("lines", 1, Quantity::ZeroOrMore).unwrap();
    assert!(lines.accepts_content(&input, [].into_iter()));
    assert!(lines.accepts_content(&input, [Kind::Text, Kind::Text].into_iter()));
    assert!(!lines.accepts_content(&input, [Kind::Text, Kind::Image].into_iter()));
    let export = Operation::delivery(Delivery::Export);
    assert!(export.valid());
    assert!(!export.accepts_content(&input, [Kind::Text].into_iter()));
    let save = Operation::new(
        OperationId::Builtin(Builtin::SaveSelected),
        1,
        Shape::List(Quantity::AtLeast(1), &[Rep::PlainText, Rep::RenderedImage]),
        Outputs::SavedSelection,
        UsePurpose::Save,
    );
    let group = Selection::new(vec![
        text().select(),
        image(Origin::Screenshot, Availability::Ready).select(),
    ])
    .unwrap();
    assert!(save.accepts_content(&group, [Kind::Text, Kind::Image].into_iter()));
    assert!(!save.accepts_content(&group, [Kind::Image, Kind::Text].into_iter()));
    assert!(!save.accepts_content(&group, [Kind::Text].into_iter()));
    assert!(!export.accepts_content(&input, [].into_iter()));
}

#[test]
fn persistent_compute_cannot_be_submitted_after_library_permission_is_revoked() {
    let input = Selection::one(Revision::text(
        reference(1),
        Origin::Import,
        Retention::Library,
        "alpha",
    ));
    for op in [
        Operation::text_transform("trim", 1, Quantity::One).unwrap(),
        script(),
    ] {
        assert_eq!(op.offer(&input, &caps()).status, Ready);
        let disabled = Capabilities {
            library: false,
            ..caps()
        };
        assert_eq!(
            op.preflight(&input, &disabled, &HashMap::new()),
            Unavailable(Reason::Library)
        );
        assert_eq!(op.offer(&Selection::one(text()), &disabled).status, Ready);
    }
}

#[test]
fn empty_text_can_continue_processing_but_cannot_be_written_to_the_clipboard() {
    let caps = Capabilities {
        clipboard_write: true,
        ..caps()
    };
    let copy = Operation::delivery(Delivery::Copy);
    for (body, expected) in [("", Forbidden(Reason::Empty)), (" ", Ready)] {
        let input = Selection::one(Revision::text(
            reference(1),
            Origin::Operation,
            Retention::Session,
            body,
        ));
        assert_eq!(copy.offer(&input, &caps).status, expected);
        assert_eq!(script().offer(&input, &caps).status, Ready);
    }
}

#[test]
fn plans_preserve_repeated_members_and_both_uses_of_one_protected_image() {
    let picture = |body: &str, seal: &[u8]| {
        Selection::from(
            image(Origin::Screenshot, Availability::Ready)
                .select()
                .with_ocr(body, Some(seal))
                .unwrap(),
        )
    };
    let op = Operation::template(reference(1).id(), 1, "{{image}} {{ocr}}", Vec::new(), None);
    let plan = |s: &Selection| op.plans(s, &caps()).unwrap().remove(0);
    let first = plan(&picture("甲", b"a"));
    assert_eq!(
        first
            .uses
            .iter()
            .map(|slot| (slot.position, slot.representation))
            .collect::<Vec<_>>(),
        [(0, Rep::RenderedImage), (0, Rep::OcrText)]
    );
    assert!(first.uses[1].ocr_revision.is_some());
    assert_ne!(first, plan(&picture("乙", b"a")));
    assert_ne!(first, plan(&picture("甲", b"b")));
    let pair = picture("甲", b"a");
    let pair = Selection::new(vec![pair.single().unwrap().clone(); 2]).unwrap();
    assert_ne!(op.offer(&pair, &caps()).status, Ready);
}

#[test]
fn original_paste_and_plain_script_are_distinct_candidates_for_one_selection() {
    use crate::content::Occurrence;
    let source = Revision::rich_text(
        Occurrence {
            id: Uuid::from_u128(10),
            reference: reference(1),
            timestamp_ms: 4,
            app: None,
            url: None,
        },
        Origin::Clipboard,
        Retention::Session,
        "a答案",
        b"formatted".as_slice().into(),
    )
    .unwrap()
    .select();
    let caps = Capabilities {
        paste_target: true,
        ..caps()
    };
    let paste = Operation::delivery(Delivery::Paste);
    let first =
        |op: &Operation, s: &Selection| op.plans(s, &caps).unwrap()[0].uses[0].representation;
    let both = Selection::from(source.clone());
    assert_eq!(first(&paste, &both), Rep::RichText);
    let plain_target = Capabilities {
        plain_text_only: true,
        ..caps
    };
    assert_eq!(
        paste.plans(&both, &plain_target).unwrap()[0].uses[0].representation,
        Rep::PlainText
    );
    let explicit = Selection::from(source.clone().restrict(Rep::RichText).unwrap());
    assert!(paste.plans(&explicit, &plain_target).is_err());
    assert_eq!(first(&script(), &both), Rep::PlainText);
    let fragment = Selection::from(source.clone().fragment(1..4).unwrap());
    assert_eq!(first(&paste, &fragment), Rep::PlainText);
    assert_eq!(fragment.single().unwrap().text(), Some("答"));
    let plain = Selection::from(source.restrict(Rep::PlainText).unwrap());
    assert_eq!(first(&paste, &plain), Rep::PlainText);
    let alternatives = Operation::new(
        OperationId::Native("selectFormat"),
        1,
        Shape::Alternatives(&[
            &[(Role::Primary, Rep::PlainText)],
            &[(Role::Primary, Rep::RichText)],
        ]),
        Outputs::Delivery(Delivery::Paste),
        UsePurpose::Deliver(Delivery::Paste),
    );
    assert_eq!(alternatives.plans(&both, &caps).unwrap().len(), 2);
    assert_eq!(alternatives.plans(&fragment, &caps).unwrap().len(), 1);
}

#[test]
fn mixed_group_refuses_whole_image_request_but_preflights_each_original_position() {
    let pic = image(Origin::Screenshot, Availability::Ready).select();
    let group = Selection::new(vec![pic.clone(), text().select(), pic]).unwrap();
    let caps = Capabilities {
        export_target: true,
        max_images: Some(3),
        ..caps()
    };
    let ai = Operation::template(reference(1).id(), 1, "{{image}}", vec![], None);
    assert_eq!(
        ai.offer(&group, &caps).status,
        Forbidden(Reason::TemplateInput)
    );
    let op = Operation::new(
        OperationId::Native("export"),
        1,
        Shape::List(Quantity::One, IMAGE),
        Outputs::Delivery(Delivery::Export),
        UsePurpose::Deliver(Delivery::Export),
    );
    let each = op.preflight_each(&group, &caps).unwrap();
    assert_eq!(each[0].plans[0].uses[0].position, 0);
    assert_eq!(each[1].status, Forbidden(Reason::Representation));
    assert_eq!(each[2].plans[0].uses[0].position, 2);
    assert_eq!(
        Operation::delivery(Delivery::Copy).outputs(),
        Outputs::Delivery(Delivery::Copy)
    );
}

#[test]
fn only_an_explicit_ocr_selection_can_be_treated_as_script_text() {
    let picture = image(Origin::Screenshot, Availability::Ready)
        .select()
        .with_ocr("OCR双语", None)
        .unwrap();
    assert_eq!(
        script().offer(&picture.clone().into(), &caps()).status,
        Forbidden(Reason::Representation)
    );
    let selected = picture
        .restrict(Rep::OcrText)
        .unwrap()
        .fragment(3..9)
        .unwrap();
    assert_eq!(selected.text(), Some("双语"));
    let revision = selected.ocr_revision().unwrap();
    let offer = script().offer(&selected.into(), &caps());
    assert_eq!(offer.status, Ready);
    let slot = offer.plans[0].uses[0];
    assert_eq!(slot.representation, Rep::OcrText);
    assert_eq!(slot.ocr_revision, Some(revision));
}

#[test]
fn delivery_uses_ocr_only_when_the_user_selected_that_text() {
    let source = image(Origin::Screenshot, Availability::Ready)
        .select()
        .with_ocr("识别结果", Some(b"a"))
        .unwrap();
    let picture = Selection::from(source.clone());
    let text = Selection::from(source.restrict(Rep::OcrText).unwrap());
    let caps = Capabilities {
        pin: true,
        clipboard_write: true,
        export_target: true,
        ..caps()
    };
    for kind in [Delivery::Copy, Delivery::Pin, Delivery::Export] {
        let op = Operation::delivery(kind);
        assert_eq!(
            op.plans(&picture, &caps).unwrap()[0].uses[0].representation,
            Rep::RenderedImage
        );
        assert_eq!(
            op.plans(&text, &caps).unwrap()[0].uses[0].representation,
            Rep::OcrText
        );
    }
}

#[test]
fn approved_ocr_range_is_the_only_field_considered_by_each_matcher() {
    use crate::content::Occurrence;
    let original = image(Origin::Import, Availability::Offline)
        .select()
        .with_event(Occurrence {
            id: Uuid::from_u128(123),
            reference: reference(2),
            timestamp_ms: 1,
            app: Some("hidden".into()),
            url: Some("https://example.invalid".into()),
        })
        .unwrap()
        .with_member(3)
        .unwrap()
        .with_ocr("前甲乙　后", Some(b"protection"))
        .unwrap();
    let ocr = original.clone().restrict(Rep::OcrText).unwrap();
    let child = ocr.clone().fragment(3..9).unwrap().fragment(3..6).unwrap();
    assert_eq!(child.event(), original.event());
    assert_eq!(child.member(), Some(3));
    assert!(child.matches_occurrence(original.occurrence().unwrap()));
    assert_eq!(child.occurrence().unwrap().app, None);
    assert_eq!(child.occurrence().unwrap().url, None);
    assert_eq!(child.text(), Some("乙"));
    assert_eq!(child.ocr(), Some("乙"));
    assert!(child.asset().is_none());
    assert_eq!(child.range(), Some(6..9));
    assert!(child.matches_ocr(&"aa".repeat(32), Some(b"protection")));
    assert!(!child.matches_ocr(&"aa".repeat(32), None));
    assert!(child.clone().fragment(0..4).is_err());
    let blank = Selection::from(ocr.fragment(9..12).unwrap());
    let selected = Selection::from(child);
    for body in ["{{text}}", "{{ocr}}", "{{text}} {{ocr}}"] {
        let op = Operation::template(reference(1).id(), 1, body, vec![], None);
        assert_eq!(op.offer(&selected, &caps()).status, Ready);
        assert!(op.plans(&blank, &caps()).is_err());
    }
    for body in ["{{ocr}} {{app}}", "{{ocr}} {{url}}", "{{image}}"] {
        let op = Operation::template(reference(1).id(), 1, body, vec![], None);
        assert!(op.plans(&selected, &caps()).is_err());
    }
    for shape in [
        Shape::List(Quantity::One, &[Rep::OcrText]),
        Shape::Ordered(&[(Role::Primary, Rep::OcrText)]),
        Shape::Alternatives(&[&[(Role::Primary, Rep::OcrText)]]),
    ] {
        let op = Operation::new(
            OperationId::Native("read"),
            1,
            shape,
            Outputs::Content(Kind::Text, Quantity::One),
            UsePurpose::Transform,
        );
        assert!(
            op.plans(&Selection::from(original.clone()), &caps())
                .is_err()
        );
        assert_eq!(op.offer(&selected, &caps()).status, Ready);
    }
}
