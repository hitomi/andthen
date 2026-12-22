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
        let first = recognize(&record.body, "甲");
        let source = reader.select(reference, None, None).unwrap();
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
        assert_eq!(ocr.text(), Some("甲"));
        let revision =
            andthen_core::content::ocr_revision(reference, &record.digest, "甲", Some(&seal));
        assert_eq!(binding.uses()[1].ocr_revision, Some(revision));
        assert_eq!(ocr.ocr_revision(), Some(revision));
        let frame = tasks.content.borrow(&store, &binding, 0).unwrap();
        assert_eq!(
            frame.rendered().unwrap().markup.as_deref(),
            Some(seal.as_slice())
        );
        let text = tasks.content.borrow(&store, &binding, 1).unwrap();
        assert!(text.rendered().is_none());
        assert_eq!(text.item().text(), Some("甲"));
        assert!(tasks.content.borrow(&store, &binding, 2).is_err());
        tasks.content.check(&store, binding.selection()).unwrap();
        recognize(&first, "乙");
        let replacement = reader.select(reference, None, None).unwrap();
        assert_ne!(replacement.single().unwrap().ocr_revision(), Some(revision));
        assert!(matches!(bind(&replacement), Err(Error::Stale)));
        assert!(matches!(
            tasks.content.check(&store, binding.selection()),
            Err(Error::Stale)
        ));
        let frozen = tasks.content.borrow(&store, &binding, 1).unwrap();
        assert_eq!(frozen.item().text(), Some("甲"));
        assert_eq!(text.item().text(), Some("甲"));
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
            |items, _, _| {
                let [Operand::Text(a), Operand::Text(b)] = items else {
                    return Err(Error::Invalid);
                };
                Ok(vec![Product::Text(format!("{a}{b}").into())])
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
        let first = tasks
            .invoke(Uuid::new_v4(), second_choice, Default::default())
            .unwrap();
        let check = |run: &Subscription| {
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
            assert_eq!(roles, [Context, Primary]);
            reference
        };
        let a = check(&first);
        assert!(matches!(
            tasks.rerun_dispatch(first.id(), Uuid::new_v4(), &Capabilities::default()),
            Err(Error::Rejected(Status::Unavailable(Reason::Library)))
        ));
        assert!(queue.is_empty());
        let second = tasks
            .rerun_dispatch(first.id(), Uuid::new_v4(), &caps)
            .unwrap();
        let b = check(&second);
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
