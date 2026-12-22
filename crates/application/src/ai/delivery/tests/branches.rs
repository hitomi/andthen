use super::*;
use crate::content::{Origin, Representation};

fn template() -> Value {
    json!({
        "id": Uuid::from_u128(10),
        "name": "Mixed inputs",
        "pinned": false,
        "body": concat!(
            "{% if text %}{{ text }}",
            "{% elif param.mode == 'ocr' %}{{ ocr }}",
            "{% elif param.mode == 'clipboard' %}{{ clipboard }}",
            "{% else %}before{{ image }}after{% endif %}"
        ),
        "parameters": [{
            "id": Uuid::from_u128(11), "key": "mode", "label": "Mode",
            "kind": "choice", "options": ["image", "ocr", "clipboard"],
            "defaultValue": "image"
        }]
    })
}

fn request() -> Input {
    Input {
        template: template(),
        ..input()
    }
}

fn attached() -> Material {
    Material {
        title: "Private image".into(),
        inline: true,
        fields: Default::default(),
        link: Default::default(),
        id: None,
        attachment: Some(Attachment::Native(0)),
    }
}

#[test]
fn installed_template_resolves_target_language_before_choosing_its_source() {
    let mut prompt = template();
    prompt["parameters"][0] = json!({
        "id": Uuid::from_u128(12), "key": "language", "label": "Language",
        "kind": "choice", "options": ["English", "日本語"], "defaultValue": "English",
        "defaultSource": "targetLanguage"
    });
    prompt["body"] = json!(
        "{% if param.language == '简体中文' %}{{ param.language }} {{ text }}{% else %}{{ clipboard }}{% endif %}"
    );
    let f = Fixture::configured("http://127.0.0.1:1/v1", None, std::slice::from_ref(&prompt));
    let mut req = input();
    req.template = prompt;
    req.text = Some("source".into());
    req.selection = Some(
        DesktopWorkspace::application()
            .unwrap()
            .tasks
            .temporary("source", Origin::Selection),
    );
    let plan = f
        .chat
        .admit(&f.book, req, false, || panic!())
        .unwrap()
        .unwrap();
    assert_eq!(plan.turn.prompt.before, "简体中文 source");
    assert!(plan.turn.inputs.is_some());
    assert_ne!(plan.turn.definition, 0);
}

#[test]
fn text_over_images_binds_only_text_and_never_expands_the_users_template_syntax() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut f = Fixture::configured("http://127.0.0.1:1/v1", Some(&address), &[template()]);
    let original = "  {{image}} {{ clipboard }}  ";
    let mut req = request();
    req.model = Some(Uuid::from_u128(5));
    req.text = Some(original.into());
    req.selection = Some(
        DesktopWorkspace::application()
            .unwrap()
            .tasks
            .temporary(original, Origin::Selection),
    );
    req.app = Some("Text source".into());
    req.apps = vec!["Image source".into()];
    req.images = vec![attached(), attached()];
    req.ocr = Some(original.into());
    let plan = f
        .chat
        .admit(&f.book, req, false, || panic!())
        .unwrap()
        .unwrap();
    let item = plan.turn.inputs.as_ref().unwrap().single().unwrap();
    assert_eq!(item.representation(), Representation::PlainText);
    assert_eq!(plan.turn.sources, ["Text source"]);
    assert!(plan.turn.prompt.images.is_empty());
    let server = serve(listener, 1, false);
    let id = f.submit(plan);
    f.drain(id);
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0]["messages"][0]["content"], original);
    assert_eq!(bodies[0]["model"], "text-only");
}

#[test]
fn selecting_ocr_rechecks_its_source_and_sends_no_image_even_on_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut f = Fixture::configured("http://127.0.0.1:1/v1", Some(&address), &[template()]);
    let value = "OCR: {{image}}";
    let (source, digest, seal) = image_source(&f.io.store, Some(value));
    let mut req = request();
    req.model = Some(Uuid::from_u128(5));
    req.source = source.clone();
    req.arguments.insert("mode".into(), "ocr".into());
    req.images = vec![Material {
        inline: false,
        link: source,
        id: Some(digest),
        attachment: Some(Attachment::Stored(Some(seal))),
        ..attached()
    }];
    let mut stale = request();
    stale.arguments.clone_from(&req.arguments);
    stale.images.clone_from(&req.images);
    stale.source.clone_from(&req.source);
    stale.ocr = Some("different text".into());
    assert!(f.chat.admit(&f.book, stale, false, || panic!()).is_err());
    req.ocr = Some(value.into());
    let plan = f
        .chat
        .admit(&f.book, req, false, || panic!())
        .unwrap()
        .unwrap();
    let item = plan.turn.inputs.as_ref().unwrap().single().unwrap();
    assert_eq!(item.representation(), Representation::OcrText);
    assert!(plan.turn.prompt.images.is_empty());
    let server = serve_twice(listener);
    let first = f.submit(plan);
    f.drain(first);
    f.reopen();
    let mut replay = request();
    replay.retry = Some(Uuid::from_bytes(first.bytes));
    replay.images.push(attached());
    replay.arguments.insert("mode".into(), "clipboard".into());
    let next = f
        .chat
        .admit(&f.book, replay, false, || panic!())
        .unwrap()
        .unwrap();
    assert!(next.guard.is_none());
    let id = f.submit(next);
    f.drain(id);
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0]["messages"][0]["content"], value);
    assert_eq!(bodies[0], bodies[1]);
}

#[test]
fn only_an_explicit_image_branch_uses_the_models_image_budget_and_ordered_attachment() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut f = Fixture::configured(&address, Some("http://127.0.0.1:1/v1"), &[template()]);
    let image = || Input {
        text: Some(" \t ".into()),
        images: vec![attached()],
        ..request()
    };
    let mut unsupported = image();
    unsupported.model = Some(Uuid::from_u128(5));
    let error = f
        .chat
        .admit(&f.book, unsupported, false, || panic!())
        .err()
        .unwrap();
    assert!(error.contains("不支持图片"), "{error}");
    for ocr in [None, Some("  ".into())] {
        let mut unavailable = image();
        unavailable.ocr = ocr;
        unavailable.arguments.insert("mode".into(), "ocr".into());
        let error = f
            .chat
            .admit(&f.book, unavailable, false, || panic!())
            .err()
            .unwrap();
        assert!(error.contains("识别文字"), "{error}");
    }
    let plan = f
        .chat
        .admit(&f.book, image(), false, || panic!())
        .unwrap()
        .unwrap();
    let server = serve(listener, 1, false);
    let id = f.submit(plan);
    f.drain(id);
    let bodies = server.join().unwrap();
    let parts = bodies[0]["messages"][0]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0]["text"], "before");
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[2]["text"], "after");
}

#[test]
fn defaults_and_image_conditions_do_not_read_the_clipboard_or_attach_the_image() {
    let f = Fixture::configured("http://127.0.0.1:1/v1", None, &[template()]);
    for (text, expected) in [(None, "{{clipboard}}"), (Some("字段值"), "字段值")] {
        let mut req = input();
        req.template["body"] = json!(
            r#"{% if image %}{{ text or "{{clipboard}}" }}{% else %}{{ clipboard }}{% endif %}"#
        );
        req.images.push(attached());
        req.apps.push("Not used".into());
        if let Some(text) = text {
            req.fields.insert("text".into(), text.into());
        }
        let plan = f
            .chat
            .admit(&f.book, req, false, || panic!())
            .unwrap()
            .unwrap();
        assert_eq!(plan.turn.prompt.before, expected);
        assert!(plan.turn.prompt.images.is_empty());
        assert!(plan.turn.sources.is_empty());
    }
    let clipboard = || {
        let mut req = request();
        req.arguments.insert("mode".into(), "clipboard".into());
        req
    };
    assert!(
        f.chat
            .admit(&f.book, clipboard(), true, || panic!())
            .unwrap()
            .is_none()
    );
    let plan = f
        .chat
        .admit(&f.book, clipboard(), false, clip)
        .unwrap()
        .unwrap();
    assert_eq!(plan.turn.prompt.before, "内容");
    assert_eq!(plan.turn.sources, ["源"]);
}
