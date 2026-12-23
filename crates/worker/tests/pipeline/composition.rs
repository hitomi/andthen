//! Public-API acceptance paths. All examples use the real workspace and a
//! fresh catalog. No private test hooks, fake Choice or hand-bound selections.
use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const CLEAN: OperationId = OperationId::Native("removeEmptyLines");
const SPLIT: OperationId = OperationId::Native("splitLines");

fn import(reader: &Reader, raw: &str, intent: Intent) -> Selection {
    reader
        .import_utf8(intent, || Ok(raw.as_bytes().to_vec()))
        .unwrap()
}
fn native(pipeline: &Rc<Tasks>, selection: &Selection, id: OperationId) -> Results {
    completed(drive(&invoke(pipeline, selection, id)))
}
fn offers(pipeline: &Tasks, s: &Selection) -> Vec<(Offer, Vec<String>)> {
    pipeline
        .menu(s)
        .into_iter()
        .map(|item| {
            let keys = item.parameters().iter().map(|p| p.key.clone()).collect();
            (item.offer, keys)
        })
        .collect()
}

#[test]
fn import_rechecks_write_access_and_only_the_selected_session_fragment_is_persisted() {
    let root = Library::fresh();
    let note = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        pipeline.set_library_writable(false).unwrap();
        assert!(matches!(
            reader.import_utf8(Intent::Confirm, || panic!("read before permission")),
            Err(Error::Denied)
        ));
        pipeline.set_library_writable(true).unwrap();
        assert!(matches!(
            reader.import_utf8(Intent::Confirm, || {
                pipeline.set_library_writable(false)?;
                Ok(b"late".to_vec())
            }),
            Err(Error::Denied)
        ));
        pipeline.set_library_writable(true).unwrap();
        assert!(matches!(
            reader.import_utf8(Intent::Confirm, || Ok(vec![0xff])),
            Err(Error::Encoding)
        ));
        let temporary = import(&reader, "private\n双语🌱private", Intent::Preview);
        let outputs = native(pipeline, &temporary, SPLIT);
        let selected = outputs.items()[1].clone().fragment(0..10).unwrap();
        assert_eq!(selected.retention(), Retention::Session);
        assert_eq!(selected.text(), Some("双语🌱"));
        let cleaned = native(pipeline, &selected.into(), CLEAN)
            .select(&[0])
            .unwrap();
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 0);
        reference(&native(pipeline, &cleaned, NOTE).select(&[0]).unwrap())
    };
    let app = root.open(true);
    let reader = app.tasks.reader().unwrap();
    let history = reader.search(&Query::default(), 10, 0).unwrap();
    assert_eq!(history.total, 1);
    assert_eq!(history.hits[0].reference(), Some(note));
    assert_eq!(
        text(&reader.resolve(&history.hits[0], None).unwrap()),
        "双语🌱"
    );
    app.store()
        .unwrap()
        .read(|db, _| {
            assert!(db.inputs(note)?.is_empty());
            assert_eq!(
                db.search_content(
                    &Query {
                        text: "private",
                        ..Default::default()
                    },
                    10,
                    0
                )?
                .total,
                0
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn one_handler_serves_all_text_sources_and_keeps_the_selected_origin() {
    let root = Library::fresh();
    let app = root.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let raw = "第一行\r\n \r\n\n  第二行\n";
    let imported = import(&reader, raw, Intent::Confirm);
    assert_eq!(imported.single().unwrap().origin(), Origin::Import);
    assert_eq!(text(&imported), raw);
    let copied = reader
        .begin(Origin::Clipboard, Intent::Copy)
        .unwrap()
        .text(raw, Some("approved".into()), None, 1200)
        .unwrap();
    let selected = reader
        .begin(Origin::Selection, Intent::Observe)
        .unwrap()
        .text(raw, None, None, 1200)
        .unwrap();
    assert_ne!(reference(&imported), reference(&copied));
    let note = native(pipeline, &copied, NOTE).select(&[0]).unwrap();
    let script = register(pipeline, "return input");
    let processed = finish(invoke(pipeline, &copied, script));
    for source in [&imported, &copied, &selected, &note, &processed] {
        let first = native(pipeline, source, CLEAN).select(&[0]).unwrap();
        assert_eq!(text(&first), "第一行\n  第二行");
        assert_eq!(first.retention(), source.retention());
        let second = native(pipeline, &first, CLEAN).select(&[0]).unwrap();
        assert_eq!(text(&second), text(&first));
        assert_ne!(reference(&second), reference(&first));
    }
    // Equal text from another source cannot replace the input chosen in the menu.
    let choice = pipeline.action(CLEAN, &imported).unwrap();
    assert!(choice.applies_to(&imported));
    assert!(!choice.applies_to(&copied));
    let run = pipeline
        .invoke(Uuid::new_v4(), &choice, Default::default())
        .unwrap();
    let output = finish(run);
    assert_eq!(text(&output), "第一行\n  第二行");
    assert_eq!(
        app.store()
            .unwrap()
            .read(|db, _| db.inputs(reference(&output)))
            .unwrap(),
        [reference(&imported)]
    );
}

#[test]
fn ordered_output_is_reusable_across_views_and_after_two_reopens() {
    let root = Library::fresh();
    let script = Uuid::new_v4();
    let key = Uuid::new_v4();
    let install = |pipeline: &Tasks| {
        let parameter = serde_json::from_value(serde_json::json!({
            "id": key, "key": "suffix", "label": "Suffix", "kind": "text"
        }))
        .unwrap();
        pipeline
            .replace_scripts(vec![Definition::script(
                script,
                "Append".into(),
                3,
                "return input + params.suffix".into(),
                vec![parameter],
                true,
            )])
            .unwrap();
    };
    let run_with_suffix = |pipeline: &Rc<Tasks>, source: &Selection| {
        let choice = pipeline
            .action(OperationId::Script(script), source)
            .unwrap();
        let run = pipeline
            .invoke(
                Uuid::new_v4(),
                &choice,
                std::collections::HashMap::from([("suffix".into(), " ✨".into())]),
            )
            .unwrap();
        let answer = finish(run);
        assert_eq!(text(&answer), "前缀🌳后缀 ✨");
    };
    let (input, ids, expected, old_hit) = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        install(pipeline);
        let reader = pipeline.reader().unwrap();
        let source = import(&reader, "Alpha\n前缀🌳后缀\nAlpha", Intent::Confirm);
        let run = invoke(pipeline, &source, SPLIT);
        let view = pipeline.subscribe(run.id()).unwrap();
        let outputs = completed(drive(&run));
        assert_eq!(outputs.len(), 3);
        let ids = outputs
            .items()
            .iter()
            .map(Selected::reference)
            .collect::<Vec<_>>();
        assert_ne!(ids[0], ids[2]);
        let second = outputs.select(&[1]).unwrap();
        let expected = offers(pipeline, &second);
        assert!(
            expected
                .iter()
                .any(|(offer, params)| offer.id == OperationId::Script(script)
                    && offer.revision == 3
                    && params == &["suffix"]
                    && offer.status == Status::Parameters(vec!["suffix".into()]))
        );
        run_with_suffix(pipeline, &second);
        let id = run.id();
        drop(run);
        let other = completed(view.snapshot().unwrap().state)
            .select(&[1])
            .unwrap();
        drop(view);
        assert!(pipeline.observe(id).is_none());
        assert!(second.same_inputs(&other));
        assert_eq!(offers(pipeline, &other), expected);
        run_with_suffix(pipeline, &other);
        let next = native(pipeline, &other, CLEAN).select(&[0]).unwrap();
        let reverse = outputs.select(&[1, 0]).unwrap();
        let merged = native(pipeline, &reverse, OperationId::Builtin(Builtin::MergeText))
            .select(&[0])
            .unwrap();
        assert_eq!(text(&merged), "前缀🌳后缀\nAlpha");
        app.store()
            .unwrap()
            .read(|db, _| {
                assert_eq!(db.outputs(reference(&source))?, ids);
                assert_eq!(db.inputs(reference(&merged))?, [ids[1], ids[0]]);
                assert_eq!(db.inputs(reference(&next))?, [ids[1]]);
                Ok(())
            })
            .unwrap();
        let old = reader
            .search(
                &Query {
                    text: "🌳",
                    ..Default::default()
                },
                100,
                0,
            )
            .unwrap()
            .hits
            .remove(0);
        (reference(&source), ids, expected, old)
    };
    for _ in 0..2 {
        let app = root.open(true);
        let pipeline = &app.tasks;
        install(pipeline);
        let reader = pipeline.reader().unwrap();
        assert!(matches!(
            reader.resolve(&old_hit, None),
            Err(Error::Retired)
        ));
        let page = reader
            .search(
                &Query {
                    text: "🌳",
                    ..Default::default()
                },
                100,
                0,
            )
            .unwrap();
        let hit = page
            .hits
            .iter()
            .find(|h| h.reference() == Some(ids[1]))
            .unwrap();
        let result = reader.resolve(hit, None).unwrap();
        assert_eq!(text(&result), "前缀🌳后缀");
        assert_eq!(offers(pipeline, &result), expected);
        run_with_suffix(pipeline, &result);
        assert_eq!(
            text(&native(pipeline, &result, CLEAN).select(&[0]).unwrap()),
            text(&result)
        );
        assert!(reader.resolve(hit, Some(7..10)).is_err());
        let fragment = reader.resolve(hit, Some(6..10)).unwrap();
        let branch = native(pipeline, &fragment, CLEAN).select(&[0]).unwrap();
        assert_eq!(text(&branch), "🌳");
        app.store()
            .unwrap()
            .read(|db, _| {
                assert_eq!(db.outputs(input)?, ids);
                assert_eq!(db.input_details(reference(&branch))?[0].range, Some(6..10));
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn empty_success_empty_text_cancellation_and_invalid_output_are_distinct() {
    let root = Library::fresh();
    let app = root.open(false);
    let pipeline = &app.tasks;
    let source = import(&pipeline.reader().unwrap(), "", Intent::Preview);
    assert!(native(pipeline, &source, SPLIT).is_empty());
    let empty = native(pipeline, &source, CLEAN);
    assert_eq!(empty.single().unwrap().text(), Some(""));
    let run = invoke(pipeline, &source, CLEAN);
    assert!(pipeline.cancel(run.id()));
    assert!(matches!(drive(&run), State::Cancelled));
    let register = || {
        pipeline.register_transform(
            Definition::transform(
                "bad",
                1,
                ("数量错误", "Wrong quantity"),
                Quantity::One,
                |_, cx| Ok(vec![cx.text("first")?, cx.text("second")?]),
            )
            .unwrap(),
        )
    };
    register().unwrap();
    assert!(matches!(register(), Err(Error::Duplicate)));
    let run = invoke(pipeline, &source, OperationId::Native("bad"));
    assert!(matches!(drive(&run), State::Failed(Error::Invalid)));
}

#[test]
fn splitting_refuses_oversized_batches_without_truncating_or_partial_publication() {
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let at_limit = import(&reader, &"x\n".repeat(4096), Intent::Preview);
    assert_eq!(native(pipeline, &at_limit, SPLIT).len(), 4096);
    let oversized = import(&reader, &"x\n".repeat(4097), Intent::Confirm);
    let run = invoke(pipeline, &oversized, SPLIT);
    assert!(matches!(
        drive(&run),
        State::Failed(Error::OutputLimit(4096))
    ));
    assert_eq!(reader.search(&Query::default(), 20, 0).unwrap().total, 1);
    assert!(
        app.store()
            .unwrap()
            .read(|db, _| db.outputs(reference(&oversized)))
            .unwrap()
            .is_empty()
    );
    assert!(pipeline.pending().is_empty());
}

#[test]
fn recognition_returns_zero_or_multiple_selectable_items_and_mixed_roles_are_not_flattened() {
    let root = Library::fresh();
    let app = root.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let png = andthen_application::qr::Artwork::encode("synthetic pixels", 256)
        .unwrap()
        .into_png();
    let frame = reader
        .temporary_image(png.clone(), None, Origin::Screenshot)
        .unwrap();
    thread_local! {static OBSERVED:std::cell::RefCell<Option<Vec<Arc<str>>>>=const{std::cell::RefCell::new(None)};}
    pipeline.connect(Devices {
        video: None,
        clipboard_layout: andthen_application::input::output::Layout::Mac,
        codes: Some(|pixels, seal, done| {
            assert_eq!(
                pixels,
                andthen_application::qr::Artwork::encode("synthetic pixels", 256)
                    .unwrap()
                    .into_png()
            );
            assert!(seal.is_none());
            done(Ok(OBSERVED.take().unwrap()));
            Box::new(|| {})
        }),
        recognize: |_, _, _| panic!("unexpected OCR"),
        copy_intent: || panic!("copy"),
        write: |_, _, _| panic!("write"),
    });
    let recognize = |values: Vec<Arc<str>>| {
        OBSERVED.replace(Some(values));
        let job = invoke(pipeline, &frame, OperationId::Builtin(Builtin::ReadQr));
        assert!(matches!(drive(&job), State::Running));
        completed(drive(&job))
    };
    assert!(recognize(vec![]).is_empty());
    let codes = recognize(vec!["first".into(), "second".into()]);
    let second = codes.select(&[1]).unwrap();
    assert_eq!(
        text(&native(pipeline, &second, CLEAN).select(&[0]).unwrap()),
        "second"
    );
    let attachment = frame.single().unwrap().clone().with_role(Role::Attachment);
    let mixed = Selection::new(vec![second.single().unwrap().clone(), attachment]).unwrap();
    assert_eq!(mixed.items()[1].role(), Role::Attachment);
    assert_eq!(
        reader
            .rendered(&Selection::from(mixed.items()[1].clone()))
            .unwrap()
            .pixels
            .as_ref(),
        png.as_ref()
    );
    let op = Operation::template(Uuid::new_v4(), 1, "{{text}} {{image}}", vec![], None);
    let caps = Capabilities {
        ai: true,
        max_images: Some(1),
        library: true,
        ..Default::default()
    };
    assert_eq!(op.offer(&mixed, &caps).status, Status::Ready);
    assert_ne!(op.offer(&second, &caps).status, Status::Ready);
    assert!(matches!(
        op.offer(
            &mixed,
            &Capabilities {
                max_images: Some(0),
                ..caps
            }
        )
        .status,
        Status::Forbidden(Reason::ImageLimit)
    ));
    assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 0);
}

#[test]
fn revoked_writes_invalidate_old_reads_and_queued_jobs_but_allow_session_work() {
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let source = import(&reader, "a", Intent::Confirm);
    let choice = pipeline.action(CLEAN, &source).unwrap();
    let queued = invoke(pipeline, &source, CLEAN);
    let queued_job = next();
    let acquisition = reader.begin(Origin::Import, Intent::Confirm).unwrap();
    pipeline.set_library_writable(false).unwrap();
    assert!(matches!(
        reader.import_utf8(Intent::Confirm, || panic!("read after revocation")),
        Err(Error::Denied)
    ));
    assert!(offers(pipeline, &source).iter().any(
        |(offer, _)| offer.id == CLEAN && offer.status == Status::Unavailable(Reason::Library)
    ));
    let intent = Uuid::new_v4();
    let submit = || pipeline.invoke(intent, &choice, Default::default());
    assert!(matches!(
        submit(),
        Err(Error::Rejected(Status::Unavailable(Reason::Library)))
    ));
    let temp = import(&reader, "a\n\nb", Intent::Preview);
    let result = native(pipeline, &temp, CLEAN).select(&[0]).unwrap();
    assert_eq!(text(&result), "a\nb");
    assert_eq!(result.retention(), Retention::Session);
    assert!(
        offers(pipeline, &result)
            .iter()
            .any(|(offer, _)| offer.id == NOTE
                && offer.status == Status::Unavailable(Reason::Library))
    );
    pipeline.set_library_writable(true).unwrap();
    assert!(matches!(
        acquisition.accept(Material::Text("late"), None, None, 20),
        Err(Error::Denied)
    ));
    jobs::drive(queued_job).unwrap();
    assert!(matches!(
        queued.snapshot().unwrap().state,
        State::Failed(Error::Denied)
    ));
    assert_eq!(reader.search(&Query::default(), 20, 0).unwrap().total, 1);
    assert_eq!(text(&finish(submit().unwrap())), "a");
}

#[test]
fn write_revocation_during_compute_keeps_the_payload_until_an_explicit_retry() {
    use std::{
        sync::Barrier,
        task::{Context, Waker},
    };
    static PAUSE: Barrier = Barrier::new(2);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let source = import(&reader, "original", Intent::Confirm);
    pipeline
        .register_transform(
            Definition::transform(
                "revoke",
                1,
                ("撤权", "Revoke"),
                Quantity::ZeroOrMore,
                |_, cx| {
                    assert_eq!(CALLS.fetch_add(1, Ordering::SeqCst), 0);
                    PAUSE.wait();
                    PAUSE.wait();
                    Ok(vec![cx.text("derived")?])
                },
            )
            .unwrap(),
        )
        .unwrap();
    let run = invoke(pipeline, &source, OperationId::Native("revoke"));
    let id = run.id();
    let mut job = next();
    assert!(
        job.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    PAUSE.wait();
    pipeline.set_library_writable(false).unwrap();
    PAUSE.wait();
    jobs::drive(job).unwrap();
    assert!(matches!(
        run.snapshot().unwrap().state,
        State::PendingSave(Error::Denied)
    ));
    assert!(matches!(retry(pipeline, id), Err(Error::Denied)));
    pipeline.set_library_writable(true).unwrap();
    let early = retry(pipeline, id).unwrap();
    pipeline.set_library_writable(false).unwrap();
    pipeline.set_library_writable(true).unwrap();
    assert!(matches!(drive(&early), State::PendingSave(Error::Denied)));
    assert_eq!(reader.search(&Query::default(), 20, 0).unwrap().total, 1);
    let output = completed(drive(&retry(pipeline, id).unwrap()));
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(output.items()[0].text(), Some("derived"));
    assert_eq!(reader.search(&Query::default(), 20, 0).unwrap().total, 2);
}

#[test]
fn detached_multi_output_retry_reuses_the_payload_and_never_runs_the_transform_twice() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let library = Library::fresh();
    let app = library.open(false);
    let pipeline = &app.tasks;
    let source = import(&pipeline.reader().unwrap(), "ab", Intent::Confirm);
    pipeline
        .register_transform(
            Definition::transform(
                "count",
                1,
                ("逐字", "Characters"),
                Quantity::ZeroOrMore,
                |s, cx| {
                    CALLS.fetch_add(1, Ordering::SeqCst);
                    s.chars().map(|c| cx.text(c.to_string())).collect()
                },
            )
            .unwrap(),
        )
        .unwrap();
    let run = invoke(pipeline, &source, OperationId::Native("count"));
    let id = run.id();
    drop(run);
    let path = library.0.join("library");
    let away = library.0.join("detached");
    fs::rename(&path, &away).unwrap();
    jobs::drive(next()).unwrap();
    let state = pipeline.observe(id).unwrap();
    fs::rename(&away, &path).unwrap();
    assert!(matches!(state, State::PendingSave(_)));
    pipeline.set_library_writable(false).unwrap();
    assert!(matches!(retry(pipeline, id), Err(Error::Denied)));
    pipeline.set_library_writable(true).unwrap();
    drop(retry(pipeline, id).unwrap());
    drop(next());
    let retry = retry(pipeline, id).unwrap();
    let result = completed(drive(&retry));
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(result.len(), 2);
    let ids = result
        .items()
        .iter()
        .map(Selected::reference)
        .collect::<Vec<_>>();
    assert_eq!(
        app.store()
            .unwrap()
            .read(|db, _| db.outputs(reference(&source)))
            .unwrap(),
        ids
    );
    assert!(pipeline.pending().is_empty());
}

#[test]
fn admitted_worker_keeps_the_second_fragment_when_the_parent_save_is_abandoned() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let library = Library::fresh();
    let (seed, note) = {
        let app = library.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        let source = import(&reader, "乙", Intent::Confirm);
        let seed = reference(&source);
        pipeline
            .register_transform(
                Definition::transform(
                    "framePair",
                    1,
                    ("生成两项", "Frame pair"),
                    Quantity::Exactly(2),
                    |input, cx| {
                        CALLS.fetch_add(1, Ordering::SeqCst);
                        Ok(vec![
                            cx.text("private-first")?,
                            cx.text(format!("【{input}🌱】private-tail"))?,
                        ])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        let parent = invoke(pipeline, &source, OperationId::Native("framePair"));
        let path = library.0.join("library");
        let away = library.0.join("detached");
        fs::rename(&path, &away).unwrap();
        let state = drive(&parent);
        fs::rename(&away, &path).unwrap();
        assert!(matches!(state, State::PendingSave(_)));
        let ticket = pending_save(pipeline, parent.id());
        let outputs = parent.snapshot().unwrap().ready.unwrap();
        assert_eq!(outputs.len(), 2);
        let second = outputs.select(&[1]).unwrap();
        let view = pipeline.open(std::slice::from_ref(&second)).unwrap();
        let mut row = view.row(view.rows().next().unwrap().0);
        row.range = Some(3..10);
        let fragment = pipeline.pick(&[row]).unwrap();
        assert_eq!(text(&fragment), "乙🌱");
        assert_eq!(fragment.retention(), Retention::Session);
        let script = register(pipeline, "return 'picked-' + input");
        let accepted = invoke(pipeline, &fragment, script);
        assert!(matches!(accepted.snapshot().unwrap().state, State::Running));

        // Release both the source window and the selection before the Worker
        // can borrow its input. Only its admission holds the chosen fragment.
        drop((parent, source, outputs, second, view, fragment));
        pipeline.abandon(ticket).unwrap();
        assert!(pipeline.pending().is_empty());
        assert!(pipeline.retry(ticket).is_err());
        let branch = finish(accepted);
        assert_eq!(text(&branch), "picked-乙🌱");
        assert_eq!(branch.retention(), Retention::Session);
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 1);
        pipeline.configure_worker(None);
        let note = finish(invoke(pipeline, &branch, NOTE));
        assert!(note.single().unwrap().writable_note());
        assert_eq!(note.retention(), Retention::Library);
        assert!(pipeline.pending().is_empty());
        (seed, reference(&note))
    };
    let app = library.open(true);
    let reader = app.tasks.reader().unwrap();
    let history = reader.search(&Query::default(), 10, 0).unwrap();
    assert_eq!(history.total, 2);
    assert!(history.hits.iter().any(|hit| hit.reference() == Some(seed)));
    let hit = history
        .hits
        .iter()
        .find(|hit| hit.reference() == Some(note))
        .unwrap();
    assert_eq!(text(&reader.resolve(hit, None).unwrap()), "picked-乙🌱");
    app.store()
        .unwrap()
        .read(|db, _| {
            assert!(db.inputs(note)?.is_empty());
            assert!(db.outputs(seed)?.is_empty());
            assert_eq!(
                db.search_content(
                    &Query {
                        text: "private",
                        ..Default::default()
                    },
                    10,
                    0
                )?
                .total,
                0
            );
            Ok(())
        })
        .unwrap();
    assert!(app.tasks.pending().is_empty());
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
}

#[test]
fn ordered_materials_and_heterogeneous_outputs_share_the_same_execution_and_history() {
    const OP: OperationId = OperationId::Native("caption");
    const SIGNATURE: &[(Role, Representation)] = &[
        (Role::Primary, Representation::PlainText),
        (Role::Attachment, Representation::RenderedImage),
    ];
    let register = |pipeline: &Tasks| {
        pipeline
            .register_transform(
                Definition::ordered(
                    "caption",
                    1,
                    ("图文", "Caption"),
                    SIGNATURE,
                    &[Kind::Text, Kind::Image],
                    |inputs, cx| {
                        let text = inputs[0].text()?;
                        let image = inputs[1].image()?;
                        assert_eq!(image.unprotected_png().unwrap(), &safe_pixels());
                        assert!(image.exclusions().is_none());
                        Ok(vec![
                            cx.text(format!("caption {text}"))?,
                            Product::RenderedImage(1),
                        ])
                    },
                )
                .unwrap(),
            )
            .unwrap()
    };
    let mixed = |text: &Selection, image: &Selection| {
        Selection::new(vec![
            text.single().unwrap().clone(),
            image.single().unwrap().clone().with_role(Role::Attachment),
        ])
        .unwrap()
    };
    let root = Library::fresh();
    let check_lineage = |app: &Application, (label, picture, public, image, event)| {
        app.store()
            .unwrap()
            .read(|db, _| {
                // The ordinary text product uses the invocation's full material.
                // The image product explicitly references only the second use.
                let text_inputs = db.input_details(label)?;
                assert_eq!(text_inputs.len(), 2);
                assert_eq!(text_inputs[0].reference, public);
                assert_eq!(text_inputs[1].reference, image);
                assert_eq!(text_inputs[1].role, Role::Attachment);
                assert!(text_inputs.iter().all(|i| i.output_position == 0));
                let inputs = db.input_details(picture)?;
                let [used] = inputs.as_slice() else {
                    panic!("expected the image attachment alone")
                };
                assert_eq!(
                    (used.position, used.source_position, used.output_position),
                    (1, 1, 1)
                );
                assert_eq!(
                    (used.role, used.reference, used.event, used.member),
                    (Role::Attachment, image, event, Some(0))
                );
                assert_eq!(db.outputs(public)?, [label]);
                assert_eq!(db.outputs(image)?, [label, picture]);
                Ok(())
            })
            .unwrap();
    };
    let ids = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        register(pipeline);
        let reader = pipeline.reader().unwrap();
        let public = import(&reader, "line", Intent::Confirm);
        let private = import(&reader, "secret", Intent::Preview);
        app.store().unwrap().put_image(&safe_pixels(), 42.).unwrap();
        let image = reader
            .begin(Origin::Import, Intent::Confirm)
            .unwrap()
            .accept(Material::Image(&safe_pixels()), None, None, 42000)
            .unwrap();
        let status = |input: &Selection| pipeline.action(OP, input).unwrap().offer.status;
        assert_eq!(status(&public), Status::Forbidden(Reason::Quantity));
        let inferred = Selection::new(vec![
            public.single().unwrap().clone(),
            image.single().unwrap().clone(),
        ])
        .unwrap();
        assert_eq!(status(&inferred), Status::Ready);
        let bad = Selection::new(vec![
            public.single().unwrap().clone(),
            image.single().unwrap().clone().with_role(Role::Primary),
        ])
        .unwrap();
        assert_eq!(status(&bad), Status::Forbidden(Reason::Role));
        pipeline
            .register_transform(
                Definition::ordered(
                    "badImage",
                    1,
                    ("无效组合", "Invalid mix"),
                    SIGNATURE,
                    &[Kind::Text, Kind::Image],
                    |_, cx| Ok(vec![cx.text("must roll back")?, Product::RenderedImage(0)]),
                )
                .unwrap(),
            )
            .unwrap();
        let malformed = invoke(
            pipeline,
            &mixed(&public, &image),
            OperationId::Native("badImage"),
        );
        let id = malformed.id();
        assert!(matches!(drive(&malformed), State::Failed(Error::Invalid)));
        drop(malformed);
        assert!(pipeline.observe(id).is_none());
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 2);
        let temp = native(pipeline, &mixed(&private, &image), OP);
        assert!(
            temp.items()
                .iter()
                .all(|i| i.retention() == Retention::Session)
        );
        assert_eq!(
            reader
                .rendered(&temp.select(&[1]).unwrap())
                .unwrap()
                .pixels
                .as_ref(),
            &safe_pixels()
        );
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 2);
        let results = native(pipeline, &mixed(&public, &image), OP);
        let label = results.select(&[0]).unwrap();
        let picture = results.select(&[1]).unwrap();
        assert_eq!(text(&label), "caption line");
        assert_eq!(picture.single().unwrap().kind(), Kind::Image);
        assert_ne!(reference(&image), reference(&picture));
        assert_eq!(
            reader.rendered(&picture).unwrap().pixels.as_ref(),
            &safe_pixels()
        );
        let ids = (
            reference(&label),
            reference(&picture),
            reference(&public),
            reference(&image),
            image.single().unwrap().event(),
        );
        check_lineage(&app, ids);
        ids
    };
    let app = root.open(true);
    check_lineage(&app, ids);
    let (text_id, image_id, _, _, _) = ids;
    let pipeline = &app.tasks;
    register(pipeline);
    let reader = pipeline.reader().unwrap();
    let image = reader.select(image_id, None, None).unwrap();
    let label = reader.select(text_id, None, None).unwrap();
    assert_eq!(
        reader
            .search(
                &Query {
                    text: "secret",
                    ..Default::default()
                },
                100,
                0
            )
            .unwrap()
            .total,
        0
    );
    let again = native(pipeline, &mixed(&label, &image), OP);
    assert_eq!(again.items()[0].text(), Some("caption caption line"));
    assert_eq!(
        reader
            .rendered(&again.select(&[1]).unwrap())
            .unwrap()
            .pixels
            .as_ref(),
        &safe_pixels()
    );
}

#[test]
fn confirmed_text_file_preserves_bytes_without_indexing_paths_or_following_links() {
    let root = Library::fresh();
    let file = root.0.join("private_filename.txt");
    let raw = "\u{feff}双语🌱\0\r\nUTF-8";
    let app = root.open(false);
    let reader = app.tasks.reader().unwrap();
    fs::write(&file, [0xff, 0xfe]).unwrap();
    assert!(matches!(
        reader.import_confirmed_text_file(file.clone()),
        Err(Error::Encoding)
    ));
    fs::File::create(&file)
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    assert!(matches!(
        reader.import_confirmed_text_file(file.clone()),
        Err(Error::LargeFile)
    ));
    fs::write(&file, raw.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        let link = root.0.join("link.txt");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(matches!(
            reader.import_confirmed_text_file(link),
            Err(Error::UnreadableFile)
        ));
    }
    assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 0);
    let input = reader.import_confirmed_text_file(file).unwrap();
    assert_eq!(text(&input).as_bytes(), raw.as_bytes());
    let occurrence = input.single().unwrap().occurrence().unwrap();
    assert!(occurrence.app.is_none() && occurrence.url.is_none());
    assert_eq!(
        reader
            .search(
                &Query {
                    text: "private_filename",
                    ..Default::default()
                },
                10,
                0
            )
            .unwrap()
            .total,
        0
    );
    assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 1);
}

#[test]
fn selected_note_revision_survives_later_edits_without_inheriting_write_access() {
    use andthen_storage::content::Scope;
    let root = Library::fresh();
    let version = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        let source = import(&reader, "before🌱", Intent::Preview);
        let note = native(pipeline, &source, NOTE).select(&[0]).unwrap();
        let version = reference(&note);
        let hit = reader
            .search(&Query::default(), 10, 0)
            .unwrap()
            .hits
            .remove(0);
        let key = version.id().to_string().to_ascii_uppercase();
        app.store()
            .unwrap()
            .write(|db| {
                assert!(db.replace_note(&key, &db.note_body(&key)?.unwrap(), "after")?);
                Ok(())
            })
            .unwrap();
        let historical = reader.resolve(&hit, None).unwrap();
        assert!(!historical.single().unwrap().writable_note());
        assert_eq!(text(&historical), "before🌱");
        version
    };
    let app = root.open(true);
    let reader = app.tasks.reader().unwrap();
    let mut query = Query {
        text: "before",
        ..Default::default()
    };
    assert_eq!(reader.search(&query, 10, 0).unwrap().total, 0);
    query.scope = Scope::Retained;
    let history = reader.search(&query, 10, 0).unwrap();
    assert_eq!(history.total, 1);
    let input = reader.resolve(&history.hits[0], Some(6..10)).unwrap();
    assert_eq!(reference(&input), version);
    let result = native(&app.tasks, &input, CLEAN).select(&[0]).unwrap();
    assert_eq!(text(&result), "🌱");
    assert_eq!(
        app.store()
            .unwrap()
            .read(|db, _| db.inputs(reference(&result)))
            .unwrap(),
        vec![version]
    );
}

#[test]
fn delimiter_and_separator_bind_the_selected_positions_and_recheck_each_invocation() {
    let root = Library::fresh();
    let file = root.0.join("examples.txt");
    fs::write(&file, "甲一※甲一※乙二").unwrap();
    let (joined, inputs) = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        let source = reader.import_confirmed_text_file(file).unwrap();
        let invoke_parameterized = |input: &Selection, operation, key: &str, value: &str| {
            let mut choices = pipeline
                .menu(input)
                .into_iter()
                .filter(|c| c.offer.id == OperationId::Native(operation));
            let choice = choices.next().unwrap();
            assert!(choices.next().is_none());
            assert_eq!(choice.parameters()[0].key, key);
            assert_eq!(choice.offer.status, Status::Parameters(vec![key.into()]));
            let mappings = choice.uses().unwrap();
            assert_eq!(mappings.len(), input.items().len());
            for (position, slot) in mappings.iter().enumerate() {
                assert_eq!(slot.position, position);
                assert_eq!(slot.role, Role::Primary);
                assert_eq!(slot.representation, Representation::PlainText);
            }
            let intent = Uuid::new_v4();
            let submit = |values| pipeline.invoke(intent, &choice, values);
            assert!(matches!(
                submit(Default::default()),
                Err(Error::Rejected(Status::Parameters(_)))
            ));
            let values = std::collections::HashMap::from([(key.into(), value.into())]);
            let run = submit(values.clone()).unwrap();
            assert!(matches!(submit(values), Err(Error::Duplicate)));
            run
        };
        let split = invoke_parameterized(&source, "splitBy", "delimiter", "※");
        let parts = completed(drive(&split));
        let a = parts.select(&[0]).unwrap();
        let b = parts.select(&[1]).unwrap();
        let c = parts.select(&[2]).unwrap();
        assert_ne!(reference(&a), reference(&b));
        assert_eq!([text(&a), text(&b), text(&c)], ["甲一", "甲一", "乙二"]);
        let view = pipeline.open(&[a, b, c]).unwrap();
        let rows = view
            .rows()
            .map(|(row, _)| view.row(row))
            .collect::<Vec<_>>();
        let positions = [rows[2].clone(), rows[1].clone(), rows[0].clone()];
        let reversed = pipeline.pick(&positions).unwrap();
        let ids = reversed
            .items()
            .iter()
            .map(Selected::reference)
            .collect::<Vec<_>>();
        let join = invoke_parameterized(&reversed, "joinWith", "separator", "＋");
        drop(view);
        drop(split);
        let joined = finish(join);
        assert_eq!(text(&joined), "乙二＋甲一＋甲一");
        let script = register(pipeline, "return input + '!'");
        assert_eq!(
            text(&finish(invoke(pipeline, &joined, script))),
            "乙二＋甲一＋甲一!"
        );
        (reference(&joined), ids)
    };
    let app = root.open(true);
    assert_eq!(
        app.store()
            .unwrap()
            .read(|db, _| db.inputs(joined))
            .unwrap(),
        inputs
    );
    let page = app
        .tasks
        .reader()
        .unwrap()
        .search(&Query::default(), 10, 0)
        .unwrap();
    assert_eq!(page.total, 6);
}

#[test]
fn a_repeated_fragment_cannot_be_substituted_or_expanded_after_discovery() {
    let root = Library::fresh();
    let app = root.open(false);
    let pipeline = &app.tasks;
    let reader = pipeline.reader().unwrap();
    let a = native(pipeline, &import(&reader, "a中文b", Intent::Confirm), CLEAN)
        .select(&[0])
        .unwrap();
    let b = native(pipeline, &import(&reader, "a中文b", Intent::Confirm), CLEAN)
        .select(&[0])
        .unwrap();
    assert_ne!(reference(&a), reference(&b));
    let left = pipeline.open(std::slice::from_ref(&a)).unwrap();
    let right = pipeline.open(std::slice::from_ref(&b)).unwrap();
    let mut fragment = left.row(left.rows().next().unwrap().0);
    fragment.range = Some(1..7);
    let positions = [
        right.row(right.rows().next().unwrap().0),
        fragment.clone(),
        fragment,
    ];
    let input = pipeline.pick(&positions).unwrap();
    let choice = pipeline
        .action(OperationId::Native("joinWith"), &input)
        .unwrap();
    assert!(choice.applies_to(&input));
    assert!(!choice.applies_to(&pipeline.pick(&positions).unwrap()));
    let submit = || {
        pipeline.invoke(
            Uuid::new_v4(),
            &choice,
            std::collections::HashMap::from([("separator".into(), "~".into())]),
        )
    };
    let admitted = submit().unwrap();
    left.invalidate();
    assert!(!choice.applies_to(&input));
    assert!(submit().is_err());
    assert!(pipeline.pick(&positions).is_err());
    drop(left);
    drop(right);
    let result = finish(admitted);
    assert_eq!(text(&result), "a中文b~中文~中文");
    let inputs = app
        .store()
        .unwrap()
        .read(|db, _| db.input_details(reference(&result)))
        .unwrap();
    assert_eq!(
        inputs.iter().map(|i| i.reference).collect::<Vec<_>>(),
        [reference(&b), reference(&a), reference(&a)]
    );
    assert_eq!(inputs[1].range, Some(1..7));
    assert_eq!(inputs[2].range, Some(1..7));
}

#[test]
fn rgb565_camera_preview_saves_only_the_selected_contrast_plane_for_reuse() {
    // The camera supplies one packed RGB565 word per pixel in row order.
    fn preview(
        reader: &Reader,
        width: u32,
        height: u32,
        read: impl FnOnce() -> Vec<u16>,
    ) -> Result<Selection, Error> {
        let input = reader.begin(Origin::Import, Intent::Preview)?;
        let words = read();
        if words.is_empty() || words.len() as u64 != u64::from(width) * u64::from(height) {
            return Err(Error::Invalid);
        }
        let frame = image::RgbImage::from_fn(width, height, |x, y| {
            let word = words[y as usize * width as usize + x as usize];
            image::Rgb([
                ((word >> 11) * 255 / 31) as u8,
                (((word >> 5) & 63) * 255 / 63) as u8,
                ((word & 31) * 255 / 31) as u8,
            ])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        frame
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|_| Error::Invalid)?;
        input.image(png.into_inner().into(), None)
    }

    let pixels = |reader: &Reader, selection: &Selection| {
        image::load_from_memory(&reader.rendered(selection).unwrap().pixels)
            .unwrap()
            .into_rgb8()
            .into_raw()
    };
    let root = Library::fresh();
    let saved = {
        let app = root.open(false);
        let pipeline = &app.tasks;
        let reader = pipeline.reader().unwrap();
        assert!(matches!(
            preview(&reader, 2, 2, || vec![0; 3]),
            Err(Error::Invalid)
        ));
        let frame = preview(&reader, 2, 2, || vec![0xf800, 0x001f, 0xffff, 0x0030]).unwrap();
        let contrast = Definition::ordered(
            "redBlueContrast",
            1,
            ("红蓝色差分离", "Separate red and blue contrast"),
            &[(Role::Primary, Representation::RenderedImage)],
            &[Kind::Image, Kind::Image],
            |items, _| {
                let frame = items[0].image()?;
                // Retain only the positive R-G and B-G differences.
                let red = Transform::default().color([[256, -256, 0, 0], [0; 4], [0; 4]]);
                let blue = Transform::default().color([[0; 4], [0; 4], [0, -256, 256, 0]]);
                Ok(vec![frame.transform(red)?, frame.transform(blue)?])
            },
        )
        .unwrap();
        pipeline.register_transform(contrast).unwrap();
        let planes = native(pipeline, &frame, OperationId::Native("redBlueContrast"));
        let red = planes.select(&[0]).unwrap();
        let blue = planes.select(&[1]).unwrap();
        for image in [&frame, &red, &blue] {
            assert_eq!(image.retention(), Retention::Session);
        }
        assert_ne!(reference(&red), reference(&blue));
        assert_eq!(
            pixels(&reader, &red),
            [255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            pixels(&reader, &blue),
            [0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 127]
        );
        assert_eq!(reader.search(&Query::default(), 10, 0).unwrap().total, 0);
        reference(&finish(invoke(
            pipeline,
            &blue,
            OperationId::Builtin(Builtin::SaveSelected),
        )))
    };
    let app = root.open(true);
    let reader = app.tasks.reader().unwrap();
    let page = reader.search(&Query::default(), 10, 0).unwrap();
    assert_eq!(page.total, 1);
    let blue = reader.resolve(&page.hits[0], None).unwrap();
    assert_eq!(reference(&blue), saved);
    let gray = finish(invoke(&app.tasks, &blue, OperationId::Native("grayscale")));
    assert_eq!(
        pixels(&reader, &gray),
        [0, 0, 0, 29, 29, 29, 0, 0, 0, 14, 14, 14]
    );
}

fn safe_pixels() -> Vec<u8> {
    andthen_application::qr::Artwork::encode("safe pixels", 256)
        .unwrap()
        .into_png()
        .to_vec()
}
