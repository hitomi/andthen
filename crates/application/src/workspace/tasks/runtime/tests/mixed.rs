//! One live workspace, with no observers left on the ordinary executions.
//! The AI session owns its own finalization outside the pending actions list.
use super::*;
use crate::{
    ai::{delivery::System, directory, runner::Runner},
    input::output::{Receipt, Write},
    pins::registry::managed as pins,
    preferences::Profile,
    workspace::{Exit, Probe},
};
use andthen_core::{Point, Rect};
use serde_json::json;
use std::{net::TcpListener, sync::mpsc, time::Duration};

thread_local! {
    static MOUNTS: Cell<usize> = const { Cell::new(0) };
    static CANCEL_EXIT: Cell<bool> = const { Cell::new(false) };
}

fn exit(code: i32) -> bool {
    code < Probe::Busy as i32 && !(code == Exit::Confirm as i32 && CANCEL_EXIT.take())
}

fn attach_pins() {
    pins::attach(pins::Host {
        screens: || {
            let frame = Rect::new(0., 0., 1200., 800.);
            vec![pins::Monitor::new("screen".into(), frame, frame)]
        },
        mouse: || Point::new(400., 320.),
        english: || true,
        checkpoint: |_| true,
        refresh: |_| {},
        open: |id| {
            MOUNTS.set(MOUNTS.get() + 1);
            pins::mounted(id);
            true
        },
    });
    assert!(pins::restore_workspace());
}

struct Port {
    notify: mpsc::Sender<()>,
    calls: AtomicUsize,
}
impl System for Port {
    fn inline(&self, _: usize) -> Option<Vec<u8>> {
        panic!("unexpected image")
    }
    fn convert(&self, _: &[u8]) -> Result<Option<Vec<u8>>, String> {
        panic!("unexpected image")
    }
    fn time_label(&self, _: f64) -> String {
        "10:45".into()
    }
    fn key(&self, _: Uuid, endpoint: &str) -> Result<String, String> {
        assert!(endpoint.starts_with("http://127.0.0.1:"));
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(String::new())
    }
    fn wake(&self) {
        let _ = self.notify.send(());
    }
}

fn stage_answer(
    root: &Sandbox,
    app: &Application,
    listener: TcpListener,
) -> (Rc<RefCell<Runner>>, Arc<Port>) {
    let peer = crate::ai::delivery::tests::serve(listener, 1, false);
    let ticket = directory::stage_blank().unwrap();
    let scene = directory::open_draft(1, &ticket, false, None).unwrap();
    let (notify, inbox) = mpsc::channel();
    let port = Arc::new(Port {
        notify,
        calls: AtomicUsize::new(0),
    });
    let runner = Runner::attach(&scene.id, false, false, port.clone()).unwrap();
    let runner = app.conversations.activate(1, runner).unwrap();
    assert!(
        runner
            .borrow_mut()
            .command("chat.send", "mixed", || panic!())
    );
    let wake = || {
        inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        runner.borrow_mut().wake();
    };
    // Preparation and credential lookup must both complete online. The driver
    // pulls the HTTP response separately, after registration has committed.
    wake();
    wake();
    assert_eq!(runner.borrow().view().frame.turns.len(), 1);
    root.offline(|| {
        while runner.borrow().view().busy {
            wake();
        }
    });
    let view = runner.borrow().view();
    assert_eq!(view.frame.turns[0].answer.as_str(), "你好！");
    let bodies = peer.join().unwrap();
    assert_eq!(bodies[0]["messages"][0]["content"], "mixed");
    assert!(view.unsaved);
    assert!(!runner.borrow_mut().close());
    (runner, port)
}

fn pump(queue: &async_channel::Receiver<jobs::Job>) {
    while let Ok(job) = queue.try_recv() {
        jobs::drive(job).unwrap();
    }
}

#[test]
fn mixed_repairs_keep_their_original_effects_and_ai_vote_until_finalization() {
    // Each owner must veto closure on its own, even if every other item has
    // settled. The conversation directory has a separate switch/exit vote.
    for rotation in 0..6 {
        exercise_repairs(rotation);
    }
}

fn exercise_repairs(rotation: usize) {
    let root = Sandbox::new();
    let app = Rc::new(root.open(false));
    let db = app.store().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let model = Uuid::new_v4();
    let settings = json!({
        "services":[{"id":Uuid::new_v4(),"name":"回环","address":format!("http://{}/v1", listener.local_addr().unwrap()),
            "models":[{"id":model,"name":"local","contextCharacters":4096,"maxImages":0}]}],
        "language":"简体中文","templates":[],"defaultModelID":model
    });
    db.write(|db| db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap()))
        .unwrap();
    app.preferences
        .get_or_init(|| Rc::new(Profile::open(&root.0.join("options"))))
        .remember(true);
    let mut desktop =
        DesktopWorkspace::adopt(app.clone(), root.0.clone(), false, |_, _| true, exit).unwrap();
    let generation = DesktopWorkspace::generation().unwrap();
    let queue = jobs::bind();
    let tasks = &app.tasks;
    attach_pins();
    let (runner, port) = stage_answer(&root, &app, listener);
    let frame = runner.borrow().view().frame;
    let turn = Uuid::parse_str(&frame.turns[0].id).unwrap();
    let final_key = db.read(|db, _| db.finalization_key(turn)).unwrap().unwrap();
    assert!(db.receipt(final_key).unwrap().is_none());

    let board = copy(tasks, stored(tasks, "board"));
    let save = app
        .save_selection(tasks.temporary("note", Origin::Selection))
        .unwrap();
    let note_id = save.id();
    let pin = tasks
        .pin_at(tasks.temporary("pin", Origin::Selection), None)
        .unwrap();
    let shot = app.accept_capture(sample_png(32), None).unwrap();
    let shot_id = shot.id;
    let grant = app.authorize_import(Uuid::new_v4()).unwrap();
    let event = Uuid::new_v4();
    let import = app.begin_persistent_import(&grant, event).unwrap();
    let mut writes = 0;
    let import_key = root.offline(|| {
        let (history, report) = board
            .dispatch(|_, item| {
                let receipt = app.copy_output(item.text().unwrap(), |text| {
                    assert_eq!(text, "board");
                    writes += 1;
                    Write::Published {
                        generation: 51,
                        application: Some("org.andthen.test".into()),
                    }
                });
                let outcome = receipt.outcome();
                (receipt, outcome)
            })
            .unwrap();
        let Receipt::Recording(recorded) = history else {
            panic!("missing clipboard observation")
        };
        assert!(!recorded.recv_blocking().unwrap());
        assert!(report.settle().is_err());
        assert!(jobs::runtime().unwrap().block_on(shot.ensure()).is_err());
        let Err(Error::ImportPending(key)) =
            import.read(|| Ok(crate::input::incoming::Imported::Text("import".into())))
        else {
            panic!("missing intake")
        };
        pump(&queue);
        key
    });
    let snapshot = save.snapshot().unwrap();
    assert_eq!(snapshot.persistence, Persistence::Pending);
    let (note_key, _) = snapshot
        .ready
        .unwrap()
        .single()
        .unwrap()
        .publication()
        .unwrap();
    assert_eq!(
        pin.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Confirmed
    );
    drop((save, pin, shot));

    // A dropped retry leaves a new ticket for the same note. The old one
    // cannot take that job or discard its material after all views close.
    let stale = tasks
        .pending()
        .into_iter()
        .find(|p| p.execution() == Some(note_id))
        .unwrap();
    drop(tasks.retry(stale).unwrap().unwrap());
    drop(queue.try_recv().unwrap());
    assert!(tasks.retry(stale).is_err() && tasks.abandon(stale).is_err());
    let tickets = tasks.pending();
    assert_eq!(tickets.len(), 6, "{tickets:?}");
    let find = |pred: &dyn Fn(&Pending) -> bool| *tickets.iter().find(|p| pred(p)).unwrap();
    let note = find(&|p| p.execution() == Some(note_id));
    let intake = find(&|p| p.key == import_key);
    let history = find(&|p| p.handled_by(&crate::input::archive::order::REPAIR));
    let capture = find(&|p| p.handled_by(&crate::capture::first::REPAIR));
    let pin = find(&|p| p.handled_by(&pins::REPAIR));
    let receipt = find(&|p| p.is_receipt());
    assert!(tasks.abandon(pin).is_err());
    assert!(tasks.retry_delivery(receipt, &caps()).is_err());
    assert!(app.conversations.blocks_switch());
    let next = Sandbox::new();
    let replacement = Rc::new(next.open(false));
    let refuse_switch = |desktop: &mut DesktopWorkspace| {
        assert!(
            desktop
                .replace(replacement.clone(), false, || panic!(
                    "must not publish a switch"
                ))
                .is_none()
        );
        assert_eq!(DesktopWorkspace::generation(), Some(generation));
    };
    refuse_switch(&mut desktop);
    let vote = tasks.close_vote().unwrap();
    for &item in &tickets {
        assert!(item.can_retry() && !item.needs_folder());
        assert_eq!(item.can_abandon(), item != pin);
        assert!(tasks.retry(item).is_err() && tasks.abandon(item).is_err());
        assert!(replacement.tasks.retry(item).is_err() && replacement.tasks.abandon(item).is_err());
    }
    drop(vote);
    let mut expected = tickets;
    let mut order = [note, intake, history, capture, pin, receipt];
    order.rotate_left(rotation);
    for item in order {
        assert!(tasks.blocks_close());
        assert!(!DesktopWorkspace::should_terminate());
        assert_eq!(tasks.pending(), expected);
        let retry = tasks.retry(item).unwrap();
        assert_eq!(retry.as_ref().map(Subscription::id), item.execution());
        drop(retry);
        if item == receipt {
            settle_async(tasks);
        } else {
            pump(&queue);
        }
        expected.retain(|p| *p != item);
        assert_eq!(tasks.pending(), expected);
        assert!(tasks.retry(item).is_err() && tasks.abandon(item).is_err());
        assert!(app.conversations.blocks_switch());
        assert!(runner.borrow().view().unsaved);
    }
    assert!(!tasks.blocks_close());
    refuse_switch(&mut desktop);
    CANCEL_EXIT.set(true);
    assert!(!DesktopWorkspace::should_terminate());
    assert!(!CANCEL_EXIT.get());
    assert!(runner.borrow().view().unsaved);
    let retry = json!({"key":turn,"text":""}).to_string();
    assert!(
        !runner
            .borrow_mut()
            .command("chat.retry", &retry, || panic!())
    );
    assert!(runner.borrow_mut().command("chat.save", "", || panic!()));
    assert!(!app.conversations.blocks_switch());
    assert_eq!(runner.borrow().view().frame.turns.len(), 1);
    assert!(runner.borrow_mut().close());
    directory::abandon(1);
    assert_eq!(port.calls.load(Ordering::SeqCst), 1);
    assert_eq!(db.receipt(final_key).unwrap().unwrap().outputs().len(), 1);
    let note = db.receipt(note_key).unwrap().unwrap().outputs()[0];
    let saved = tasks.reader().unwrap().select(note, None, None).unwrap();
    assert_eq!(saved.single().unwrap().text(), Some("note"));
    assert_eq!(
        db.receipt(import_key).unwrap().unwrap().event(),
        Some(event)
    );
    assert_eq!(
        db.receipt(capture.key).unwrap().unwrap().outputs()[0].id(),
        shot_id
    );
    assert_eq!(writes, 1);
    assert_eq!(MOUNTS.take(), 1);
    let pins = db.read(|db, _| db.pin_snapshot()).unwrap().instances;
    assert_eq!(pins.len(), 1);
    assert_eq!(Uuid::try_parse_ascii(&pins[0].key).unwrap(), pin.key);
    let rows = db
        .read(|db, _| db.clipboard_snapshot("", "all", true))
        .unwrap()
        .0;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].observations.len(), 1);
    assert!(db.read(|db, _| db.pending_deliveries()).unwrap().is_empty());
    assert!(DesktopWorkspace::should_terminate());
    jobs::shutdown();
}
