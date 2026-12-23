use super::*;
use crate::workspace::{Application, Probe};
use andthen_core::input::shortcuts::workspace::Exit;
use andthen_storage::content::{CommitFact, TurnRecovery};

thread_local! {
    static REENTER:RefCell<Option<Box<dyn FnOnce()>>>=const{RefCell::new(None)};
}
fn confirm(code: i32) -> bool {
    if code == Exit::Confirm as i32
        && let Some(action) = REENTER.take()
    {
        action();
        return false;
    }
    code < Probe::Busy as i32
}

#[test]
fn inline_preview_has_a_reader_only_for_its_original_single_attachment() {
    use crate::input::incoming::Imported;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |_, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let source = app.authorize_import(Uuid::new_v4()).unwrap();
        let bytes = crate::qr::Artwork::encode("preview", 256)
            .unwrap()
            .into_png();
        let received = app
            .begin_import(&source, Uuid::new_v4())
            .unwrap()
            .read(|| {
                Ok(Imported::Image {
                    pixels: bytes,
                    protection: None,
                })
            })
            .unwrap();
        source.revoke();
        let input = received.selection(&app).unwrap();
        let image = input.single().unwrap().session_image().unwrap();
        let doc = document::Document::from_composite(image.pixels.clone(), None, |_, _, _| {
            panic!("unexpected OCR")
        });
        let mut runner = document::mock::attach(doc, system.clone());
        let can_scan = |runner: &Runner| {
            runner
                .session
                .batch
                .borrow()
                .as_ref()
                .unwrap()
                .can_recognize()
        };
        assert!(can_scan(&runner));
        let second = crate::qr::Artwork::encode("second", 256)
            .unwrap()
            .into_png();
        assert!(runner.add_images(vec![Image {
            title: "second".into(),
            bytes: second.clone(),
            thumbnail: None,
        }]));
        assert!(!can_scan(&runner));
        assert!(runner.command("chat.images", r#"{"key":"1","text":"up"}"#, || panic!()));
        assert!(runner.command("chat.images", r#"{"key":"1","text":"remove"}"#, || panic!()));
        assert!(!can_scan(&runner));
        assert_eq!(runner.uploads, [second]);
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(runner.command("chat.send", "describe", || panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(runner.view().frame.turns[0].image_count, 1);
        assert!(runner.close());
        directory::abandon(2);
    });
    assert_eq!(
        server.join().unwrap()[0]
            .to_string()
            .matches("data:image/")
            .count(),
        1
    );
}

#[test]
fn modal_exit_blocks_new_questions_followups_and_replays_before_any_read() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let peer = crate::ai::delivery::tests::serve_twice(listener);
    let folder = std::env::temp_dir().join(format!("ai-close-vote-{}", Uuid::new_v4()));
    {
        let store = Live::open(&folder, false, 4096).unwrap();
        let model = Uuid::new_v4();
        let settings = json!({
            "services":[{"id":Uuid::new_v4(),"name":"回环","address":address,
                "models":[{"id":model,"name":"local","contextCharacters":4096,"maxImages":0}]}],
            "language":"简体中文","templates":[],"defaultModelID":model
        });
        store
            .write(|db| {
                db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap())
            })
            .unwrap();
        let app = Rc::new(Application::new(store.clone()));
        let _desktop =
            DesktopWorkspace::adopt(app.clone(), folder.clone(), false, |_, _| true, confirm)
                .unwrap();
        let ticket = directory::stage_blank().unwrap();
        let scene = directory::open_draft(1, &ticket, false, None).unwrap();
        let (notify, inbox) = mpsc::channel();
        let io = Arc::new(Port {
            notify,
            calls: AtomicUsize::new(0),
        });
        let runner = Runner::attach(&scene.id, false, false, io.clone()).unwrap();
        let runner = app.conversations.activate(1, runner).unwrap();
        for index in 0..2 {
            let mounted = runner.clone();
            let revision = store.revision();
            REENTER.replace(Some(Box::new(move || {
                let mut runner = mounted.borrow_mut();
                let retry = json!({"key":runner.view().output,"text":""}).to_string();
                for (name, value) in [
                    ("chat.send", "blocked"),
                    ("chat.paste", ""),
                    ("chat.submit", ""),
                    ("chat.retry", retry.as_str()),
                ] {
                    assert!(!runner.command(name, value, || panic!("must not read while closing")));
                }
                assert!(!runner.view().busy);
                assert_eq!(runner.view().frame.turns.len(), index);
            })));
            assert!(!DesktopWorkspace::should_terminate());
            assert!(REENTER.take().is_none());
            assert_eq!(store.revision(), revision);
            assert_eq!(io.calls.load(Ordering::SeqCst), index);
            let mut active = runner.borrow_mut();
            assert!(active.command("chat.send", "allowed", || panic!()));
            drain(&mut active, &inbox);
            assert_eq!(active.view().frame.turns.len(), index + 1);
            assert_eq!(io.calls.load(Ordering::SeqCst), index + 1);
        }
        assert!(DesktopWorkspace::should_terminate());
        DesktopWorkspace::will_terminate();
    }
    let requests = peer.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|body| !body.to_string().contains("blocked"))
    );
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn lost_registration_and_failed_lookup_hold_the_original_key_until_verified() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    fixture(address, |r, inbox, io| {
        let path = r.store.root().to_path_buf();
        let away = path.with_extension("offline");
        crate::ai::delivery::AFTER_REGISTRATION.set(Some(|db| {
            std::fs::rename(db.root(), db.root().with_extension("offline")).unwrap();
        }));
        assert!(r.command("expand", "", || panic!()));
        assert!(r.command("chat.send", "never sent", || panic!()));
        while r.view().busy {
            inbox.recv_timeout(Duration::from_secs(4)).unwrap();
            r.wake();
        }
        assert!(r.view().unsaved && r.blocks_removal());
        assert!(r.view().issue.contains("待核对"));
        assert!(!r.close());
        assert!(!r.command("chat.send", "blocked", || panic!()));
        assert!(!r.command("chat.save", "", || panic!()));
        assert!(r.session.unverified.borrow().is_some());
        assert_eq!(io.calls.load(Ordering::SeqCst), 0);
        std::fs::rename(&away, &path).unwrap();
        let turn = Uuid::parse_str(
            &r.session
                .unverified
                .borrow()
                .as_ref()
                .unwrap()
                .1
                .turns
                .last()
                .unwrap()
                .id,
        )
        .unwrap();
        let key = r
            .store
            .read(|db, _| {
                assert_eq!(db.turn_recovery(turn)?, TurnRecovery::Resume);
                Ok(db.finalization_key(turn)?.unwrap())
            })
            .unwrap();
        assert_eq!(r.store.commit_fact(key), Ok(CommitFact::Uncommitted));
        assert!(r.command("chat.save", "", || panic!()));
        assert!(!r.blocks_removal() && !r.view().unsaved);
        assert!(r.session.unverified.borrow().is_none());
        assert_eq!(r.store.commit_fact(key), Ok(CommitFact::Committed));
        assert_eq!(
            r.store.read(|db, _| db.finalization_key(turn)),
            Ok(Some(key))
        );
        assert_eq!(r.view().frame.turns.len(), 1);
        assert_eq!(
            r.session.journal.borrow().as_ref().unwrap().turns[0].status,
            crate::ai::archive::Status::Interrupted
        );
        assert_eq!(io.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
}
