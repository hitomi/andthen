use super::*;
use crate::{
    images::publication::Render,
    input::archive,
    library::new_record_id,
    workspace::{Application, jobs},
};
use andthen_core::Rect;
use std::{cell::RefCell, fs, io::Cursor};

fn isolated(test: impl FnOnce(Application)) {
    let root = std::env::temp_dir().join(format!("andthen-slots-{}", Uuid::new_v4()));
    let app = Application::new(Live::open(&root, false, 1 << 27).unwrap());
    test(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn one_protected_render_and_its_ocr_are_checked_separately_for_one_attachment() {
    isolated(|app| {
        let tasks = &app.tasks;
        let store = app.store().unwrap();
        let reader = tasks.reader().unwrap();
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(64, 32)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let pixels = png.into_inner();
        let seal = archive::encode_seal(&[Rect::new(0.25, 0.25, 0.5, 0.5)]).unwrap();
        let mut render = Render::import(
            new_record_id(),
            "test".into(),
            "64 × 32 px".into(),
            &pixels,
            b"thumbnail",
        );
        render.markup = Some(&seal);
        let publication = render.publish(&store).unwrap();
        let reference = publication.selection().single().unwrap().reference();
        let record = publication.record;
        let recognize = |body: &[u8], text: &str| {
            let mut doc: serde_json::Value = serde_json::from_slice(body).unwrap();
            doc["ocr"] = text.into();
            let updated = serde_json::to_vec(&doc).unwrap();
            store
                .publish_record(false, |repo| {
                    repo.write_recognition(&record.id, body, Some(&seal), &updated)
                })
                .unwrap();
            updated
        };
        let first = recognize(&record.body, "前甲乙　后");
        let source = reader.select(reference, None, None).unwrap();
        let fragment = source
            .single()
            .unwrap()
            .clone()
            .restrict(Representation::OcrText)
            .unwrap();
        let child = fragment
            .clone()
            .fragment(3..9)
            .unwrap()
            .fragment(3..6)
            .unwrap();
        assert_eq!(child.range(), Some(6..9));
        assert_eq!(child.ocr(), Some("乙"));
        assert_eq!(child.text(), Some("乙"));
        assert_eq!(child.retention(), Retention::Session);
        assert_eq!(child.reference(), reference);
        let selection = Selection::from(child);
        let queue = jobs::bind();
        let clean = tasks
            .menu(&selection)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Native("removeEmptyLines"))
            .unwrap();
        let task = tasks
            .invoke(Uuid::new_v4(), &clean, Default::default())
            .unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let State::Complete(result) = task.snapshot().unwrap().state else {
            panic!("OCR fragment transformation failed")
        };
        let output = result.single().unwrap();
        assert_eq!(output.text(), Some("乙"));
        assert_eq!(output.reference().version(), None);
        assert_eq!(output.retention(), Retention::Session);
        let save = tasks
            .menu(&selection)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Builtin(Builtin::SaveSelected))
            .unwrap();
        let saved = tasks
            .invoke(Uuid::new_v4(), &save, Default::default())
            .unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let State::Complete(result) = saved.snapshot().unwrap().state else {
            panic!("OCR fragment save failed")
        };
        let stored = reader
            .select(result.single().unwrap().reference(), None, None)
            .unwrap();
        let item = stored.single().unwrap();
        assert_eq!(item.kind(), Kind::Text);
        assert_eq!(item.retention(), Retention::Library);
        assert_eq!(item.text(), Some("乙"));
        assert!(item.ocr().is_none() && item.asset().is_none());
        jobs::shutdown();
        let template = Uuid::new_v4();
        let entry = Definition::template(
            template,
            "Both".into(),
            1,
            "{{image}} {{ocr}}".into(),
            vec![],
            true,
        );
        tasks
            .replace_templates_with(vec![entry], || Ok(()))
            .unwrap();
        let caps = Capabilities {
            ai: true,
            library: true,
            max_images: Some(1),
            ..Default::default()
        };
        let offer = tasks
            .available(&source, &caps)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(template))
            .unwrap();
        let bind = |s: &Selection| tasks.bind_choice(&offer, s, &HashMap::new(), &caps);
        let Submission::Interactive(session) = tasks
            .submit(
                Uuid::new_v4(),
                &offer,
                source.clone(),
                HashMap::new(),
                &caps,
            )
            .unwrap()
        else {
            panic!()
        };
        let binding = session.0.verify().unwrap();
        assert!(offer.applies_to(&source));
        assert_eq!(binding.slots().len(), 2);
        assert_eq!(binding.selection().source_position(0), 0);
        assert_eq!(binding.selection().source_position(1), 0);
        assert_eq!(
            binding
                .slots()
                .filter(|(_, s)| s.kind() == Kind::Image)
                .count(),
            1
        );
        assert!(binding.slots().all(|(slot, item)| slot.position == 0
            && slot.purpose == UsePurpose::Ai
            && item.reference() == reference));
        let [image, ocr] = binding.selection().items() else {
            panic!()
        };
        assert_eq!(image.representation(), Representation::RenderedImage);
        assert_eq!(ocr.representation(), Representation::OcrText);
        assert!(
            ocr.clone()
                .represent(Representation::RenderedImage)
                .is_err()
        );
        assert_eq!(image.ocr(), None);
        assert_eq!(ocr.text(), Some("前甲乙　后"));
        let revision = andthen_core::content::ocr_revision(
            reference,
            &record.digest,
            "前甲乙　后",
            Some(&seal),
        );
        assert_eq!(binding.uses()[1].ocr_revision, Some(revision));
        assert_eq!(ocr.ocr_revision(), Some(revision));
        let frame = tasks.content.borrow(&store, &binding, 0).unwrap();
        assert_eq!(
            frame.rendered().unwrap().markup.as_deref(),
            Some(seal.as_slice())
        );
        let text = tasks.content.borrow(&store, &binding, 1).unwrap();
        assert!(text.rendered().is_none());
        assert_eq!(text.item().text(), Some("前甲乙　后"));
        assert!(tasks.content.borrow(&store, &binding, 2).is_err());
        tasks.content.check(&store, binding.selection()).unwrap();
        let conditional = Uuid::new_v4();
        let branch = Definition::template(
            conditional,
            "Conditional".to_owned(),
            1,
            "{% if param.mode == 'ocr' %}{{ ocr }}{% else %}{{ image }}{% endif %}".to_owned(),
            vec![ActionParameter {
                id: Uuid::new_v4(),
                key: "mode".into(),
                label: "Mode".into(),
                kind: andthen_core::ParameterKind::Choice,
                options: vec!["image".into(), "ocr".into()],
                default_value: "image".into(),
                default_source: None,
            }],
            true,
        );
        tasks
            .replace_templates_with(vec![branch], || Ok(()))
            .unwrap();
        let only_text = Capabilities {
            max_images: Some(0),
            ai_model: Some(Uuid::new_v4()),
            ..caps
        };
        let choice = tasks
            .available(&source, &only_text)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(conditional))
            .unwrap();
        assert!(choice.can_configure());
        assert!(choice.uses().is_none());
        assert!(matches!(
            tasks.bind_choice(&choice, &source, &HashMap::new(), &only_text),
            Err(Error::Rejected(Status::Forbidden(Reason::ImageLimit)))
        ));
        let values = HashMap::from([("mode".into(), "ocr".into())]);
        let explicit = tasks
            .bind_choice(&choice, &source, &values, &only_text)
            .unwrap();
        assert_eq!(explicit.uses().len(), 1);
        assert_eq!(explicit.uses()[0].representation, Representation::OcrText);
        let changed = Capabilities {
            ai_model: Some(Uuid::new_v4()),
            ..only_text
        };
        assert!(matches!(
            tasks.bind_choice(&choice, &source, &values, &changed),
            Err(Error::Stale)
        ));
        recognize(&first, "乙");
        let replacement = reader.select(reference, None, None).unwrap();
        assert_ne!(replacement.single().unwrap().ocr_revision(), Some(revision));
        assert!(matches!(bind(&replacement), Err(Error::Stale)));
        assert!(matches!(
            tasks.content.check(&store, binding.selection()),
            Err(Error::Stale)
        ));
        let frozen = tasks.content.borrow(&store, &binding, 1).unwrap();
        assert_eq!(frozen.item().text(), Some("前甲乙　后"));
        assert_eq!(text.item().text(), Some("前甲乙　后"));
    });
}

#[test]
fn rerun_keeps_the_chosen_nonzero_mapping_and_rechecks_permission() {
    isolated(|app| {
        use Representation::PlainText;
        use Role::{Context, Primary};
        let queue = jobs::bind();
        let tasks = &app.tasks;
        let reader = tasks.reader().unwrap();
        let policy = || access::Policy {
            same_library: true,
            authorized: true,
            current: true,
            ..Default::default()
        };
        let import = |s: &str| {
            reader
                .import_utf8(
                    access::Intent::Confirm,
                    policy(),
                    || Ok(s.as_bytes().to_vec()),
                    policy,
                )
                .unwrap()
        };
        let view = tasks.open(&[import("first"), import("second")]).unwrap();
        let input = tasks
            .pick(
                &view
                    .rows()
                    .map(|(key, _)| view.row(key))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let operation = OperationId::Native("alternate");
        let definition = Definition::processor(
            Operation::new(
                operation,
                1,
                Shape::Alternatives(&[
                    &[(Primary, PlainText), (Context, PlainText)],
                    &[(Context, PlainText), (Primary, PlainText)],
                ]),
                Outputs::Content(Kind::Text, Quantity::One),
                UsePurpose::Transform,
            ),
            ("组合", "Combine"),
            |items, _, cx| {
                let material = |role| {
                    items
                        .iter()
                        .find(|item| item.role == role)
                        .ok_or(Error::Invalid)
                };
                let body = material(Primary)?;
                let glossary = material(Context)?;
                Ok(vec![cx.text(format!(
                    "{}:{} + {}:{}",
                    body.position,
                    body.text()?,
                    glossary.position,
                    glossary.text()?
                ))?])
            },
        )
        .unwrap();
        tasks.register_transform(definition).unwrap();
        let caps = Capabilities {
            library: true,
            ..Default::default()
        };
        let choices = tasks
            .menu(&input)
            .into_iter()
            .filter(|c| c.offer.id == operation)
            .collect::<Vec<_>>();
        let [first_choice, second_choice] = choices.as_slice() else {
            panic!("two independent choices")
        };
        assert_ne!(first_choice.uses(), second_choice.uses());
        assert_eq!(second_choice.alternative(), Some(1));
        let check = |run: &Subscription, expected, expected_roles: [Role; 2]| {
            jobs::drive(queue.try_recv().unwrap()).unwrap();
            let State::Complete(result) = run.snapshot().unwrap().state else {
                panic!()
            };
            let reference = result.single().unwrap().reference();
            let roles = app
                .store()
                .unwrap()
                .read(|db, _| db.input_details(reference))
                .unwrap()
                .into_iter()
                .map(|item| item.role)
                .collect::<Vec<_>>();
            assert_eq!(roles, expected_roles);
            assert_eq!(result.single().unwrap().text(), Some(expected));
            reference
        };
        let default_order = tasks
            .invoke(Uuid::new_v4(), first_choice, Default::default())
            .unwrap();
        check(&default_order, "0:first + 1:second", [Primary, Context]);
        let first = tasks
            .invoke(Uuid::new_v4(), second_choice, Default::default())
            .unwrap();
        let a = check(&first, "1:second + 0:first", [Context, Primary]);
        assert!(matches!(
            tasks.rerun_dispatch(first.id(), Uuid::new_v4(), &Capabilities::default()),
            Err(Error::Rejected(Status::Unavailable(Reason::Library)))
        ));
        assert!(queue.is_empty());
        let second = tasks
            .rerun_dispatch(first.id(), Uuid::new_v4(), &caps)
            .unwrap();
        let b = check(&second, "1:second + 0:first", [Context, Primary]);
        assert_ne!(a, b);
        assert_eq!(tasks.previous(second.id()), Some(first.id()));
        jobs::shutdown();
    })
}

#[test]
fn invoking_copy_reentrantly_from_the_device_intent_queues_only_once() {
    use crate::input::output::CopyIntent;
    thread_local! {
        static REENTER: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }
    isolated(|app| {
        let queue = jobs::bind();
        let tasks = app.tasks.clone();
        tasks.connect(Devices {
            video: None,
            clipboard_layout: crate::input::output::Layout::Mac,
            codes: None,
            recognize: |_, _, _| panic!("not an OCR command"),
            copy_intent: || {
                let callback = REENTER
                    .take()
                    .expect("only the outer admission may reach a device");
                callback();
                CopyIntent::issue(None)
            },
            write: |_, _, _| panic!("the test cancels the queued copy before any write"),
        });
        let intent = Uuid::new_v4();
        let source = tasks.temporary("view", Origin::Selection);
        let action = tasks
            .menu(&source)
            .into_iter()
            .find(|a| a.offer.id == OperationId::Builtin(Builtin::Copy))
            .unwrap();
        let request = || tasks.invoke(intent, &action, HashMap::new());
        let nested = tasks.clone();
        let choice = action.clone();
        REENTER.replace(Some(Box::new(move || {
            assert!(matches!(
                nested.invoke(intent, &choice, HashMap::new()),
                Err(Error::Duplicate)
            ));
        })));
        let accepted = request().unwrap();
        assert!(REENTER.take().is_none());
        assert!(matches!(request(), Err(Error::Duplicate)));
        assert_eq!(queue.len(), 1);
        drop(accepted);
        drop(queue.try_recv().unwrap());
        jobs::shutdown();
    });
}

#[test]
fn revocation_preserves_positions_without_revealing_material_or_omitting_it_from_submission() {
    isolated(|app| {
        let tasks = &app.tasks;
        let kept = tasks.temporary("同文", Origin::Selection);
        let removed = Revision::text(
            ContentRef::new(Uuid::new_v4(), 1).unwrap(),
            Origin::Operation,
            Retention::Session,
            "隐藏",
        )
        .select();
        let key = Uuid::new_v4();
        let pending = tasks.content.pending(key, vec![removed]).unwrap();
        let lost = pending.select(&[0]).unwrap();
        let view = tasks.open(&[kept.clone(), lost, kept]).unwrap();
        let positions = view
            .positions()
            .map(|(id, _)| view.row(id))
            .collect::<Vec<_>>();
        let selected = tasks.pick(&positions).unwrap();
        let choice = tasks
            .menu(&selected)
            .into_iter()
            .find(|a| a.offer.id == OperationId::Native("joinWith"))
            .unwrap();
        tasks.resolve_output(key, 0, true);
        assert!(matches!(
            tasks.invoke(Uuid::new_v4(), &choice, HashMap::new()),
            Err(Error::Retired) | Err(Error::Stale)
        ));
        assert!(tasks.pick(&positions).is_err());
        assert_eq!(
            view.positions()
                .map(|(_, i)| i.and_then(Selected::text))
                .collect::<Vec<_>>(),
            [Some("同文"), None, Some("同文")]
        );
        let kept = tasks
            .pick(&[positions[0].clone(), positions[2].clone()])
            .unwrap();
        assert_eq!(kept.items().len(), 2);
        assert_eq!(kept.items()[0].reference(), kept.items()[1].reference());
    });
}

#[test]
fn a6_composites_bind_each_crop_and_grayscale_to_its_actual_position() {
    isolated(|app| {
        let queue = jobs::bind();
        let tasks = &app.tasks;
        let reader = tasks.reader().unwrap();
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(64, 32, image::Rgba([100, 180, 200, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let source = |region| {
            reader
                .temporary_image(
                    png.get_ref().as_slice().into(),
                    Some(archive::encode_seal(&[region]).unwrap().into()),
                    Origin::Screenshot,
                )
                .unwrap()
        };
        let view = tasks
            .open(&[
                source(Rect::new(0.25, 0.125, 0.125, 0.25)),
                source(Rect::new(0.5, 0.25, 0.25, 0.25)),
            ])
            .unwrap();
        let picks = view.picks();
        let pair = tasks.pick(&[picks[1].clone(), picks[0].clone()]).unwrap();
        let register = |key, handler: Processor| {
            tasks
                .register_transform(
                    Definition::processor(
                        Operation::new(
                            OperationId::Native(key),
                            1,
                            Shape::List(Quantity::Exactly(2), IMAGE),
                            Outputs::Content(Kind::Image, Quantity::Exactly(2)),
                            UsePurpose::Transform,
                        ),
                        ("裁剪", "Crop"),
                        handler,
                    )
                    .unwrap(),
                )
                .unwrap()
        };
        register("sealedCrops", |items, _, cx| {
            assert_eq!(cx.generate(1, 1, |_, _| [0; 4]).err(), Some(Error::Denied));
            items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    assert_eq!(item.position, i);
                    let input = item.image()?;
                    assert_eq!(input.unprotected_png(), Err(Error::Denied));
                    let mut count = 0;
                    input.visit_pixels(cx, |_, _, _| {
                        count += 1;
                        Ok(())
                    })?;
                    assert_eq!(count, 64 * 32 - [128, 64][i]);
                    input.crop(8, 0, 48, 24)
                })
                .collect()
        });
        register("invalidCrop", |items, _, _| {
            Ok(vec![
                items[0].image()?.crop(8, 0, 48, 24)?,
                items[1].image()?.crop(u32::MAX, 0, 48, 24)?,
            ])
        });
        let run = |input: &Selection, key| {
            let choice = tasks
                .menu(input)
                .into_iter()
                .find(|c| c.offer.id == OperationId::Native(key))
                .unwrap();
            assert_eq!(choice.offer.status, Status::Ready);
            let subscription = tasks
                .invoke(Uuid::new_v4(), &choice, Default::default())
                .unwrap();
            jobs::drive(queue.try_recv().unwrap()).unwrap();
            let snapshot = subscription.snapshot().unwrap();
            assert_eq!(tasks.content.loaned_bytes(), 0);
            snapshot
        };
        tasks
            .register_transform(
                Definition::processor(
                    Operation::new(
                        OperationId::Native("drawFromText"),
                        1,
                        Shape::List(Quantity::One, TEXT),
                        Outputs::Content(Kind::Image, Quantity::One),
                        UsePurpose::Transform,
                    ),
                    ("文字成图", "Draw from text"),
                    |items, _, cx| {
                        let value = items[0].text()?.len() as u8;
                        Ok(vec![
                            cx.generate(16, 12, |x, y| [x as u8, y as u8, value, 255])?,
                        ])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        let fresh = run(&tasks.temporary("蓝", Origin::Selection), "drawFromText")
            .ready
            .unwrap()
            .select(&[0])
            .unwrap();
        let fresh = reader.rendered(&fresh).unwrap();
        assert!(fresh.ocr.is_none() && fresh.markup.is_none());
        let drawn = crate::local::decode(&fresh.pixels).unwrap().into_rgba8();
        assert_eq!(drawn.get_pixel(9, 5).0, [9, 5, 3, 255]);
        let failed = run(&pair, "invalidCrop");
        assert!(matches!(failed.state, State::Failed(Error::Invalid)));
        assert!(failed.ready.is_none());
        let result = run(&pair, "sealedCrops").ready.unwrap();
        let expected = [Rect::new(24., 8., 16., 8.), Rect::new(8., 12., 8., 8.)];
        for (i, mask) in expected.into_iter().enumerate() {
            let crop = result.select(&[i]).unwrap();
            let original = reader.rendered(&crop).unwrap();
            assert_eq!(
                crate::markup::recognition_masks(original.markup.as_deref(), 48, 24).unwrap(),
                [mask]
            );
            let image = run(&crop, "grayscale").ready.unwrap().select(&[0]).unwrap();
            let gray = reader.rendered(&image).unwrap();
            assert_ne!(original.reference, gray.reference);
            assert!(gray.ocr.is_none());
            assert_eq!(
                crate::markup::recognition_masks(gray.markup.as_deref(), 48, 24).unwrap(),
                [mask]
            );
            let pixels = crate::local::decode(&gray.pixels).unwrap().into_rgba8();
            assert_eq!(pixels.dimensions(), (48, 24));
            assert!(pixels.pixels().all(|p| p.0 == [158, 158, 158, 255]));
        }
        jobs::shutdown();
    });
}
