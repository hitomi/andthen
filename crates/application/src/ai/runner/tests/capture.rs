//! Only the presenter, pixel measurement and OCR device are substituted.
//! The frozen shot, save job, admission, library, HTTP and finalization are real.
use super::*;
use crate::{
    ai::presenter, capture::delivery, capture::delivery::Commit, capture::delivery::Services,
    capture::edit::Edit, capture::scene::Lease, content::ContentRef, markup, markup::Action,
    markup::gestures::Input, markup::portable::Picture, markup::portable::Restored,
    pages::delivery::media::Image, pins::registry::managed::RasterInfo, workspace::jobs,
};
use andthen_core::{
    Point, Rect,
    graphics::{markup::MASK, output::Action as ShotAction},
};
use andthen_storage::content::{CommitFact, OutputState};
use std::cell::RefCell;

thread_local! {
    static OPEN: RefCell<Option<presenter::Request>> = const {RefCell::new(None)};
    static SAVED: RefCell<Vec<(Uuid,i64)>> = const {RefCell::new(Vec::new())};
    static SCANNED: RefCell<Vec<u8>> = const {RefCell::new(Vec::new())};
    static FAIL_SCAN: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
}
fn masked() -> Picture {
    let art = Restored::decode(160, 90, None)
        .unwrap()
        .artwork(|_, _, _, _| Rect::default());
    let layout = markup::PointerLayout::new(art.clone(), Default::default());
    layout.command("tool", "实色遮挡", "", 0.);
    for (action, x, y, time) in [
        (Action::Press, 12., 12., 0.),
        (Action::Move, 70., 45., 0.05),
        (Action::End, 70., 45., 0.1),
    ] {
        let metrics = art.metrics().unwrap();
        art.change().pointer_event(
            action,
            Input {
                tool: MASK,
                point: Point::new(x, y),
                time,
                clicks: 1,
                scale: 1.,
                ..Default::default()
            },
            &metrics,
        );
    }
    let frozen = art.snapshot(false, false).unwrap();
    layout.command("undo", "", "", 0.);
    assert!(!art.annotated());
    let raw = image::RgbaImage::from_pixel(160, 90, image::Rgba([0, 210, 78, 255]));
    let picture = frozen.export(raw.clone(), |_, _| false).unwrap();
    let output = image::load_from_memory(&picture.png).unwrap().to_rgba8();
    assert_ne!(output.get_pixel(24, 60), raw.get_pixel(24, 60));
    assert_eq!(output.get_pixel(24, 10), raw.get_pixel(24, 10));
    assert_eq!(
        image::load_from_memory(picture.original.as_ref().unwrap())
            .unwrap()
            .to_rgba8(),
        raw
    );
    picture
}

fn open(system: Arc<Port>, picture: &Picture) -> (Runner, Uuid, Uuid) {
    let (mut runner, id, key) = launch(system, picture, (ShotAction::Ai as u8).into());
    assert!(!runner.view().tip && !runner.start(|| panic!()));
    runner.wake();
    assert!(SCANNED.take().is_empty());
    assert!(
        runner
            .view()
            .frame
            .templates
            .iter()
            .any(|t| t.id.eq_ignore_ascii_case(&Uuid::from_u128(81).to_string()))
    );
    assert!(SCANNED.take().is_empty());
    assert!(runner.command(
        "chat.template",
        &Uuid::from_u128(81).to_string(),
        || panic!()
    ));
    assert_eq!(SCANNED.take(), picture.png);
    runner.wake();
    (runner, id, key)
}

fn shortcut(name: &str, language: Option<&str>) -> delivery::Destination {
    let item = DesktopWorkspace::editor()
        .unwrap()
        .menu()
        .unwrap()
        .items
        .into_iter()
        .find(|item| !item.script && item.name == name)
        .unwrap();
    delivery::Destination::Template(crate::editor::menu::Selection {
        id: item.id,
        revision: item.revision,
        overrides: language.map(|value| [("language".into(), value.into())].into()),
    })
}

fn launch(
    system: Arc<Port>,
    picture: &Picture,
    target: delivery::Destination,
) -> (Runner, Uuid, Uuid) {
    presenter::install(Some(presenter::Present {
        dismiss: || {},
        open: |request| OPEN.replace(Some(request)).is_none(),
    }));
    let scene = Lease::default();
    assert!(scene.activate_editor());
    assert!(scene.install_editor(Edit::default()));
    let commit = Commit::begin(&scene, target, 5, Box::new(|_| {}), || panic!()).unwrap();
    let (id, key) = commit.capture_identity();
    delivery::rendered(
        commit,
        5,
        true,
        "local capture".into(),
        Some(&picture.rendered()),
        Services {
            choose: || panic!(),
            copy: |_, _, _| panic!(),
            saved: || {},
            measure: |png, base, marks| {
                RasterInfo::inspect(png, base, marks, |bytes, _| {
                    let img = image::load_from_memory(bytes).ok()?;
                    Some(Image {
                        width: img.width(),
                        height: img.height(),
                        thumbnail: bytes.to_vec(),
                    })
                })
            },
            recognize: |id, version, _, marks| {
                assert!(marks.is_some());
                SAVED.with_borrow_mut(|saved| saved.push((id, version)));
            },
            read: |png, marks, done| {
                let masks = markup::recognition_masks(marks.as_deref(), 160, 90).unwrap();
                assert_eq!(masks.len(), 1);
                let words = [
                    (Point::new(24., 30.), "private OCR"),
                    (Point::new(120., 60.), "allowed OCR"),
                ];
                let result = words
                    .into_iter()
                    .filter(|(point, _)| !masks.iter().any(|rect| rect.contains(*point)))
                    .map(|(_, word)| word)
                    .collect::<String>();
                assert_eq!(result, "allowed OCR");
                assert!(SCANNED.replace(png).is_empty());
                if FAIL_SCAN.take() {
                    done(Err(crate::images::vision::Failure::Unavailable));
                } else {
                    done(Ok(result.into()));
                }
                Box::new(|| {})
            },
        },
    );
    presenter::install(None);
    let request = OPEN.take().unwrap();
    let scene = directory::launch(
        2,
        &request.ticket.to_string(),
        false,
        request.template,
        request.arguments,
        request.offer,
    )
    .unwrap();
    let runner = Runner::attach(&scene.id, false, scene.tip, system).unwrap();
    assert!(request.mount.presented(2, runner.view().frame.epoch));
    (runner, id, key)
}

fn absent(live: &Live, id: Uuid, key: Uuid) {
    live.read(|db, _| {
        assert_eq!(db.fact(key)?, CommitFact::Uncommitted);
        assert!(db.current(id)?.is_none());
        assert!(db.unfinished_chats()?.is_empty());
        Ok(())
    })
    .unwrap();
    assert!(SAVED.take().is_empty());
}

fn published(live: &Live, id: Uuid, key: Uuid, picture: &Picture) {
    let target = ContentRef::new(id, 1).unwrap();
    assert_eq!(
        live.output_state(key, 0).unwrap(),
        OutputState::Available(target)
    );
    assert_eq!(live.receipt(key).unwrap().unwrap().outputs(), &[target]);
    assert_eq!(live.publication_positions(target).unwrap(), vec![(key, 0)]);
    let v = live
        .read(|db, _| {
            assert_eq!(db.fact(key)?, CommitFact::Committed);
            assert_eq!(db.current(id)?, Some(target));
            Ok(db.read_revision(target)?.unwrap())
        })
        .unwrap();
    assert_eq!(v.markup, picture.markup);
    let art = Restored::decode(160, 90, v.markup.as_deref())
        .unwrap()
        .artwork(|_, _, _, _| Rect::default());
    assert!(art.annotated());
    assert_eq!(
        live.image(v.original.as_deref().unwrap()).unwrap(),
        picture.original
    );
    assert_eq!(
        live.image(v.rendered.as_deref().unwrap()).unwrap().unwrap(),
        picture.png
    );
}

#[test]
fn capture_translation_starts_in_a_tip_and_expands_the_same_masked_conversation() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    fixture(address, |base, inbox, system| {
        let queue = jobs::bind();
        let picture = masked();
        let (mut runner, id, key) =
            launch(system.clone(), &picture, shortcut("翻译", Some("日语")));
        assert!(runner.view().tip && runner.view().fields.is_empty());
        absent(&base.store, id, key);
        let server = crate::ai::delivery::tests::serve_twice(listener);
        assert!(runner.start(|| panic!()));
        assert!(!runner.start(|| panic!()));
        assert!(SCANNED.take().is_empty());
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        drain(&mut runner, &inbox);
        let result = runner.view();
        assert!(result.tip && result.actionable);
        assert_eq!(result.answer, "你好！");
        let digest = runner.session.journal.borrow().as_ref().unwrap().turns[0]
            .prompt
            .images[0]
            .id
            .clone()
            .unwrap();
        assert_eq!(base.store.image(&digest).unwrap().unwrap(), picture.png);
        published(&base.store, id, key, &picture);
        assert_eq!(SAVED.take(), [(id, 1)]);
        assert!(runner.command("expand", "", || panic!()));
        assert!(!runner.view().tip);
        assert_eq!(runner.view().frame.id, result.frame.id);
        assert!(runner.command("chat.send", "追问", || panic!()));
        drain(&mut runner, &inbox);
        let requests = server.join().unwrap();
        let content = &requests[0]["messages"][0]["content"];
        assert!(content[0]["text"].as_str().unwrap().contains("日语"));
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(requests[1]["messages"][2]["content"], "追问");
        assert_eq!(system.calls.load(Ordering::SeqCst), 2);
        assert!(queue.is_empty() && SAVED.take().is_empty());
        assert!(runner.close());
        directory::abandon(2);
        jobs::shutdown();
    });
}

#[test]
fn capture_parameters_and_questions_require_their_own_explicit_submit() {
    fixture("http://127.0.0.1:1/v1".into(), |base, _, system| {
        let queue = jobs::bind();
        let picture = masked();
        for (name, tip) in [("翻译", true), ("看图回答", false)] {
            let (mut runner, id, key) = launch(system.clone(), &picture, shortcut(name, None));
            let view = runner.view();
            assert_eq!(view.tip, tip);
            if tip {
                assert_eq!(view.fields[0].id, "language");
            } else {
                assert!(view.frame.can_ask);
            }
            assert!(!runner.start(|| panic!()));
            assert!(runner.close());
            directory::abandon(2);
            absent(&base.store, id, key);
        }
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(queue.is_empty() && SCANNED.take().is_empty());
        jobs::shutdown();
    });
}

#[test]
fn capture_waits_for_recognition_and_never_sends_the_fallback_image_on_failure_or_stop() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    fixture(address, |base, inbox, system| {
        let queue = jobs::bind();
        let picture = masked();
        for (name, stop) in [("OCR fallback", false), ("OCR condition", true)] {
            let (mut runner, id, key) = launch(system.clone(), &picture, shortcut(name, None));
            assert!(runner.view().tip);
            FAIL_SCAN.set(!stop);
            assert!(runner.start(|| panic!()));
            assert!(runner.view().busy && queue.is_empty());
            assert_eq!(SCANNED.take(), picture.png);
            if stop {
                assert!(runner.command("stop", "", || panic!()));
            }
            runner.wake();
            assert!(!runner.view().busy && !runner.view().issue.is_empty());
            assert_eq!(system.calls.load(Ordering::SeqCst), 0);
            assert!(queue.is_empty());
            absent(&base.store, id, key);
            assert!(runner.view().retry);
            assert!(runner.command("retry", "", || panic!()));
            assert_eq!(SCANNED.take(), picture.png);
            // A different model was chosen through the shared chat editor
            // before the delayed OCR callback arrived.
            let frame = runner.view().frame;
            let peer = frame
                .models
                .iter()
                .find(|m| m.id != frame.model_id)
                .unwrap();
            assert!(composer::route(frame.epoch, &frame.id, "chat.model", &peer.id).is_some());
            runner.wake();
            assert!(!runner.view().busy && !runner.view().issue.is_empty());
            assert!(queue.is_empty());
            absent(&base.store, id, key);
            assert!(runner.close());
            directory::abandon(2);
        }
        let (mut runner, id, key) = launch(system.clone(), &picture, shortcut("OCR only", None));
        assert!(runner.start(|| panic!()));
        assert!(runner.view().busy && queue.is_empty());
        assert!(runner.command("expand", "", || panic!()));
        assert_eq!(SCANNED.take(), picture.png);
        runner.wake();
        let server = crate::ai::delivery::tests::serve(listener, 1, false);
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        drain(&mut runner, &inbox);
        assert_eq!(
            server.join().unwrap()[0]["messages"][0]["content"],
            "allowed OCR"
        );
        assert_eq!(SAVED.take(), [(id, 1)]);
        published(&base.store, id, key, &picture);
        assert!(runner.close());
        directory::abandon(2);
        jobs::shutdown();
    });
}

#[test]
fn dismiss_before_submit_has_no_publication_or_call() {
    fixture("http://127.0.0.1:1/v1".into(), |base, _, system| {
        let queue = jobs::bind();
        let (mut runner, id, key) = open(system.clone(), &masked());
        let frame = runner.view().frame;
        let model = frame
            .models
            .iter()
            .find(|m| m.id != frame.model_id)
            .unwrap()
            .id
            .clone();
        assert!(runner.command("chat.model", &model, || panic!()));
        assert_eq!(runner.view().frame.model_id, model);
        assert!(runner.close());
        directory::abandon(2);
        assert!(queue.is_empty());
        absent(&base.store, id, key);
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        jobs::shutdown();
    });
}

#[test]
fn submit_masked_capture_then_cancel_and_retry_ocr_only() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    fixture(address, |base, inbox, system| {
        let queue = jobs::bind();
        let picture = masked();
        let (mut runner, id, key) = open(system.clone(), &picture);
        absent(&base.store, id, key);
        let blocker = base.store.root().join("Images-0001.sqlite");
        std::fs::File::create_new(&blocker).unwrap();
        assert!(runner.command("chat.send", "", || panic!()));
        let failed = Uuid::from_bytes(runner.active().unwrap().bytes);
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        runner.wake();
        assert!(!runner.view().busy && !runner.view().issue.is_empty());
        assert!(runner.view().frame.turns.is_empty() && runner.captures());
        assert_eq!(base.store.commit_fact(failed), Ok(CommitFact::Uncommitted));
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        absent(&base.store, id, key);
        let staged = || {
            base.store
                .read(|db, _| db.image_publication_key(&id.to_string().to_uppercase()))
                .unwrap()
        };
        assert_eq!(staged(), Some(key));
        std::fs::remove_file(blocker).unwrap();
        assert!(runner.command("chat.send", "", || panic!()));
        let cancelled = Uuid::from_bytes(runner.active().unwrap().bytes);
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        published(&base.store, id, key, &picture);
        assert_eq!(staged(), None);
        assert_eq!(SAVED.take(), [(id, 1)]);
        assert!(runner.command("chat.stop", "", || panic!()));
        runner.wake();
        assert!(!runner.captures());
        assert_eq!(
            base.store.commit_fact(cancelled),
            Ok(CommitFact::Uncommitted)
        );
        assert!(runner.view().frame.turns.is_empty());
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        // Invalidate the admission before its registration transaction.
        assert!(runner.command("chat.send", "", || panic!()));
        let refused = Uuid::from_bytes(runner.active().unwrap().bytes);
        let app = DesktopWorkspace::application().unwrap();
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        while runner.view().busy {
            inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            runner.wake();
        }
        assert!(runner.view().frame.turns.is_empty());
        assert_eq!(base.store.commit_fact(refused), Ok(CommitFact::Uncommitted));
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        listener.set_nonblocking(false).unwrap();
        // Inspect registration before the peer can answer, including a lost
        // registration receipt. Neither the save nor the network is mocked.
        thread_local! {
            static BEFORE_KEY: RefCell<Option<(Uuid,Arc<Port>)>> = const { RefCell::new(None) };
            static REGISTERED: RefCell<Option<(Uuid,Uuid)>> = const { RefCell::new(None) };
        }
        BEFORE_KEY.replace(Some((key, system.clone())));
        crate::ai::delivery::AFTER_REGISTRATION.set(Some(|live| {
            let (key, port) = BEFORE_KEY.take().unwrap();
            assert_eq!(port.calls.load(Ordering::SeqCst), 0);
            assert_eq!(live.commit_fact(key), Ok(CommitFact::Committed));
            let row = live
                .read(|db, _| {
                    let rows = db.unfinished_chats()?;
                    assert_eq!(rows.len(), 1);
                    let turn = rows[0].1;
                    let final_key = db.finalization_key(turn)?.unwrap();
                    assert_eq!(db.fact(turn)?, CommitFact::Committed);
                    assert_eq!(db.fact(final_key)?, CommitFact::Uncommitted);
                    Ok((turn, final_key))
                })
                .unwrap();
            assert!(REGISTERED.replace(Some(row)).is_none());
        }));
        let server = crate::ai::delivery::tests::serve(listener.try_clone().unwrap(), 1, false);
        assert!(runner.command("chat.send", "", || panic!()));
        drain(&mut runner, &inbox);
        let view = runner.view();
        assert_eq!(view.frame.turns.len(), 1);
        assert_eq!(view.frame.turns[0].image_count, 0);
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        let turn = Uuid::parse_str(&view.frame.turns[0].id).unwrap();
        base.store
            .read(|db, _| {
                assert_ne!(turn, key);
                assert_eq!(db.fact(turn)?, CommitFact::Committed);
                let final_key = db.finalization_key(turn)?.unwrap();
                assert_eq!(REGISTERED.take(), Some((turn, final_key)));
                assert_ne!(final_key, key);
                assert_ne!(final_key, turn);
                assert_eq!(db.fact(final_key)?, CommitFact::Committed);
                Ok(())
            })
            .unwrap();
        assert!(queue.is_empty());
        assert!(SAVED.take().is_empty());
        published(&base.store, id, key, &picture);
        let request = server.join().unwrap().pop().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert_eq!(request["messages"][0]["content"], "allowed OCR");
        let wire = request.to_string();
        for text in [
            "private OCR",
            "image_url",
            "data:image/",
            "local capture",
            &id.to_string(),
        ] {
            assert!(!wire.contains(text))
        }
        assert!(runner.close());
        directory::abandon(2);
        jobs::shutdown();
    });
}

#[test]
fn ocr_popup_sends_only_the_selected_utf8_fragment_without_saving_a_capture() {
    use crate::{
        capture::recognition, capture::recognition::Delivery, content::Retention, pages::Library,
    };
    use andthen_core::browse::navigation::{Mode, Section};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    const SELECTED: &str = "雪🌿精确选段";
    const BEFORE: &str = "privateprefix甲\0";
    const AFTER: &str = "乙privatesuffix";
    fixture(address, |base, inbox, system| {
        let queue = jobs::bind();
        let ticket = recognition::begin(901, false, false, None, |_| {});
        assert_ne!(ticket, 0);
        let source = format!("{BEFORE}{SELECTED}{AFTER}");
        assert!(recognition::finish_ocr(901, ticket, &source, ""));
        let frame = recognition::frame(901).unwrap();
        let display = source.replace('\0', "␀");
        let start = display.find(SELECTED).unwrap();
        let end = start + SELECTED.len();
        let full = frame.follow_target(&display, Some(0..0)).unwrap();
        assert!(
            frame
                .follow_target(&display, Some(start + 1..end))
                .is_none()
        );
        assert!(
            frame
                .follow_target(&display, Some(start..display.len() + 1))
                .is_none()
        );
        assert!(frame.follow_target("stale", Some(0..0)).is_none());
        let target = frame.follow_target(&display, Some(start..end)).unwrap();
        presenter::install(Some(presenter::Present {
            dismiss: || {},
            open: |request| OPEN.replace(Some(request)).is_none(),
        }));
        let follow = |key: &str| {
            recognition::perform(
                901,
                "chooseAI",
                key,
                "",
                Rect::default(),
                false,
                |_| panic!(),
            )
        };
        assert!(matches!(follow(&full), Delivery::Ignore));
        let Delivery::Opening(ready) = follow(&target) else {
            panic!("OCR handover rejected")
        };
        assert!(ready.try_recv().is_err());
        assert!(recognition::frame(901).is_some());
        presenter::install(None);
        let request = OPEN.take().unwrap();
        let scene = directory::launch(
            2,
            &request.ticket.to_string(),
            false,
            request.template,
            request.arguments,
            request.offer,
        )
        .unwrap();
        let mut runner = Runner::attach(&scene.id, false, scene.tip, system.clone()).unwrap();
        assert!(request.mount.presented(2, runner.view().frame.epoch));
        assert!(ready.try_recv().is_ok());
        recognition::close(901);
        assert!(matches!(follow(&target), Delivery::Ignore));
        assert!(!runner.captures());
        let reference = {
            let batch = runner.session.batch.borrow();
            let input = batch.as_ref().unwrap();
            assert_eq!(input.text.as_deref(), Some(SELECTED));
            let item = input.selection.as_ref().unwrap().single().unwrap();
            assert_eq!(item.retention(), Retention::Session);
            assert_eq!(
                item.range(),
                Some(BEFORE.len()..BEFORE.len() + SELECTED.len())
            );
            item.reference()
        };
        let template = runner.view().choices[0].0.clone();
        assert!(runner.command("choose", &template, || panic!()));
        assert!(runner.command("run", r#"{"language":"日语"}"#, || panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        assert!(queue.is_empty());
        let conversation = runner.session.id;
        assert!(runner.close());
        directory::abandon(2);
        let restored = Session::new(conversation);
        assert!(restored.reopen(&base.store, false, |_| String::new()));
        let journal = restored.journal.borrow();
        let turns = &journal.as_ref().unwrap().turns;
        assert_eq!(turns.len(), 1);
        let turn = &turns[0];
        assert_eq!(turn.answer, "你好！");
        assert!(turn.prompt.images.is_empty());
        let saved = serde_json::to_string(turn.as_ref()).unwrap();
        assert!(saved.contains(SELECTED));
        assert!(!saved.contains("privateprefix") && !saved.contains("privatesuffix"));
        base.store
            .read(|db, _| {
                assert!(db.current(reference.id())?.is_none());
                let answer = db.current(Uuid::parse_str(&turn.id).unwrap())?.unwrap();
                assert_eq!(
                    db.read_revision(answer)?.unwrap().text.as_deref(),
                    Some("你好！")
                );
                assert!(db.input_details(answer)?.is_empty());
                Ok(())
            })
            .unwrap();
        let library = Library::default();
        library.local_dates(|_| Default::default(), |_, _| 0.);
        let read = || {
            let query = library
                .request_page(base.store.clone(), Mode::Refresh, false)
                .unwrap()
                .unwrap();
            assert!(
                library
                    .accept_page(query.recv_blocking().unwrap())
                    .unwrap()
                    .accepted
            );
            library.frame().unwrap().cards.len()
        };
        library.visit(Section::Images, None);
        library.reset_filter();
        assert_eq!(read(), 0);
        library.visit(Section::Conversations, None);
        library.reset_filter();
        for (needle, count) in [
            (SELECTED, 1),
            ("你好", 1),
            ("privateprefix", 0),
            ("privatesuffix", 0),
        ] {
            assert!(library.set_query(needle.into()));
            assert_eq!(read(), count, "{needle}");
        }
        jobs::shutdown();
    });
    let request = server.join().unwrap().pop().unwrap();
    let wire = request.to_string();
    assert!(wire.contains(SELECTED));
    for value in ["privateprefix", "privatesuffix", "data:image/", "image_url"] {
        assert!(!wire.contains(value));
    }
}

#[test]
fn retry_unregistered_capture_does_not_read_a_new_clipboard() {
    fixture("http://127.0.0.1:1/v1".into(), |_, _, system| {
        let queue = jobs::bind();
        let (mut runner, _, _) = launch(system, &masked(), shortcut("Clipboard image", None));
        assert!(runner.start(|| Some(Clipboard {
            text: Some("frozen".to_string()),
            ..Default::default()
        })));
        assert!(runner.view().busy);
        assert!(runner.command("stop", "", || panic!()));
        assert!(runner.view().retry);
        assert!(runner.command("retry", "", || panic!("a retry must not reread")));
        assert!(runner.view().busy);
        assert_eq!(
            runner
                .draft_retry
                .as_ref()
                .unwrap()
                .1
                .as_ref()
                .unwrap()
                .text
                .as_deref(),
            Some("frozen")
        );
        assert!(runner.command("stop", "", || panic!()));
        assert!(runner.close());
        directory::abandon(2);
        drop(queue);
        jobs::shutdown();
    });
}
