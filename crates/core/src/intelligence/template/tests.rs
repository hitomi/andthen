use super::*;
fn preview(body: &str) -> crate::operation::Operation {
    crate::operation::Operation::template(uuid::Uuid::from_u128(1), 1, body, vec![], None)
}

fn values(entries: &[(&str, &str)]) -> Values {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn mode() -> ActionParameter {
    ActionParameter {
        id: uuid::Uuid::nil(),
        key: "mode".into(),
        label: "Mode".into(),
        kind: crate::ParameterKind::Choice,
        options: vec!["ocr".into(), "pixels".into()],
        default_value: "ocr".into(),
        default_source: None,
    }
}

#[test]
fn fallback_tracks_exact_output_fields_and_retains_image_position() {
    let body = "翻译 {{ text or image }}！\n";
    let usage = template_usage(body, &[], true, 2, false, &Values::new()).unwrap();
    assert!(usage.contains("text"));
    assert!(!usage.contains("image"));
    assert!(usage.allowed(true, 2, None));
    assert!(template_tip(body, &[]));
    assert_eq!(template_image_field(body, &[]), Some(false));
    for (text, images) in [(true, 0), (false, 1), (true, 1)] {
        assert!(preview(body).preview_fields(text, images, false));
    }
    let text = "  {{ image }}{% if text %}<&>\0  ";
    let output = expand(body, &[], values(&[("text", text)]), Values::new(), 2).unwrap();
    assert_eq!(output.before, format!("翻译 {text}！\n"));
    assert!(!output.images);
    let output = expand(body, &[], values(&[("text", " \n ")]), Values::new(), 2).unwrap();
    assert_eq!(output.before, "翻译 ");
    assert_eq!(output.after, "！\n");
    assert!(output.images);
    let none = template_usage(body, &[], false, 0, false, &Values::new()).unwrap();
    assert!(none.contains("image"));
    assert_eq!(
        expand(body, &[], values(&[("image", "spoof")]), Values::new(), 0).unwrap_err(),
        ("missing", "image".into())
    );
}

#[test]
fn ocr_and_defaults_are_text_only_and_never_reparsed() {
    let body = "{{ text or ocr }}";
    assert!(!template_allowed(body, &[], false, 1, None));
    assert!(template_allowed(body, &[], false, 1, Some(true)));
    assert!(!template_allowed(body, &[], false, 2, Some(true)));
    assert!(!preview(body).preview_fields(false, 1, false));
    assert_eq!(
        expand(body, &[], values(&[("ocr", " ")]), Values::new(), 1).unwrap_err(),
        ("missing", "ocr".into())
    );
    let output = expand(body, &[], values(&[("ocr", "{{image}}")]), Values::new(), 1).unwrap();
    assert_eq!(output.before, "{{image}}");
    assert!(!output.images);
    let default = r#"{{ text or "示例 \"{{image}}\"" }}"#;
    let output = expand(default, &[], Values::new(), Values::new(), 1).unwrap();
    assert_eq!(output.before, "示例 \"{{image}}\"");
    assert!(!output.images);
    assert!(!template_references(default, "image"));
    assert!(preview(default).preview_fields(false, 1, false));
}

#[test]
fn conditions_validate_all_branches_but_only_render_selected_fields() {
    let body = r#"{% if text %}{{text}}{% elif image and param.mode == "ocr" %}{{ocr}}{% elif image %}{{image}}{% else %}{{clipboard}}{% endif %}"#;
    let fields = [mode()];
    let usage = template_usage(body, &fields, false, 1, true, &Values::new()).unwrap();
    assert!(usage.contains("ocr"));
    assert!(!usage.contains("image") && !usage.contains("clipboard"));
    assert!(template_references(body, "param.mode"));
    assert!(template_references(body, "clipboard"));
    assert_eq!(template_image_field(body, &fields), Some(false));
    assert!(template_tip(body, &fields));
    let args = values(&[("mode", "pixels")]);
    let usage = template_usage(body, &fields, false, 1, true, &args).unwrap();
    assert!(usage.contains("image") && !usage.contains("ocr"));
    let output = expand(body, &fields, Values::new(), args, 1).unwrap();
    assert!(output.images);
    assert_eq!(output.before, "");
    assert_eq!(
        expand(body, &fields, Values::new(), Values::new(), 1)
            .unwrap_err()
            .0,
        "parameter"
    );
    let body =
        r#"{% if not text or param.mode != "pixels" %}{{param.mode}}{% else %}{{app}}{% endif %}"#;
    let output = expand(
        body,
        &fields,
        Values::new(),
        values(&[("mode", "{{image}}")]),
        0,
    )
    .unwrap();
    assert_eq!(output.before, "{{image}}");
    assert!(!output.images);
}

#[test]
fn placeholder_does_not_participate_in_fallback_or_conditions() {
    let preview = template_preview_with_inputs(
        r#"{{ text or "default" }} {{ text }} {% if image %}sent{% endif %}{{ image }}"#,
        &[],
        values(&[("text", "[Text]")]),
        Values::new(),
        "[Image]",
        (false, 0, false),
    )
    .unwrap();
    assert_eq!(preview, "default [Text] [Image]");
}

#[test]
fn rejects_unsafe_or_invalid_templates_before_accessing_values() {
    for (src, code) in [
        ("literal", "empty"),
        ("{{text", "braces"),
        ("{{ text }}}", "braces"),
        ("{{text or typo}}", "unknown"),
        (
            "{% if text %}ok{% else %}{{param.typo}}{% endif %}",
            "unknown",
        ),
        ("{% if clipboard %}{{text}}{% endif %}", "invalid"),
        ("{% if app %}{{app}}{% endif %}", "invalid"),
        ("{{ text or clipboard }}", "invalid"),
        ("{{ text|image }}", "invalid"),
        ("{{ image ~ '!' }}", "invalid"),
        ("{% set unused %}{{image}}{% endset %}", "invalid"),
        ("{% for x in text %}{{x}}{% endfor %}", "invalid"),
        ("{{text or image}}{{image}}", "images"),
        (
            "{% if text %}{{text}}{% else %}{{image}}{{image}}{% endif %}",
            "images",
        ),
    ] {
        assert_eq!(
            template_usage(src, &[], true, 1, false, &Values::new())
                .unwrap_err()
                .0,
            code,
            "{src}"
        );
    }
    assert_eq!(
        template_image_field(
            "{% if text %}a{{image}}{% else %}b{{image}}{% endif %}",
            &[]
        ),
        Some(true)
    );
}

#[test]
fn source_and_total_output_are_bounded_across_the_attachment() {
    let text = "a".repeat(1024 * 1024);
    let source = "{{text}}".repeat(4) + "{{image}}" + &"{{text}}".repeat(5);
    assert!(expand(&source, &[], values(&[("text", &text)]), Values::new(), 1).is_err());
    assert!(template_image_field(&("x".repeat(65536) + "{{text}}"), &[]).is_none());
    assert!(template_image_field(&"{{text}}".repeat(1024), &[]).is_none());
}

#[test]
fn direct_answer_eligibility_uses_the_active_parameter_branch() {
    let src = "{% if param.mode == 'ocr' %}{{ text }}{% else %}{{ text }}{{ image }}{% endif %}";
    assert!(template_tip(src, &[mode()]));
    let usage = template_usage(
        src,
        &[mode()],
        true,
        1,
        true,
        &values(&[("mode", "pixels")]),
    )
    .unwrap();
    assert!(!usage.text_tool());
    assert!(usage.contains("image"));
}

#[test]
fn chained_fallback_stops_at_the_first_present_input() {
    let src = r#"{{ text or ocr or "nothing" }}"#;
    for (inputs, expected) in [
        (values(&[("text", "hello"), ("ocr", "scan")]), "hello"),
        (values(&[("text", "  "), ("ocr", "scan")]), "scan"),
        (Values::new(), "nothing"),
    ] {
        let output = expand(src, &[], inputs, Values::new(), 1).unwrap();
        assert!(!output.images);
        assert_eq!(output.before, expected);
    }
    assert!(template_image_field("{{ text or ocr or clipboard }}", &[]).is_none());
}
