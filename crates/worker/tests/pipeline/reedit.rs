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
        let markup = MASK;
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
        register_crop(pipeline);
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

const MASK: &[u8] =
    br#"<plist version="1.0"><dict><key>version</key><integer>1</integer><key>marks</key><array/>
        <key>sealedMasks</key><array><array><array><real>0.25</real><real>0.0625</real></array>
        <array><real>0.25</real><real>0.125</real></array></array></array></dict></plist>"#;

fn register_crop(pipeline: &Tasks) {
    pipeline
        .register_transform(
            Definition::ordered(
                "safeTop",
                1,
                ("裁剪", "Crop"),
                &[(Role::Primary, Representation::RenderedImage)],
                &[Kind::Image],
                |values, _| {
                    let image = values[0].image()?;
                    Ok(vec![image.crop(32, 0, 160, 128)?])
                },
            )
            .unwrap(),
        )
        .unwrap();
}

#[test]
fn crop_by_text_preserves_both_parents_but_independent_crop_only_uses_the_picture() {
    let root = Library::fresh();
    let (instruction, picture, outputs) = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        pipeline
            .register_transform(
                Definition::ordered(
                    "cropByOffset",
                    1,
                    ("按偏移裁剪", "Crop by offset"),
                    &[
                        (Role::Primary, Representation::PlainText),
                        (Role::Attachment, Representation::RenderedImage),
                    ],
                    &[Kind::Image; 3],
                    |inputs, _| {
                        let x = inputs[0].text()?.parse().map_err(|_| Error::Invalid)?;
                        let image = inputs[1].image()?;
                        let crop = Transform::default().crop(x, 0, 160, 128);
                        Ok(vec![
                            image.transform_with_inputs(crop)?,
                            image.crop(32, 0, 160, 128)?,
                            image.transform_with_inputs(crop.grayscale())?,
                        ])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        let reader = pipeline.reader().unwrap();
        let offset = reader
            .import_utf8(Intent::Confirm, allowed(), || Ok(b"16".to_vec()), allowed)
            .unwrap();
        let image = reader
            .begin(Origin::Import, Intent::Confirm, allowed())
            .unwrap()
            .image(
                allowed(),
                qr::Artwork::encode("base", 256).unwrap().into_png(),
                Some(MASK.into()),
            )
            .unwrap();
        let inputs = Selection::new(vec![
            offset.single().unwrap().clone(),
            image.single().unwrap().clone().with_role(Role::Attachment),
        ])
        .unwrap();
        let call = invoke(pipeline, &inputs, OperationId::Native("cropByOffset"));
        let State::Complete(results) = drive(&call) else {
            panic!("crop did not publish")
        };
        let outputs = [0, 1, 2].map(|i| reference(&results.select(&[i]).unwrap()));
        (reference(&offset), reference(&image), outputs)
    };
    let [by_text, independent, gray] = outputs;
    {
        let app = root.open(true);
        let reader = app.tasks.reader().unwrap();
        for (saved, expected_x) in [(by_text, 48.), (independent, 32.), (gray, 48.)] {
            let frame = reader
                .rendered(&reader.select(saved, None, None).unwrap())
                .unwrap();
            let masks = markup::recognition_masks(frame.markup.as_deref(), 160, 128).unwrap();
            assert_eq!(masks.len(), 1);
            assert_eq!((masks[0].x, masks[0].width), (expected_x, 64.));
        }
        let store = app.store().unwrap();
        store
            .read(|db, _| {
                assert_eq!(db.inputs(by_text)?, [instruction, picture]);
                assert_eq!(db.inputs(independent)?, [picture]);
                assert_eq!(db.inputs(gray)?, [instruction, picture]);
                assert_eq!(db.outputs(instruction)?, [by_text, gray]);
                assert_eq!(db.outputs(picture)?, outputs);
                Ok(())
            })
            .unwrap();
        store
            .publish_record(false, |repo| {
                repo.remove(&[instruction.id().to_string().to_ascii_uppercase()])
            })
            .unwrap();
    }
    let app = root.open(true);
    app.store()
        .unwrap()
        .read(|db, _| {
            for (position, output) in outputs.into_iter().enumerate() {
                let inputs = db.input_details(output)?;
                assert_eq!(inputs.len(), 1);
                assert_eq!(inputs[0].reference, picture);
                assert_eq!((inputs[0].position, inputs[0].source_position), (1, 1));
                assert_eq!(inputs[0].output_position, position);
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn screenshot_crops_to_gray_runs_worker_and_reedits_only_the_new_code() {
    let root = Library::fresh();
    let app = root.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let colored =
        image::RgbaImage::from_fn(256, 256, |x, y| image::Rgba([x as u8, y as u8, 173, 255]));
    let mut buf = std::io::Cursor::new(Vec::new());
    colored.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    let source = reader
        .begin(Origin::Screenshot, Intent::Preview, allowed())
        .unwrap()
        .image(allowed(), buf.into_inner().into(), Some(MASK.into()))
        .unwrap();
    register_crop(pipeline);
    let cropped = finish(
        pipeline,
        invoke(pipeline, &source, OperationId::Native("safeTop")),
    );
    let gray = finish(
        pipeline,
        invoke(pipeline, &cropped, OperationId::Native("grayscale")),
    );
    let sample = |item: &Selection| {
        image::load_from_memory(&reader.rendered(item).unwrap().pixels)
            .unwrap()
            .into_rgba8()
    };
    assert_eq!(sample(&cropped).get_pixel(0, 0), colored.get_pixel(32, 0));
    let frame = sample(&gray);
    assert!(frame.pixels().all(|p| p[0] == p[1] && p[1] == p[2]));
    assert_ne!(frame.get_pixel(0, 0), frame.get_pixel(145, 110));
    thread_local! {static EXPECTED_GRAY:RefCell<Option<Arc<[u8]>>>=const{RefCell::new(None)};}
    EXPECTED_GRAY.replace(Some(reader.rendered(&gray).unwrap().pixels));
    pipeline.connect(Devices {
        video: None,
        clipboard_layout: andthen_application::input::output::Layout::Mac,
        codes: None,
        copy_intent: || panic!("unexpected clipboard"),
        write: |_, _, _| panic!("unexpected write"),
        recognize: |pixels, protection, done| {
            assert_eq!(EXPECTED_GRAY.take().unwrap().as_ref(), pixels.as_slice());
            let regions = markup::recognition_masks(protection.as_deref(), 160, 128).unwrap();
            assert_eq!(regions.len(), 1);
            let mask = regions[0];
            assert_eq!(
                (mask.x, mask.y, mask.width, mask.height),
                (32., 80., 64., 32.)
            );
            let exclusions = Exclusions::new((160, 128), regions).unwrap();
            let mut word = mask;
            word.x = 0.25;
            word.y = 0.2;
            word.width = 0.05;
            word.height = 0.05;
            assert!(!exclusions.allows_text(word));
            word.x = 0.8;
            assert!(exclusions.allows_text(word));
            done(Ok("visible".into()));
            Box::new(|| {})
        },
    });
    let command = |input: &Selection, op| {
        let choice = pipeline
            .menu(input)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(op))
            .unwrap();
        let mut values = std::collections::HashMap::new();
        if op == Builtin::GenerateQr {
            values.insert("size".into(), "512".into());
        }
        assert_eq!(pipeline.preflight_choice(&choice, &values), Status::Ready);
        pipeline.invoke(Uuid::new_v4(), &choice, values).unwrap()
    };
    let ocr = command(&gray, Builtin::RecognizeText);
    assert!(matches!(drive(&ocr), State::Running));
    let recognized = finish(pipeline, ocr);
    let script = register(pipeline, "return 'worker:' + input");
    let result = finish(pipeline, invoke(pipeline, &recognized, script));
    assert_eq!(text(&result), "worker:visible");
    let code = finish(pipeline, command(&result, Builtin::GenerateQr));
    let expected = qr::Artwork::encode("worker:visible", 512)
        .unwrap()
        .into_png();
    let edit = open(pipeline, &code);
    assert_eq!(
        edit.base(),
        &image::load_from_memory(&expected).unwrap().into_rgba8()
    );
    let doc = edit.document();
    assert!(!doc.annotated());
    assert!(doc.snapshot(false, false).unwrap().masks().is_empty());
    let tools = markup::PointerLayout::new(doc.clone(), Default::default());
    tools.command("canvas", "padding", "24", 1.);
    let edited = finish(pipeline, edit.confirm(|_, _| true).unwrap());
    assert_eq!(sample(&edited).dimensions(), (560, 560));
    for item in [
        &source,
        &cropped,
        &gray,
        &recognized,
        &result,
        &code,
        &edited,
    ] {
        assert_eq!(item.retention(), Retention::Session);
    }
    assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 0);
}
