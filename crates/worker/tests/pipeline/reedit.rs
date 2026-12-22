use super::*;
use andthen_application::{
    capture::{
        recognition::search::Exclusions,
        scene::{pointer, route},
    },
    markup, qr,
};
use std::{cell::RefCell, sync::Arc};

fn open(pipeline: &Rc<Tasks>, input: &Selection) -> media::Edit {
    thread_local! {static MOUNT:RefCell<Option<media::Edit>>=const{RefCell::new(None)};}
    pipeline.install_editor(media::EditorPort {
        measure: |_, _, _, _| Default::default(),
        open: |edit| {
            assert!(MOUNT.replace(Some(edit)).is_none());
            true
        },
    });
    let choice = pipeline
        .menu(input)
        .into_iter()
        .find(|choice| choice.offer.id == OperationId::Builtin(Builtin::EditImage))
        .unwrap();
    assert_eq!(choice.offer.status, Status::Ready);
    let watch = pipeline
        .invoke(Uuid::new_v4(), &choice, Default::default())
        .unwrap();
    assert!(matches!(drive(&watch), State::Running));
    MOUNT.take().unwrap()
}

#[test]
fn cropped_composite_alone_reopens_in_the_shared_editor_and_only_visible_ocr_reaches_worker() {
    let root = Library::fresh();
    let key = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        let pixels = qr::Artwork::encode("base", 256).unwrap().into_png();
        let markup=br#"<plist version="1.0"><dict><key>version</key><integer>1</integer><key>marks</key><array/>
        <key>sealedMasks</key><array><array><array><real>0.25</real><real>0.0625</real></array>
        <array><real>0.25</real><real>0.125</real></array></array></array></dict></plist>"#;
        assert!(
            reader
                .temporary_image(
                    pixels.clone(),
                    Some(b"lost seal"[..].into()),
                    Origin::Import
                )
                .is_err()
        );
        let source = reader
            .temporary_image(pixels, Some(markup[..].into()), Origin::Import)
            .unwrap();
        pipeline
            .register_transform(
                Definition::ordered(
                    "safeTop",
                    1,
                    ("裁剪", "Crop"),
                    &[(Role::Primary, Representation::RenderedImage)],
                    &[Kind::Image],
                    |values| {
                        let [Operand::RenderedImage(image)] = values else {
                            return Err(Error::Invalid);
                        };
                        Ok(vec![image.crop(32, 0, 160, 128)?])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        let image = finish(
            pipeline,
            invoke(pipeline, &source, OperationId::Native("safeTop")),
        );
        assert_eq!(image.retention(), Retention::Session);
        let saved = finish(
            pipeline,
            invoke(
                pipeline,
                &image,
                OperationId::Builtin(Builtin::SaveSelected),
            ),
        );
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 1);
        reference(&saved)
    };
    let app = root.open(true);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let page = reader.search(&Query::default(), 10, 0).unwrap();
    let image = reader.resolve(&page.hits[0], None).unwrap();
    assert_eq!(reference(&image), key);
    let frame = reader.rendered(&image).unwrap();
    let regions = markup::recognition_masks(frame.markup.as_deref(), 160, 128).unwrap();
    assert_eq!(regions.len(), 1);
    let mask = regions[0];
    assert_eq!(
        (mask.x, mask.y, mask.width, mask.height),
        (32., 80., 64., 32.)
    );
    let dropped = open(pipeline, &image);
    assert_eq!(dropped.base().dimensions(), (160, 128));
    assert!(!dropped.document().annotated());
    drop(dropped);
    assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 1);
    let edit = open(pipeline, &image);
    let doc = edit.document();
    let tools = markup::PointerLayout::new(doc.clone(), Default::default());
    tools.command("canvas", "padding", "24", 1.);
    assert!(tools.scene.activate_editor());
    let mut area = mask;
    area.x = 0.;
    area.y = 0.;
    area.width = 160.;
    area.height = 128.;
    tools.scene.editor_frame(area);
    assert_eq!(
        tools.command("tool", "矩形", "", 1.5),
        markup::Update::Redraw
    );
    for (phase, x, y) in [
        (pointer::DOWN, 4., 6.),
        (pointer::MOVE_TO, 40., 35.),
        (pointer::UP, 40., 35.),
    ] {
        let mut event = route::Event {
            phase,
            clicks: 1,
            pixels: tools.pixels(),
            ..Default::default()
        };
        event.point.x = x;
        event.point.y = y;
        let metrics = doc.metrics().unwrap();
        tools
            .scene
            .change()
            .route(event, Some((&mut doc.change(), &metrics)), true);
    }
    assert!(doc.annotated());
    tools.command("undo", "", "", 2.);
    assert!(!doc.annotated());
    assert!(!doc.snapshot(false, false).unwrap().masks().is_empty());
    tools.command("redo", "", "", 3.);
    assert!(doc.annotated());
    assert!(!doc.snapshot(false, false).unwrap().masks().is_empty());
    let edited = finish(pipeline, edit.confirm(|_, _| true).unwrap());
    assert_ne!(reference(&edited), key);
    assert_eq!(reader.rendered(&image).unwrap().pixels, frame.pixels);
    let final_frame = reader.rendered(&edited).unwrap();
    assert_ne!(final_frame.pixels, frame.pixels);
    let w = u32::from_be_bytes(final_frame.pixels[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(final_frame.pixels[20..24].try_into().unwrap());
    assert!(w > 160 && h > 128);
    thread_local! {static EXPECTED:RefCell<Option<Arc<[u8]>>>=const{RefCell::new(None)};}
    EXPECTED.replace(Some(final_frame.pixels));
    pipeline.connect(Devices {
        video: None,
        clipboard_layout: andthen_application::input::output::Layout::Mac,
        codes: None,
        copy_intent: || panic!("unexpected clipboard"),
        write: |_, _, _| panic!("unexpected write"),
        recognize: |pixels, protection, done| {
            assert_eq!(EXPECTED.take().unwrap().as_ref(), pixels.as_slice());
            let w = u32::from_be_bytes(pixels[16..20].try_into().unwrap());
            let h = u32::from_be_bytes(pixels[20..24].try_into().unwrap());
            let regions = markup::recognition_masks(protection.as_deref(), w, h).unwrap();
            assert_eq!(regions.len(), 1);
            // Each edge receives 24 pixels. The independent expected
            // region is the pre-edit crop in bottom-left pixel coordinates.
            assert_eq!((w, h), (208, 176));
            let expected = regions[0];
            // The wire representation is normalized. Outward integer rounding can
            // add a pixel per edge, but must never uncover a pixel of the secret.
            for d in [
                56. - expected.x,
                104. - expected.y,
                expected.right() - 120.,
                expected.top() - 136.,
            ] {
                assert!((0.0..=1.0).contains(&d), "edge offset {d}");
            }
            let mut protected = expected;
            protected.x = 56.;
            protected.y = 104.;
            protected.width = 64.;
            protected.height = 32.;
            let exclusions = Exclusions::new((w, h), regions).unwrap();
            protected.x /= f64::from(w);
            protected.y = 1. - protected.top() / f64::from(h);
            protected.width /= f64::from(w);
            protected.height /= f64::from(h);
            let mut public = protected;
            public.x = 0.;
            public.y = 0.;
            public.width = 0.02;
            public.height = 0.02;
            let text = [(protected, "secret"), (public, "visible")]
                .into_iter()
                .filter_map(|(r, s)| exclusions.allows_text(r).then_some(s))
                .collect::<String>();
            done(Ok(text.into()));
            Box::new(|| {})
        },
    });
    let choice = pipeline
        .menu(&edited)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::RecognizeText))
        .unwrap();
    let recognition = pipeline
        .invoke(Uuid::new_v4(), &choice, Default::default())
        .unwrap();
    assert!(matches!(drive(&recognition), State::Running));
    let output = finish(pipeline, recognition);
    let script = register(pipeline, "return 'worker:' + input");
    assert_eq!(
        text(&finish(pipeline, invoke(pipeline, &output, script))),
        "worker:visible"
    );
}
