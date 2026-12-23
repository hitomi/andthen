use super::*;
use crate::delivery;
use crate::{pins::registry::managed as pins, workspace::Application};
use andthen_core::{Point, Rect};
use andthen_storage::live::Live;
use std::cell::Cell;
use std::{fs, path::PathBuf};

thread_local! {
    static OPENED:RefCell<Vec<String>>=const{RefCell::new(vec![])};
    static SAMPLING:Cell<bool>=const{Cell::new(false)};
    static REJECT:Cell<bool>=const{Cell::new(false)};
    static OFFLINE:Cell<bool>=const{Cell::new(false)};
}
struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        jobs::shutdown();
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Sandbox {
    fn new() -> Self {
        OPENED.take();
        let path = std::env::temp_dir().join(format!("pin-action-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn library(&self) -> PathBuf {
        self.0.join("library")
    }
    fn reconnect(&self) {
        fs::rename(self.0.join("unmounted"), self.library()).unwrap();
    }
}
fn attach() {
    pins::attach(pins::Host {
        screens: || {
            vec![pins::Monitor::new(
                "screen".into(),
                Rect::new(0., 0., 1200., 800.),
                Rect::new(0., 0., 1200., 800.),
            )]
        },
        mouse: || Point::new(400., 320.),
        english: || true,
        checkpoint: |_| true,
        refresh: |_| {},
        open: |id| {
            OPENED.with_borrow_mut(|v| v.push(id.into()));
            if REJECT.take() {
                pins::failed(id);
                return true;
            }
            if OFFLINE.take() {
                let store = DesktopWorkspace::application().unwrap().store().unwrap();
                fs::rename(store.root(), store.root().with_file_name("unmounted")).unwrap();
            }
            SAMPLING.set(pins::mounted(id));
            true
        },
    });
    assert!(pins::restore_workspace());
}
fn action(app: &Application, input: &Selection, op: Builtin) -> Subscription {
    let choice = app
        .tasks
        .menu(input)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(op))
        .unwrap();
    assert_eq!(choice.offer.status, Status::Ready);
    app.tasks
        .invoke(Uuid::new_v4(), &choice, HashMap::new())
        .unwrap()
}
fn pump(queue: &async_channel::Receiver<jobs::Job>) {
    while let Ok(job) = queue.try_recv() {
        jobs::drive(job).unwrap();
    }
}
fn restored(id: &str) -> Selection {
    let request = pins::SelectionRequest::new(id).unwrap();
    let worker = request.clone();
    let material = std::thread::spawn(move || worker.selection())
        .join()
        .unwrap()
        .unwrap();
    assert!(request.current());
    assert_eq!(material.retention(), Retention::Session);
    assert!(pins::view(id).unwrap().note.is_none());
    material
}

#[test]
fn a_pin_rechecks_deletion_and_recovery_writes_through_the_mount() {
    use crate::input::incoming::Imported;
    let directory = Sandbox::new();
    let _queue = jobs::bind();
    let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    attach();
    let tasks = &app.tasks;
    {
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        let input = app
            .begin_persistent_import(&grant, Uuid::new_v4())
            .unwrap()
            .read(|| Ok(Imported::Text("private".into())))
            .unwrap()
            .selection(&app)
            .unwrap();
        let caps = tasks.capabilities();
        let choice = tasks
            .menu(&input)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::Pin))
            .unwrap();
        assert_eq!(choice.offer.status, Status::Ready);
        let batch = tasks
            .begin_delivery(Uuid::new_v4(), &choice, input.clone(), &caps)
            .unwrap();
        let transfer = batch.prepare(0).unwrap();
        grant.revoke();
        assert!(tasks.owns(&input));
        let held = tasks
            .before_delete(&[input.single().unwrap().reference().id()])
            .unwrap();
        assert!(
            Operation::delivery(Delivery::Pin)
                .preflight_each(&input, &caps)
                .is_err()
        );
        assert_ne!(
            tasks.preflight_choice(&choice, &HashMap::new()),
            Status::Ready
        );
        assert!(tasks.pin_at(input, None).is_err());
        let result = jobs::runtime()
            .unwrap()
            .block_on(transfer.mount(|_| panic!("revoked pin mounted")));
        assert!(matches!(result, Err(Error::Stale)));
        assert!(OPENED.take().is_empty());
        let [pending] = tasks.pending()[..] else {
            panic!("expected failed pin")
        };
        // An interrupted durable transfer first needs to record the failure.
        // A retry of this receipt cannot mount a window.
        assert!(pending.is_receipt() && !pending.is_unknown());
        assert!(tasks.retry_delivery(pending, &caps).is_err());
        tasks.retry(pending).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let pending = loop {
            if let Some(pending) = tasks.pending().into_iter().next() {
                break pending;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert!(!pending.can_retry() && !pending.is_unknown());
        assert!(tasks.retry_delivery(pending, &caps).is_err());
        assert!(OPENED.take().is_empty());
        drop(held);
        let restored = tasks.pending()[0];
        assert!(restored.retries_delivery(Delivery::Pin));
        tasks.abandon(restored).unwrap();
        tasks.release(batch.id());
    }
    let input = tasks.temporary("temporary", Origin::Selection);
    let choice = tasks
        .menu(&input)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::Pin))
        .unwrap();
    let batch = tasks
        .begin_delivery(
            Uuid::new_v4(),
            &choice,
            input.clone(),
            &tasks.capabilities(),
        )
        .unwrap();
    let transfer = batch.prepare(0).unwrap();
    tasks.set_library_writable(false).unwrap();
    assert!(tasks.pin_at(input, None).is_err());
    tasks.set_library_writable(true).unwrap();
    let result = jobs::runtime()
        .unwrap()
        .block_on(transfer.mount(|_| panic!("old pin authority restored")));
    assert!(matches!(result, Err(Error::Stale)));
    tasks.release(batch.id());
    for pending in tasks.pending() {
        tasks.abandon(pending).unwrap();
    }
}

#[test]
fn explicit_copy_of_an_import_can_retry_after_disconnect_and_reopen() {
    use crate::input::incoming::Imported;
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let caps = Capabilities {
        clipboard_write: true,
        ..Default::default()
    };
    let (source, ticket) = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let app = Application::new(db);
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        let input = app
            .begin_persistent_import(&grant, Uuid::new_v4())
            .unwrap()
            .read(|| Ok(Imported::Text("source-owned".into())))
            .unwrap()
            .selection(&app)
            .unwrap();
        let ticket = Uuid::new_v4();
        let source = input.single().unwrap().clone();
        let batch = app
            .tasks
            .reserve_clipboard(ticket, Builtin::Copy, input)
            .unwrap();
        let fail = |batch: Batch| {
            batch
                .prepare(0)
                .unwrap()
                .dispatch(|_, _| ((), Outcome::Failed))
                .unwrap()
                .1
                .settle()
                .unwrap()
        };
        fail(batch);
        let retry = app
            .tasks
            .retry_delivery(app.tasks.pending()[0], &caps)
            .unwrap();
        fail(retry);
        let [failure] = app.tasks.pending()[..] else {
            panic!("expected failed copy")
        };
        assert!(failure.can_retry());
        grant.revoke();
        assert!(app.tasks.pending()[0].can_retry());
        let _hold = app.tasks.before_delete(&[source.reference().id()]).unwrap();
        assert!(!app.tasks.pending()[0].can_retry());
        assert!(app.tasks.retry_delivery(failure, &caps).is_err());
        (source, ticket)
    };
    let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
    let app = Application::new(db.clone());
    app.tasks.restore_deliveries(true);
    pump(&queue);
    let [failure] = app.tasks.pending()[..] else {
        panic!("receipt lost")
    };
    assert!(!failure.is_unknown() && failure.can_retry());
    let fresh = app
        .tasks
        .reader()
        .unwrap()
        .select_member(source.reference(), source.event(), source.member(), None)
        .unwrap();
    assert!(
        db.prepare_materials(ticket, 0, 3, Delivery::Copy, &fresh, true)
            .is_err()
    );
    let saved = db.read(|db, _| db.pending_deliveries()).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].outcome, saved[0].attempt), (Outcome::Failed, 2));
    assert!(!saved[0].requires_source);
    let retry = app.tasks.retry_delivery(failure, &caps).unwrap();
    retry
        .prepare(0)
        .unwrap()
        .dispatch(|_, item| {
            assert_eq!(item.text(), Some("source-owned"));
            ((), Outcome::Confirmed)
        })
        .unwrap()
        .1
        .settle()
        .unwrap();
    jobs::runtime().unwrap().block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while app.tasks.blocks_close() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
    });
    assert!(app.tasks.pending().is_empty());
    assert!(db.read(|db, _| db.pending_deliveries()).unwrap().is_empty());
}

#[test]
fn two_private_pins_settle_first_frames_and_retry_recovery_without_another_mount() {
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let instances = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach();
        let revision = db.revision();
        let png = crate::qr::Artwork::encode("private", 256)
            .unwrap()
            .into_png();
        let masks = crate::input::archive::encode_seal(&[Rect::new(0., 0., 0.5, 1.)]).unwrap();
        let input = app
            .tasks
            .reader()
            .unwrap()
            .temporary_image(png, Some(masks.into()), Origin::Operation)
            .unwrap();
        OFFLINE.set(true);
        let first = action(&app, &input, Builtin::Pin);
        pump(&queue);
        assert_eq!(
            first.snapshot().unwrap().deliveries[0].outcome,
            delivery::Outcome::Confirmed
        );
        let recovery = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.handled_by(&crate::pins::registry::managed::REPAIR))
            .unwrap();
        assert!(app.tasks.blocks_close());
        directory.reconnect();
        REJECT.set(true);
        let second = action(&app, &input, Builtin::Pin);
        drop(input);
        drop(first);
        pump(&queue);
        assert_eq!(
            second.snapshot().unwrap().deliveries[0].outcome,
            delivery::Outcome::Failed
        );
        let retry = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.retries_delivery(Delivery::Pin))
            .unwrap();
        assert!(app.tasks.retry(retry).unwrap().is_none());
        assert!(app.tasks.retry(retry).is_err());
        pump(&queue);
        let receipts = second.snapshot().unwrap().deliveries;
        assert_eq!(receipts[0].outcome, delivery::Outcome::Confirmed);
        assert_eq!(receipts[0].attempt, 2);
        assert!(app.tasks.blocks_close());
        app.tasks.retry(recovery).unwrap();
        assert!(app.tasks.retry(recovery).is_err());
        pump(&queue);
        assert!(app.tasks.pending().is_empty());
        assert!(!app.tasks.blocks_close());
        assert_eq!(db.revision(), revision);
        let mounted = OPENED.take();
        assert_eq!(mounted.len(), 3);
        assert!(pins::view(&mounted[1]).is_none());
        let ids = [mounted[0].clone(), mounted[2].clone()];
        assert_ne!(ids[0], ids[1]);
        assert!(pins::checkpoint_workspace());
        for id in &ids {
            pins::failed(id);
        }
        ids
    };
    {
        let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db);
        let app = DesktopWorkspace::application().unwrap();
        attach();
        assert_eq!(OPENED.take().len(), 2);
        app.tasks.connect(Devices {
            video: None,
            clipboard_layout: crate::input::output::Layout::Mac,
            codes: None,
            copy_intent: || panic!("unexpected write"),
            write: |_, _, _| panic!("unexpected write"),
            recognize: |_, mask, complete| {
                assert!(mask.is_some());
                complete(Ok(Rc::from("visible")));
                Box::new(|| {})
            },
        });
        for id in &instances {
            let input = restored(id);
            let task = action(&app, &input, Builtin::RecognizeText);
            pump(&queue);
            let result = task
                .snapshot()
                .unwrap()
                .ready
                .unwrap()
                .single()
                .unwrap()
                .clone();
            assert_eq!(result.text(), Some("visible"));
            assert_eq!(result.retention(), Retention::Session);
            let save = action(&app, &result.into(), Builtin::SaveSelected);
            pump(&queue);
            let State::Complete(saved) = save.snapshot().unwrap().state else {
                panic!("missing independent save")
            };
            assert_eq!(saved.single().unwrap().retention(), Retention::Library);
        }
        let frame = pins::SelectionRequest::new(&instances[0]).unwrap();
        assert!(pins::remove(&instances[0]));
        pins::mounted(&instances[0]);
        pump(&queue);
        assert!(!frame.current());
        assert!(pins::checkpoint_workspace());
        pins::failed(&instances[1]);
    }
    let _desktop =
        DesktopWorkspace::isolated(Live::open(&directory.library(), true, 1 << 20).unwrap());
    attach();
    assert_eq!(OPENED.take(), [instances[1].clone()]);
    assert!(pins::remove(&instances[1]));
    pump(&queue);
}

#[test]
fn video_repair_writes_only_the_missing_copy_and_reopens_at_the_same_playhead() {
    use crate::recording::media::playback::{Decode, Head, Job};
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let path = directory.0.join("external.mp4");
    fs::write(&path, b"synthetic video").unwrap();
    let head = Head {
        seconds: 3.75,
        muted: true,
        looping: true,
    };
    let id = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach();
        let revision = db.revision();
        let video = Job::external(path.to_str().unwrap().to_owned(), true)
            .inspect(|_, _, _| {
                Some(Decode {
                    width: 320.,
                    height: 240.,
                    cover: vec![],
                })
            })
            .unwrap()
            .file()
            .unwrap();
        // Disconnect only the library just before the host confirms the
        // first frame. The verified movie remains accessible throughout.
        OFFLINE.set(true);
        let runtime = jobs::runtime().unwrap();
        let receipt = runtime.block_on(video.pin(head, None)).unwrap();
        pump(&queue);
        runtime.block_on(receipt.mounted()).unwrap();
        let [id] = OPENED.take().try_into().unwrap();
        let assert_mounted = || {
            let deliveries = receipt.snapshot().unwrap().deliveries;
            assert_eq!(deliveries.len(), 1);
            assert_eq!(deliveries[0].outcome, delivery::Outcome::Confirmed);
            assert_eq!(deliveries[0].attempt, 1);
            assert_eq!(pins::movie(&id).unwrap().head().seconds, head.seconds);
        };
        assert_mounted();
        assert!(app.tasks.blocks_close());
        let pending = app.tasks.pending();
        assert_eq!(pending.len(), 1);
        let repair = pending[0];
        assert!(repair.handled_by(&pins::REPAIR));
        directory.reconnect();
        let copies = || db.read(|db, _| db.pin_snapshot()).unwrap().instances;
        assert!(copies().is_empty());
        assert!(app.tasks.retry(repair).unwrap().is_none());
        assert!(app.tasks.retry(repair).is_err());
        pump(&queue);
        assert_mounted();
        assert!(OPENED.take().is_empty());
        assert!(app.tasks.pending().is_empty());
        assert!(!app.tasks.blocks_close());
        assert_eq!(db.revision(), revision);
        let saved = copies();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].key, id.as_bytes());
        // Do not checkpoint again. The retry itself must have persisted it.
        pins::failed(&id);
        id
    };
    let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    attach();
    assert_eq!(OPENED.take(), std::slice::from_ref(&id));
    let movie = pins::movie(&id).unwrap();
    assert_eq!(movie.path(), path.to_str().unwrap());
    assert_eq!(movie.head().seconds, head.seconds);
    assert!(movie.head().muted && movie.head().looping);
    assert_eq!(
        restored(&id).single().unwrap().files().unwrap()[0].path,
        path
    );
    assert!(pins::remove(&id));
    pump(&queue);
    assert!(
        db.read(|db, _| db.pin_snapshot())
            .unwrap()
            .instances
            .is_empty()
    );
    assert_eq!(fs::read(path).unwrap(), b"synthetic video");
}

#[test]
fn delete_waits_for_each_recovery_copy_then_each_pin_uses_only_its_frozen_text() {
    use crate::removal::{Receipt, Reply, Scope, Step};
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let (instances, original) = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach();
        let reader = app.tasks.reader().unwrap();
        let source = reader
            .begin(Origin::Authored, access::Intent::Confirm)
            .unwrap()
            .text("private note", None, None, 0)
            .unwrap();
        let reference = source.single().unwrap().reference();
        let rows = [reference.id().into_bytes()];
        let remove = || {
            let ticket = Uuid::new_v4().into_bytes();
            let mut port = |step: Step, _| Reply {
                token: ticket,
                failed: step == Step::PreservePins
                    && !pins::preserve(&app.pins, &rows.into_iter().collect()),
                ..Default::default()
            };
            assert_eq!(
                app.removals.prepare(Scope::Selection, &rows, &mut port),
                Receipt::Prepared
            );
            app.removals.confirm(
                app.library.drafts(),
                &rows,
                Some(ticket),
                Some(ticket),
                &mut port,
            )
        };
        let task = action(&app, &source, Builtin::Pin);
        pump(&queue);
        assert_eq!(
            task.snapshot().unwrap().deliveries[0].outcome,
            delivery::Outcome::Confirmed
        );
        OFFLINE.set(true);
        let second = action(&app, &source, Builtin::Pin);
        pump(&queue);
        assert_eq!(
            second.snapshot().unwrap().deliveries[0].outcome,
            delivery::Outcome::Confirmed
        );
        directory.reconnect();
        assert_eq!(remove(), Receipt::Failed);
        assert!(source.valid());
        let accounting = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.is_receipt())
            .unwrap();
        app.tasks.retry(accounting).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while second.snapshot().unwrap().deliveries[0].pending_record {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let recovery = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.handled_by(&crate::pins::registry::managed::REPAIR))
            .unwrap();
        app.tasks.retry(recovery).unwrap();
        pump(&queue);
        assert_eq!(remove(), Receipt::Committed);
        assert!(!source.valid());
        let ids = OPENED.take();
        assert_eq!(ids.len(), 2);
        assert!(pins::checkpoint_workspace());
        for id in &ids {
            pins::failed(id);
        }
        (ids, reference)
    };
    let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach();
    assert_eq!(OPENED.take().len(), 2);
    for id in instances {
        let input = restored(&id);
        let selected = input.single().unwrap();
        assert_eq!(selected.text(), Some("private note"));
        assert_ne!(selected.reference(), original);
        let save = action(&app, &input, Builtin::SaveSelected);
        pump(&queue);
        let State::Complete(result) = save.snapshot().unwrap().state else {
            panic!("missing save")
        };
        assert_ne!(result.single().unwrap().reference(), original);
        assert!(pins::remove(&id));
        pump(&queue);
    }
    assert!(
        db.read(|db, _| db.read_revision(original))
            .unwrap()
            .is_none()
    );
}

#[test]
fn pin_conversion_retries_the_same_note_and_restores_its_edit_binding() {
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let (pin, note) = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach();
        assert!(pins::pin_text_observed(
            "a private pin".into(),
            None,
            None,
            Box::new(pins::report_mount)
        ));
        let pin = OPENED.take().pop().unwrap();
        assert!(pins::checkpoint_workspace());
        // Drain the initial pin recovery receipt before isolating the two
        // jobs for conversion (publish, then bind the confirmed note).
        pump(&queue);
        assert!(pins::command(&pin, "convert", ""));
        assert!(!pins::command(&pin, "convert", ""));
        fs::rename(directory.library(), directory.0.join("unmounted")).unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        directory.reconnect();
        assert!(jobs::drive(queue.try_recv().unwrap()).is_err());
        assert!(pins::view(&pin).unwrap().note.is_none());
        let pending = app
            .tasks
            .pending()
            .into_iter()
            .find_map(|p| p.execution())
            .unwrap();
        assert!(pins::command(&pin, "convert", ""));
        assert!(matches!(app.tasks.observe(pending), Some(State::Running)));
        pump(&queue);
        let view = pins::view(&pin).unwrap();
        assert!(view.editing);
        let note = view.note.unwrap();
        let reference = ContentRef::new(Uuid::parse_str(&note).unwrap(), 1).unwrap();
        assert!(db.read(|db, _| db.inputs(reference)).unwrap().is_empty());
        assert!(app.tasks.pending().is_empty());
        assert!(pins::checkpoint_workspace());
        pins::failed(&pin);
        (pin, note)
    };
    let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db);
    attach();
    assert_eq!(OPENED.take(), std::slice::from_ref(&pin));
    assert_eq!(pins::view(&pin).unwrap().note, Some(note));
    assert!(pins::remove(&pin));
    pump(&queue);
}

#[test]
fn ocr_range_pins_and_retries_the_same_note_after_reselection_and_reopen() {
    use crate::{
        capture::recognition::{self, Delivery as Readout},
        input::output::Write,
    };
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let rt = jobs::runtime().unwrap();
    let (pin, middle, last) = {
        let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(db);
        let app = DesktopWorkspace::application().unwrap();
        attach();
        const TEXT: &str = "甲乙丙";
        let ticket = recognition::begin(107, false, false, None, |_| {});
        assert!(recognition::finish_ocr(107, ticket, TEXT, ""));
        let frame = recognition::frame(107).unwrap();
        let select = |range| frame.follow_target(TEXT, Some(range)).unwrap();
        let act = |op, id: &str| {
            recognition::perform(107, op, id, "", Rect::default(), true, |text| {
                assert_eq!(text, TEXT);
                Write::Published {
                    generation: 2,
                    application: None,
                }
            })
        };
        let key = select(3..6);
        let Readout::Process(input) = act("process", &key) else {
            panic!()
        };
        let copied = frame.copy_fragment(0, TEXT, 3..6).unwrap();
        assert!(input.same_inputs(&copied));
        let copy = rt.block_on(app.copy_selected_text(&copied, |text| {
            assert_eq!(text, "乙");
            Write::Published {
                generation: 1,
                application: None,
            }
        }));
        assert_eq!(copy.outcome(), Outcome::Confirmed);
        let original = format!("{}/0", frame.id);
        assert!(matches!(
            act("copy", &original),
            Readout::Copy(Outcome::Confirmed)
        ));
        for op in ["note", "pin"] {
            assert!(matches!(act(op, &original), Readout::Ignore));
        }
        pump(&queue);

        let Readout::Saving(first) = act("note", &key) else {
            panic!()
        };
        fs::rename(directory.library(), directory.0.join("unmounted")).unwrap();
        pump(&queue);
        directory.reconnect();
        assert!(rt.block_on(first.receipt()).is_err());
        let [pending] = app.tasks.pending()[..] else {
            panic!()
        };
        let execution = pending.execution().unwrap();

        let Readout::Pinning(mounted) = act("pin", &key) else {
            panic!()
        };
        assert!(matches!(act("pin", &key), Readout::Ignore));
        let other = select(6..9);
        for op in ["note", "pin"] {
            assert!(matches!(act(op, &key), Readout::Ignore));
        }
        let Readout::Saving(last) = act("note", &other) else {
            panic!()
        };
        pump(&queue);
        rt.block_on(mounted.mounted()).unwrap();
        assert!(frame.selected_input(&key).is_none());
        let last = rt.block_on(last.receipt()).unwrap();
        assert_eq!(app.tasks.pending(), [pending]);
        let retry = select(3..6);
        assert_ne!(key, retry);
        let Readout::Saving(middle) = act("note", &retry) else {
            panic!()
        };
        assert!(matches!(app.tasks.observe(execution), Some(State::Running)));
        let _ = select(0..3);
        pump(&queue);
        let middle = rt.block_on(middle.receipt()).unwrap();
        assert!(frame.selected_input(&retry).is_none());
        assert!(matches!(act("note", &select(3..6)), Readout::Ignore));
        assert!(app.tasks.pending().is_empty());
        recognition::close(107);
        let [pin] = OPENED.take().try_into().unwrap();
        assert!(pins::checkpoint_workspace());
        pins::failed(&pin);
        (pin, middle, last)
    };
    let db = Live::open(&directory.library(), true, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    attach();
    assert_eq!(OPENED.take(), std::slice::from_ref(&pin));
    assert_eq!(restored(&pin).single().unwrap().text(), Some("乙"));
    db.read(|db, _| {
        for (note, text) in [(middle, "乙"), (last, "丙")] {
            assert_eq!(db.read_revision(note)?.unwrap().text.as_deref(), Some(text));
        }
        Ok(())
    })
    .unwrap();
    assert!(pins::remove(&pin));
    pump(&queue);
}

mod gestures;
mod shortcuts;
