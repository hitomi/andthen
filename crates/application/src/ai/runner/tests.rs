mod capture;
mod handoff;
mod video;

use super::*;
use crate::{ai::directory, editor::Entry};
use serde_json::json;
use std::{
    net::TcpListener,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct Port {
    notify: mpsc::Sender<()>,
    calls: AtomicUsize,
}
impl System for Port {
    fn inline(&self, _: usize) -> Option<Vec<u8>> {
        panic!()
    }
    fn convert(&self, _: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn thumbnail(&self, bytes: &[u8]) -> Option<Arc<[u8]>> {
        Some(Arc::from(bytes))
    }
    fn time_label(&self, _: f64) -> String {
        "10:45".into()
    }
    fn wake(&self) {
        let _ = self.notify.send(());
    }
    fn key(&self, _: Uuid, url: &str) -> Result<String, String> {
        assert!(url.starts_with("http://127.0.0.1:"));
        self.calls.fetch_add(1, Ordering::SeqCst);
        if url.starts_with("http://127.0.0.1:1/") {
            return Err("模拟凭据不可用".into());
        }
        Ok(String::new())
    }
}

fn configured_store(root: &std::path::Path, address: String) -> Arc<Live> {
    let store = Live::open(root, false, 1 << 20).unwrap();
    let mut templates = andthen_core::actions::library::builtin_prompts()
        .into_iter()
        .map(Entry::from)
        .collect::<Vec<_>>();
    for (id, name, body) in [
        (81, "OCR only", "{{ocr}}"),
        (87, "Text only", "{{text}}"),
        (86, "Clipboard image", "{{clipboard}} {{image}}"),
        (82, "Dual", "{{image}} {{ocr}}"),
        (83, "Image source", "{{image}} {{app}} {{url}}"),
        (84, "OCR fallback", "{{ ocr or image }}"),
        (
            85,
            "OCR condition",
            "{% if ocr %}{{ ocr }}{% else %}{{ image }}{% endif %}",
        ),
    ] {
        templates.push(Entry::from(andthen_core::actions::library::Prompt {
            id: Uuid::from_u128(id),
            name,
            body: body.into(),
            pinned: false,
            parameters: None,
        }));
    }
    let model = Uuid::new_v4();
    let settings = json!({
        "services":[{"id":Uuid::new_v4(),"name":"模拟","address":address,
            "models":[{"id":model,"name":"test","contextCharacters":4096,"maxImages":4,"directAnswers":"all"},
                      {"id":Uuid::new_v4(),"name":"second","contextCharacters":4096,"maxImages":4,"directAnswers":"all"}]}],
        "language":"简体中文","templates":templates,"defaultModelID":model,
    });
    store
        .write(|db| db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap()))
        .unwrap();
    store
}

fn fixture(address: String, run: impl FnOnce(&mut Runner, mpsc::Receiver<()>, Arc<Port>)) {
    let root = std::env::temp_dir().join(format!("andthen-runner-{}", Uuid::new_v4()));
    {
        let store = configured_store(&root, address);
        let _desktop = DesktopWorkspace::isolated(store);
        let ticket = directory::stage_pin("中文与🌿").unwrap();
        let scene = directory::open_text(1, &ticket, false).unwrap();
        let (notify, inbox) = mpsc::channel();
        let system = Arc::new(Port {
            notify,
            calls: AtomicUsize::new(0),
        });
        let mut runner = Runner::attach(&scene.id, false, true, system.clone()).unwrap();
        assert!(Runner::attach(&scene.id, false, true, system.clone()).is_none());
        assert_eq!(scene.choices, runner.view().choices);
        run(&mut runner, inbox, system);
        assert!(runner.close());
        directory::abandon(1);
        assert!(!runner.command("chat.send", "迟到", || panic!()));
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn drain(runner: &mut Runner, inbox: &mpsc::Receiver<()>) {
    assert!(runner.view().busy, "{}", runner.view().issue);
    while runner.view().busy {
        inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        runner.wake();
    }
    assert!(runner.take_refresh(), "{}", runner.view().issue);
    assert!(!runner.take_refresh());
}

#[test]
fn translation_to_conversation_and_retry_keep_identity_and_history() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve_twice(listener);
    fixture(address, |r, inbox, io| {
        let menu = r.view();
        assert!(menu.choosing);
        assert!(r.command("choose", &menu.choices[0].0, || panic!()));
        assert_eq!(r.view().fields[0].id, "language");
        let values = || [("language".into(), "日语".into())].into();
        let frame = r.view().frame;
        assert!(!composer::tip_values(
            frame.epoch.wrapping_add(1),
            &frame.id,
            values()
        ));
        assert!(composer::tip_values(frame.epoch, &frame.id, values()));
        assert!(r.command("run", "", || panic!()));
        drain(r, &inbox);
        let answer = r.view();
        assert!(answer.actionable && !answer.retry);
        assert_eq!(answer.answer, "你好！");
        assert!(r.command("expand", "", || panic!()));
        assert!(!r.view().tip);
        let key = json!({"key":answer.output,"text":""}).to_string();
        assert!(r.command("chat.context", &key, || panic!()));
        assert!(r.view().frame.turns[0].excluded);
        assert!(r.command("chat.question", "不应发送", || panic!()));
        assert!(r.command("chat.retry", &key, || panic!()));
        drain(r, &inbox);
        let frame = r.view().frame;
        assert_eq!(frame.turns.len(), 2);
        assert!(frame.turns[1].retry);
        assert_eq!(frame.question, "不应发送");
        {
            use crate::pages::{Library, delivery::ActiveSource};
            use andthen_core::browse::navigation::{Mode, Section, Selection};
            let library = Library::default();
            library.local_dates(|_| Default::default(), |_, _| 0.);
            let id = Uuid::from_bytes(r.session.id.bytes);
            let read = || {
                let ticket = library
                    .request_page(r.store.clone(), Mode::Refresh, false)
                    .unwrap()
                    .unwrap();
                let revision = ticket.recv_blocking().unwrap();
                assert!(library.accept_page(revision).unwrap().accepted);
                library.set_selection(Selection::single(Some(id)));
            };
            library.visit(Section::Conversations, None);
            library.reset_filter();
            assert!(library.set_query("中文与🌿".into()));
            read();
            let hit = library.navigation_hit(id).unwrap();
            assert!(hit.reference().is_none());
            assert!(hit.turn.is_some_and(|t| {
                frame
                    .turns
                    .iter()
                    .any(|row| row.id.parse::<Uuid>().ok() == Some(t))
            }));
            assert!(ActiveSource::matches(&library).is_empty());
            library.visit(Section::Conversations, Some(id));
            read();
            assert_eq!(library.navigation_hit(id).unwrap().turn, hit.turn);
            assert!(library.set_query("absent".into()));
            read();
            assert!(library.navigation_hit(id).is_none());
        }
        assert_eq!(io.calls.load(Ordering::SeqCst), 2);
        let restored = Session::new(r.session.id);
        assert!(restored.reopen(&r.store, false, |_| String::new()));
        assert_eq!(restored.transcript.access().rows.len(), 2);
        r.state.unsaved = true;
        assert!(r.blocks_removal());
        assert!(!r.close());
        assert!(r.command("chat.save", "", || panic!()));
        assert!(!r.view().unsaved && !r.blocks_removal());
    });
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0], bodies[1]);
    let prompt = bodies[0]["messages"][0]["content"].as_str().unwrap();
    assert!(prompt.contains("中文与🌿") && prompt.contains("日语"));
}

#[test]
fn cancel_before_publish_retires_without_credential_or_archive() {
    fixture("http://127.0.0.1:1/v1".into(), |r, inbox, io| {
        assert!(r.command("expand", "", || panic!()));
        assert!(r.command("chat.send", "问题", || panic!()));
        assert!(r.view().busy);
        assert!(r.command("chat.stop", "", || panic!()));
        assert!(!r.view().busy);
        inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        r.wake();
        assert_eq!(io.calls.load(Ordering::SeqCst), 0);
        assert!(r.view().frame.draft && !r.take_refresh());
        assert!(r.command("chat.send", "另一个问题", || panic!()));
        assert!(r.close());
        assert!(r.active().is_none());
    });
}

#[test]
fn ordered_attachments_keep_their_originals_and_edited_preview() {
    fixture("http://127.0.0.1:1/v1".into(), |r, _, _| {
        assert!(r.command("expand", "", || panic!()));
        assert!(
            r.add_images(
                (1..=3)
                    .map(|i| Image {
                        title: format!("{i}"),
                        bytes: Arc::from([i]),
                        thumbnail: Some(Arc::from([i]))
                    })
                    .collect()
            )
        );
        for (index, op) in [(1, "up"), (2, "remove"), (1, "remove")] {
            let pair = json!({"key":index.to_string(),"text":op}).to_string();
            assert!(r.command("chat.images", &pair, || panic!()));
        }
        let frame = r.view().frame;
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].title, "2");
        assert_eq!(r.platform().inline(0), Some(vec![2]));
        r.attachment_error("读取失败".into());
        assert_eq!(r.view().issue, "读取失败");
    });
}

/// Only the initial synthetic key lookup is allowed. It fails locally after
/// the first turn has been durably published; no transport is started.
pub(crate) fn mounted_conversation(run: impl FnOnce(&RefCell<Runner>, Uuid)) {
    fixture("http://127.0.0.1:1/v1".into(), |r, inbox, system| {
        assert!(r.command("expand", "", || panic!()));
        assert!(r.add_images(vec![Image {
            title: "测试图".into(),
            bytes: Arc::from(&b"\x89PNG\r\n\x1a\n"[..]),
            thumbnail: None,
        }]));
        assert!(r.command("chat.send", "图片", || panic!()));
        drain(r, &inbox);
        let frame = r.view().frame;
        assert_eq!(frame.turns[0].issue, "模拟凭据不可用");
        let id = Uuid::parse_str(&frame.id).unwrap();
        let directory = DesktopWorkspace::conversations().unwrap();
        assert!(
            !directory::ArchiveRead::start(id, false)
                .unwrap()
                .load()
                .install(2, |_| String::new())
        );
        assert!(r.close());
        directory::abandon(1);
        let stale = directory::ArchiveRead::start(id, false).unwrap().load();
        let next = directory::ArchiveRead::start(id, false).unwrap();
        assert!(!stale.install(2, |_| panic!("superseded reads must not install")));
        assert!(next.load().install(2, |_| String::new()));
        let restored = Runner::attach(&frame.id, false, false, system).unwrap();
        let owner = directory.activate(2, restored).unwrap();
        for _ in 0..8 {
            if owner.borrow().view().frame.turns[0].images[0].png.is_some() {
                break;
            }
            inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            owner.borrow_mut().wake();
        }
        let view = owner.borrow().view();
        assert_eq!(
            view.frame.turns[0].images[0].png.as_deref(),
            Some(&b"\x89PNG\r\n\x1a\n"[..])
        );
        assert_eq!(view.frame.model_id, frame.model_id);
        assert_ne!(view.frame.epoch, frame.epoch);
        run(&owner, id);
        directory::abandon(2);
    });
}

#[test]
fn exit_vote_does_not_steal_an_editor_and_failed_exit_leaves_it_usable() {
    mounted_conversation(|runner, id| {
        let directory = DesktopWorkspace::conversations().unwrap();
        let view = runner.borrow().view();
        let row = json!({"key":view.frame.turns[0].id,"text":""}).to_string();
        assert!(runner.borrow_mut().command("chat.retry", &row, || panic!()));
        assert!(directory.running(id));
        {
            let editor = runner.borrow();
            assert!(!directory.flush_for_exit());
            assert!(editor.view().busy);
        }
        assert!(directory.flush_for_exit());
        assert!(!runner.borrow().view().busy);
        assert!(!directory.running(id));
        runner.borrow_mut().state.unsaved = true;
        assert!(directory.running(id));
        assert!(directory.flush_for_exit());
        assert!(!directory.running(id));
        assert!(
            runner
                .borrow_mut()
                .command("chat.question", "还有问题", || panic!())
        );
        assert_eq!(runner.borrow().view().frame.question, "还有问题");
        assert!(runner.borrow_mut().close());
    })
}

#[test]
fn windows_start_once_only_for_an_explicit_ready_prompt() {
    fixture("http://127.0.0.1:1/v1".into(), |_, inbox, io| {
        let templates = andthen_core::actions::library::builtin_prompts();
        let ticket = || directory::stage_pin("冻结的文字").unwrap();
        let attach = |opening: directory::Opening| {
            Runner::attach(&opening.id, false, opening.tip, io.clone()).unwrap()
        };
        let prompt = Some(templates[0].id);
        let args = || {
            Some(std::collections::HashMap::from([(
                "language".into(),
                "日语".into(),
            )]))
        };
        let opening = directory::launch(2, &ticket(), false, prompt, args(), false).unwrap();
        assert!(opening.tip && opening.choices.is_empty());
        let mut run = attach(opening);
        assert!(!run.view().busy);
        assert!(run.start(|| panic!()));
        assert!(!run.start(|| panic!()));
        drain(&mut run, &inbox);
        let view = run.view();
        assert!(view.retry && view.frame.turns[0].prompt.contains("日语"));
        assert_eq!(io.calls.load(Ordering::SeqCst), 1);

        let mut ask = attach(directory::launch(3, &ticket(), false, prompt, None, false).unwrap());
        assert!(!ask.start(|| panic!()));
        assert_eq!(ask.view().fields[0].id, "language");
        let mut editor = attach(directory::open_draft(4, &ticket(), false, prompt).unwrap());
        assert!(!editor.start(|| panic!()) && !editor.view().tip);
        let blank = directory::stage_blank().unwrap();
        let mut new = attach(directory::open_text(5, &blank, false).unwrap());
        assert!(!new.start(|| panic!()) && new.view().frame.can_paste);
        assert!(new.command("chat.paste", "", || Some(Clipboard {
            text: Some("新内容".into()),
            app: None,
        })));
        assert!(!new.view().frame.can_paste);

        let mut stale =
            attach(directory::launch(6, &ticket(), false, prompt, args(), false).unwrap());
        let frame = stale.view().frame;
        assert!(composer::route(frame.epoch, &frame.id, "chat.question", "编辑过").is_some());
        assert!(stale.start(|| panic!()));
        assert!(!stale.view().busy && !stale.view().issue.is_empty());
        assert_eq!(io.calls.load(Ordering::SeqCst), 1);
        for key in 2..=6 {
            directory::abandon(key);
        }
    })
}

#[test]
fn library_image_previews_cannot_undo_user_reordering_while_loading() {
    fixture("http://127.0.0.1:1/v1".into(), |r, inbox, io| {
        use crate::ai::delivery::Material;
        let dir = DesktopWorkspace::conversations().unwrap();
        let images = (1u8..=2)
            .map(|i| {
                let bytes = [0x89, b'P', b'N', b'G', i];
                Material {
                    title: i.to_string(),
                    id: Some(r.store.put_image(&bytes, 0.).unwrap()),
                    inline: false,
                    link: Default::default(),
                    fields: Default::default(),
                    attachment: None,
                }
            })
            .collect();
        let ticket = dir.stage_images(images, vec![]).to_string();
        let opening = directory::open_text(2, &ticket, false).unwrap();
        let mut run = Runner::attach(&opening.id, false, opening.tip, io).unwrap();
        let first = run.view();
        assert_eq!(first.frame.images[0].title, "1");
        assert!(!first.tip && !first.busy && !run.start(|| panic!()));
        assert!(run.command("chat.images", r#"{"key":"1","text":"up"}"#, || panic!()));
        inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        run.wake();
        let frame = run.view().frame;
        assert_eq!(frame.images[0].title, "2");
        assert_eq!(frame.images[0].png.as_deref().unwrap().last(), Some(&2));
        assert_eq!(frame.images[1].png.as_deref().unwrap().last(), Some(&1));
        assert!(run.close());
        directory::abandon(2);
    })
}

#[test]
fn capture_retries_publication_before_any_credential_or_transcript() {
    fixture("http://127.0.0.1:1/v1".into(), |_, inbox, system| {
        let host = Rc::new(document::mock::Platform::default());
        let mut runner = host.open(true, system.clone());
        assert!(!runner.view().frame.can_attach);
        assert!(runner.command(
            "chat.template",
            &Uuid::from_u128(81).to_string(),
            || panic!()
        ));
        host.reply(false, true, "本地识别");
        runner.wake();
        assert_eq!(
            runner
                .session
                .batch
                .borrow()
                .as_ref()
                .unwrap()
                .ocr
                .as_deref(),
            Some("本地识别")
        );
        assert!(runner.command("chat.template", crate::ai::archive::FREE, || panic!()));
        assert!(runner.command("chat.send", "说明", || panic!()));
        assert!(runner.view().busy);
        host.reply(true, false, "空间不足");
        runner.wake();
        let failure = runner.view();
        assert!(failure.frame.turns.is_empty() && !failure.busy);
        assert_eq!(failure.issue, "空间不足");
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(runner.command("chat.send", "说明", || panic!()));
        host.reply(true, true, "");
        drain(&mut runner, &inbox);
        assert_eq!(runner.view().frame.turns.len(), 1);
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        assert_eq!(Rc::strong_count(&host), 1);
        assert!(runner.close());
        directory::abandon(2);
    });
}

#[test]
fn replacing_an_inline_image_discards_late_recognition_without_touching_other_sessions() {
    fixture("http://127.0.0.1:1/v1".into(), |_, _, system| {
        let host = Rc::new(document::mock::Platform::default());
        let mut runner = host.open(false, system);
        assert!(runner.view().frame.can_attach);
        assert!(runner.command(
            "chat.template",
            &Uuid::from_u128(81).to_string(),
            || panic!()
        ));
        assert!(runner.command("chat.images", r#"{"key":"0","text":"remove"}"#, || panic!()));
        assert_eq!(Rc::strong_count(&host), 1);
        host.reply(false, true, "stale");
        runner.wake();
        let batch = runner.session.batch.borrow();
        let active = batch.as_ref().unwrap();
        assert!(active.ocr.is_none() && active.rows.is_empty());
        drop(batch);
        assert!(runner.close());
        directory::abandon(2);
    });
}

#[test]
fn pin_shares_only_the_composite_and_removing_it_cancels_inflight_ocr() {
    use crate::images::vision;
    thread_local! {static STOPPED: std::cell::Cell<usize>=const{std::cell::Cell::new(0)};}
    fn read(pixels: Vec<u8>, mask: Option<Arc<[u8]>>, reply: vision::Completion) -> vision::Cancel {
        assert_eq!(pixels, b"redacted");
        assert_eq!(mask.as_deref(), Some(b"excluded".as_slice()));
        Box::new(move || {
            STOPPED.set(STOPPED.get() + 1);
            reply(Err(vision::Failure::Cancelled));
        })
    }
    fixture("http://127.0.0.1:1/v1".into(), |_, _, system| {
        STOPPED.set(0);
        let composite: Arc<[u8]> = Arc::from(b"redacted".as_slice());
        let mut runner = document::mock::pin(composite.clone(), read, system);
        assert!(Arc::ptr_eq(&composite, &runner.uploads[0]));
        assert!(!runner.captures());
        assert_eq!(STOPPED.get(), 0);
        assert!(runner.command(
            "chat.template",
            &Uuid::from_u128(81).to_string(),
            || panic!()
        ));
        assert!(runner.command("chat.images", r#"{"key":"0","text":"remove"}"#, || panic!()));
        runner.wake();
        assert!(runner.uploads.is_empty());
        assert_eq!(STOPPED.get(), 1);
        assert!(runner.close());
        directory::abandon(2);
        assert_eq!(STOPPED.get(), 1);
    });
}

#[test]
fn interrupted_answer_is_usable_before_retrying_only_its_failed_save() {
    use crate::ai::archive::Status;
    use crate::{
        content::Retention, operations::Definition, operations::OperationId, workspace::jobs,
        workspace::tasks::State as RunState,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 2, true);
    fixture(address, |r, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let jobs = jobs::bind();
        let worker = std::env::var_os("ANDTHEN_TEST_WORKER");
        let script = Uuid::new_v4();
        if let Some(path) = &worker {
            app.tasks
                .configure_worker(Some(crate::script::Runner::new(path, true)));
            app.tasks
                .replace_scripts(vec![Definition::script(
                    script,
                    "upper".into(),
                    1,
                    "return 'selected:' + input".into(),
                    vec![],
                    true,
                )])
                .unwrap();
        }
        let choose_answer = |frame: &chat::Frame, index: usize| {
            let turn = &frame.turns[index];
            let range = 0..3;
            chat::selection(frame.epoch, &frame.id, &turn.id, &turn.answer, Some(range)).unwrap()
        };
        let run_script = |selection: &crate::content::Selection| {
            worker.as_ref()?;
            let offer = app
                .tasks
                .action(OperationId::Script(script), selection)
                .unwrap();
            let subscription = app
                .tasks
                .invoke(Uuid::new_v4(), &offer, Default::default())
                .unwrap();
            jobs::drive(jobs.try_recv().unwrap()).unwrap();
            let RunState::Complete(output) = subscription.snapshot().unwrap().state else {
                panic!("script failed")
            };
            let result = output.select(&[0]).unwrap();
            assert_eq!(result.single().unwrap().text(), Some("selected:你"));
            Some(result.single().unwrap().reference())
        };
        assert!(r.command("expand", "", || panic!()));
        assert!(r.command("chat.send", "frozen question", || panic!()));
        loop {
            inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            r.wake();
            let view = r.view();
            assert!(view.busy, "{}", view.issue);
            if view
                .frame
                .turns
                .last()
                .is_some_and(|t| !t.answer.is_empty())
            {
                break;
            }
        }
        let preview = r.view().frame;
        let late = r.session.checkpoint().unwrap();
        r.store.revoke_writes().unwrap();
        drain(r, &inbox);
        assert!(r.view().unsaved && !r.close());
        let frame = r.view().frame;
        let streaming = &preview.turns[0];
        assert!(
            chat::selection(
                preview.epoch,
                &preview.id,
                &streaming.id,
                &streaming.answer,
                None
            )
            .is_none()
        );
        let a = Uuid::parse_str(&frame.turns[0].id).unwrap();
        let publication = r
            .store
            .read(|db, _| db.finalization_key(a))
            .unwrap()
            .unwrap();
        assert_eq!(
            r.session.journal.borrow().as_ref().unwrap().turns[0].status,
            Status::Interrupted
        );
        let retry = json!({"key":frame.turns[0].id,"text":""}).to_string();
        assert!(!r.command("chat.retry", &retry, || panic!()));
        let temporary = choose_answer(&frame, 0);
        assert_eq!(temporary.retention(), Retention::Session);
        assert_eq!(temporary.single().unwrap().text(), Some("你"));
        run_script(&temporary);
        assert!(r.command("chat.save", "", || panic!()));
        assert_eq!(
            r.store
                .receipt(publication)
                .unwrap()
                .unwrap()
                .outputs()
                .len(),
            1
        );
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        let saved = choose_answer(&frame, 0);
        assert_eq!(saved.retention(), Retention::Library);
        let result = run_script(&saved);
        assert!(r.command("chat.retry", &retry, || panic!()));
        drain(r, &inbox);
        let after = r.view().frame;
        assert_eq!(after.turns.len(), 2);
        let b = Uuid::parse_str(&after.turns[1].id).unwrap();
        assert_ne!(a, b);
        assert_eq!(
            choose_answer(&after, 0).single().unwrap().reference().id(),
            a
        );
        assert_eq!(
            choose_answer(&after, 1).single().unwrap().reference().id(),
            b
        );
        assert_ne!(
            r.store.read(|db, _| db.finalization_key(b)).unwrap(),
            Some(publication)
        );
        assert!(
            r.store
                .write(|db| db.chat_transaction(|| late.save(&db, false)))
                .is_err()
        );
        let reopened = Session::new(r.session.id);
        assert!(reopened.reopen(&r.store, false, |_| String::new()));
        let journal = reopened.journal.borrow();
        let history = &journal.as_ref().unwrap().turns;
        assert_eq!(history[0].status, Status::Interrupted);
        assert_eq!(history[1].status, Status::Complete);
        assert_eq!(history[1].retry_of.as_deref(), Some(history[0].id.as_str()));
        if let Some(result) = result {
            r.store
                .read(|db, _| {
                    let edge = db.input_details(result)?.pop().unwrap();
                    assert_eq!(edge.reference.id(), a);
                    assert_eq!(edge.range, Some(0..3));
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(system.calls.load(Ordering::SeqCst), 2);
    });
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
}

fn stored_image(store: &Live, tone: u8) -> (crate::content::ContentRef, String) {
    use crate::{images::publication::Render, library::new_record_id};
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        32,
        16,
        image::Rgba([tone, 0, 0, 255]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let pixels = png.into_inner();
    let render = Render::import(
        new_record_id(),
        format!("shade-{tone}"),
        "32 × 16 px".into(),
        &pixels,
        b"thumbnail",
    );
    let publication = render.publish(store).unwrap();
    (
        publication.selection().single().unwrap().reference(),
        publication.record.digest,
    )
}

#[test]
fn builtin_translation_sends_an_image_in_place_of_text_for_library_images() {
    use crate::ai::session::{LibraryInput, Origin};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |base, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let (reference, _) = stored_image(&base.store, 80);
        let selection = app
            .tasks
            .reader()
            .unwrap()
            .select(reference, None, None)
            .unwrap();
        let input = LibraryInput::selected(selection, Origin::Library).unwrap();
        let ticket = app.conversations.stage(input).to_string();
        let scene = directory::open_text(2, &ticket, false).unwrap();
        let mut runner = Runner::attach(&scene.id, false, false, system.clone()).unwrap();
        let template = andthen_core::actions::library::builtin_prompts()[0].id;
        assert!(runner.command("chat.template", &template.to_string(), || panic!()));
        assert!(runner.command("chat.send", "", || panic!()));
        drain(&mut runner, &inbox);
        let frame = runner.view().frame;
        assert_eq!(frame.turns[0].image_count, 1);
        let turn = Uuid::parse_str(&frame.turns[0].id).unwrap();
        base.store
            .read(|db, _| {
                let details = db.input_details(db.current(turn)?.unwrap())?;
                assert_eq!(details.len(), 1);
                assert_eq!(details[0].reference, reference);
                assert_eq!(
                    details[0].representation,
                    crate::content::Representation::RenderedImage
                );
                Ok(())
            })
            .unwrap();
        assert!(runner.close());
        directory::abandon(2);
    });
    let request = server.join().unwrap().pop().unwrap();
    let content = request["messages"][0]["content"].as_array().unwrap();
    assert!(content[0]["text"].as_str().unwrap().contains("简体中文"));
    assert_eq!(content[1]["type"], "image_url");
    assert_eq!(content.len(), 2);
}

#[test]
fn selected_ocr_survives_attachment_edits_for_both_the_popup_and_inspector() {
    use crate::{
        ai::session::{LibraryInput, Origin},
        content::{ContentRef, Representation},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 8, false);
    fixture(address, |base, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let (link, _, _) =
            crate::ai::delivery::tests::image_source(&base.store, Some("前甲乙　后"));
        let reference = ContentRef::new(
            link.record.unwrap().parse().unwrap(),
            link.version.unwrap() as u64,
        )
        .unwrap();
        let input = app
            .tasks
            .reader()
            .unwrap()
            .select(reference, None, None)
            .unwrap();
        let fragment = input
            .single()
            .unwrap()
            .clone()
            .restrict(Representation::OcrText)
            .unwrap()
            .fragment("前甲".len().."前甲乙".len())
            .unwrap();
        for origin in [Origin::Native("OCR".into()), Origin::Ocr] {
            for template in [81, 87] {
                let input =
                    LibraryInput::selected(fragment.clone().into(), origin.clone()).unwrap();
                let ticket = app.conversations.stage(input).to_string();
                let scene = directory::open_text(2, &ticket, false).unwrap();
                let mut runner = Runner::attach(&scene.id, false, false, system.clone()).unwrap();
                assert!(runner.add_images(vec![Image {
                    title: "unused".into(),
                    bytes: Arc::from(b"GIF8-temp".as_slice()),
                    thumbnail: None,
                }]));
                assert!(runner.command(
                    "chat.images",
                    r#"{"key":"0","text":"remove"}"#,
                    || panic!()
                ));
                assert!(runner.command(
                    "chat.template",
                    &Uuid::from_u128(template).to_string(),
                    || panic!()
                ));
                assert!(runner.command("chat.send", "", || panic!()));
                drain(&mut runner, &inbox);
                let retry = json!({"key": runner.view().frame.turns[0].id, "text": ""}).to_string();
                assert!(runner.command("chat.retry", &retry, || panic!()));
                drain(&mut runner, &inbox);
                let restored = Session::new(runner.session.id);
                assert!(restored.reopen(&base.store, false, |_| String::new()));
                let journal = restored.journal.borrow();
                let turns = &journal.as_ref().unwrap().turns;
                assert_eq!(turns.len(), 2);
                for turn in turns {
                    assert_eq!(turn.prompt.before, "乙");
                    assert!(turn.prompt.images.is_empty() && turn.prompt.after.is_empty());
                    assert!(turn.sources.is_empty());
                }
                assert!(runner.close());
                directory::abandon(2);
            }
        }
    });
    let requests = server.join().unwrap();
    for request in requests {
        assert_eq!(request["messages"][0]["content"], "乙");
    }
}

#[test]
fn replacing_the_only_image_drops_all_of_its_source_fields() {
    use crate::ai::session::{LibraryInput, Origin};
    fixture("http://127.0.0.1:1/v1".into(), |base, _, system| {
        let app = DesktopWorkspace::application().unwrap();
        let (reference, _) = stored_image(&base.store, 1);
        let selection = app
            .tasks
            .reader()
            .unwrap()
            .select(reference, None, None)
            .unwrap();
        let mut input = LibraryInput::selected(selection, Origin::Library).unwrap();
        input.app = Some("removed app".into());
        input.url = Some("https://removed.invalid".into());
        input.ocr = Some("removed ocr".into());
        let ticket = app.conversations.stage(input).to_string();
        let scene = directory::open_text(2, &ticket, false).unwrap();
        let mut runner = Runner::attach(&scene.id, false, false, system.clone()).unwrap();
        assert!(runner.command(
            "chat.template",
            &Uuid::from_u128(83).to_string(),
            || panic!()
        ));
        assert!(runner.add_images(vec![Image {
            title: "D".to_owned(),
            bytes: Arc::from(&b"GIF8-D"[..]),
            thumbnail: None,
        }]));
        assert!(runner.command("chat.images", r#"{"key":"0","text":"remove"}"#, || panic!()));
        {
            let batch = runner.session.batch.borrow();
            let remaining = batch.as_ref().unwrap();
            assert!(remaining.app.is_none() && remaining.url.is_none() && remaining.ocr.is_none());
            assert!(remaining.selection.is_none() && remaining.source.record.is_none());
            assert_eq!(remaining.rows.len(), 1);
        }
        assert!(!runner.view().frame.preview.contains("removed"));
        assert!(runner.command("chat.send", "", || panic!()));
        assert!(!runner.view().busy && !runner.view().issue.is_empty());
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(runner.close());
        directory::abandon(2);
    });
}

#[test]
fn editing_attachments_freezes_only_the_final_order_before_registration() {
    use crate::{ai::session::LibraryInput, ai::session::Origin, content::Selection};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve_twice(listener);
    fixture(address, |base, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let reader = app.tasks.reader().unwrap();
        let originals = [1, 2, 3].map(|v| stored_image(&base.store, v));
        let raw = Selection::new(
            originals
                .iter()
                .map(|(id, _)| {
                    reader
                        .select(*id, None, None)
                        .unwrap()
                        .single()
                        .unwrap()
                        .clone()
                })
                .collect(),
        )
        .unwrap();
        let input = LibraryInput::selected(raw, Origin::Library).unwrap();
        let ticket = app.conversations.stage(input).to_string();
        let scene = directory::open_text(2, &ticket, false).unwrap();
        let mut runner = Runner::attach(&scene.id, false, false, system.clone()).unwrap();
        for edit in ["remove", "up"] {
            assert!(runner.command(
                "chat.images",
                &json!({"key":"1","text":edit}).to_string(),
                || panic!()
            ));
        }
        assert!(runner.add_images(vec![Image {
            title: "D".to_owned(),
            bytes: Arc::from(&b"GIF8-D"[..]),
            thumbnail: None
        }]));
        assert!(runner.command("chat.send", "use C A D", || panic!()));
        drain(&mut runner, &inbox);
        let frame = runner.view().frame;
        let turn = Uuid::parse_str(&frame.turns[0].id).unwrap();
        let snapshot = runner.session.journal.borrow().clone().unwrap();
        let prompt = &snapshot.turns[0].prompt;
        assert_eq!(prompt.images.len(), 3);
        assert_eq!(prompt.images[0].id.as_ref(), Some(&originals[2].1));
        assert_eq!(prompt.images[1].id.as_ref(), Some(&originals[0].1));
        assert_eq!(prompt.images[2].title, "D");
        assert!(
            !serde_json::to_string(&snapshot.turns[0].prompt)
                .unwrap()
                .contains(&originals[1].1)
        );
        base.store
            .read(|db, _| {
                let rows = db.input_details(db.current(turn)?.unwrap())?;
                let edges = rows
                    .iter()
                    .map(|row| (row.position, row.reference))
                    .collect::<Vec<_>>();
                assert_eq!(edges, [(0, originals[2].0), (1, originals[0].0)]);
                Ok(())
            })
            .unwrap();
        let retry = json!({"key":frame.turns[0].id,"text":""}).to_string();
        let volume = base.store.root().join("Images-0001.sqlite");
        let offline = volume.with_extension("offline");
        std::fs::rename(&volume, &offline).unwrap();
        assert!(runner.command("chat.retry", &retry, || panic!()));
        while runner.view().busy {
            inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            runner.wake();
        }
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        assert_eq!(runner.view().frame.turns.len(), 1);
        std::fs::rename(&offline, &volume).unwrap();
        base.store
            .publish_record(false, |repo| {
                repo.remove(&[originals[2].0.id().to_string().to_uppercase()])
            })
            .unwrap();
        assert!(runner.command("chat.retry", &retry, || panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(system.calls.load(Ordering::SeqCst), 2);
        let retry_id = Uuid::parse_str(&runner.view().frame.turns[1].id).unwrap();
        base.store
            .read(|db, _| {
                let edges = db.input_details(db.current(retry_id)?.unwrap())?;
                assert_eq!(edges.len(), 1);
                assert_eq!(edges[0].reference, originals[0].0);
                assert_eq!(edges[0].position, 1);
                Ok(())
            })
            .unwrap();
        assert!(runner.close());
        directory::abandon(2);
    });
    let requests = server.join().unwrap();
    assert_eq!(requests[0], requests[1]);
    assert_eq!(requests[0].to_string().matches("data:image/").count(), 3);
}

#[test]
fn detached_capture_ignores_late_ocr_and_cannot_send_a_preview() {
    fixture("http://127.0.0.1:1/v1".into(), |_, _, system| {
        for before_reply in [true, false] {
            let host = Rc::new(document::mock::Platform::default());
            let mut runner = host.open(true, system.clone());
            assert!(runner.command(
                "chat.template",
                &Uuid::from_u128(81).to_string(),
                || panic!()
            ));
            if before_reply {
                directory::abandon(2);
            }
            host.reply(false, true, "selected text");
            runner.wake();
            assert_eq!(
                runner
                    .session
                    .batch
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .ocr
                    .is_some(),
                !before_reply
            );
            if !before_reply {
                directory::abandon(2);
            }
            let mut replacement = host.open(true, system.clone());
            assert!(!runner.command("chat.send", "", || panic!()));
            assert!(runner.session.journal.borrow().is_none());
            assert!(
                replacement
                    .session
                    .batch
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .ocr
                    .is_none()
            );
            assert_eq!(system.calls.load(Ordering::SeqCst), 0);
            assert!(runner.close());
            assert!(replacement.close());
            directory::abandon(2);
        }
    });
}

#[test]
fn ocr_only_capture_saves_once_and_rechecks_permission_before_registration() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |_, inbox, system| {
        let host = Rc::new(document::mock::Platform::default());
        let mut runner = host.open(true, system.clone());
        assert!(runner.command(
            "chat.template",
            &Uuid::from_u128(81).to_string(),
            || panic!()
        ));
        host.reply(false, true, "allowed OCR");
        runner.wake();
        assert!(runner.command("chat.send", "", || panic!()));
        host.reply(true, false, "not saved");
        runner.wake();
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(runner.view().frame.turns.is_empty());
        assert!(runner.command("chat.send", "", || panic!()));
        host.reply(true, true, "saved");
        let app = DesktopWorkspace::application().unwrap();
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        runner.wake();
        assert!(!runner.captures());
        while runner.view().busy {
            inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            runner.wake();
        }
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(runner.view().frame.turns.is_empty());
        assert_eq!(Rc::strong_count(&host), 1);
        assert!(runner.command("chat.send", "", || panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        assert_eq!(runner.view().frame.turns[0].image_count, 0);
        assert!(runner.close());
        directory::abandon(2);
    });
    let request = server.join().unwrap().pop().unwrap();
    assert_eq!(request["messages"][0]["content"], "allowed OCR");
    assert!(!request.to_string().contains("image_url"));
}

#[test]
fn protected_template_validates_both_slots_then_keeps_the_admitted_ocr() {
    use crate::ai::session::{LibraryInput, Origin};
    use crate::{content::Representation, images::publication::Render, library::new_record_id};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve(listener, 1, false);
    fixture(address, |base, inbox, system| {
        let app = DesktopWorkspace::application().unwrap();
        let reader = app.tasks.reader().unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(32, 16)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let seal = crate::input::archive::encode_seal(&[andthen_core::Rect::new(0., 0., 0.5, 1.)])
            .unwrap();
        let mut image = Render::import(
            new_record_id(),
            "protected".into(),
            "32 × 16 px".into(),
            png.get_ref(),
            b"thumbnail",
        );
        image.markup = Some(&seal);
        let result = image.publish(&base.store).unwrap();
        let reference = result.selection().single().unwrap().reference();
        let record = result.record;
        let refresh = |body: &[u8], text: &str| {
            let mut document: serde_json::Value = serde_json::from_slice(body).unwrap();
            document["ocr"] = text.into();
            let next = serde_json::to_vec(&document).unwrap();
            base.store
                .publish_record(false, |repo| {
                    repo.write_recognition(&record.id, body, Some(&seal), &next)
                })
                .unwrap();
            next
        };
        let open = |index| {
            let source = reader.select(reference, None, None).unwrap();
            let input = LibraryInput::selected(source, Origin::Library).unwrap();
            let ticket = app.conversations.stage(input).to_string();
            let scene = directory::open_text(index, &ticket, false).unwrap();
            let mut runner = Runner::attach(&scene.id, false, false, system.clone()).unwrap();
            assert!(runner.command(
                "chat.template",
                &Uuid::from_u128(82).to_string(),
                || panic!()
            ));
            runner
        };
        let initial = refresh(&record.body, "old OCR");
        let mut rejected = open(2);
        let admitted = refresh(&initial, "admitted OCR");
        assert!(rejected.command("chat.send", "", || panic!()));
        assert!(!rejected.view().busy && !rejected.view().issue.is_empty());
        assert_eq!(system.calls.load(Ordering::SeqCst), 0);
        assert!(rejected.close());
        directory::abandon(2);
        let mut runner = open(3);
        assert!(runner.command("chat.send", "", || panic!()));
        refresh(&admitted, "later OCR");
        drain(&mut runner, &inbox);
        let frame = runner.view().frame;
        assert_eq!(frame.turns[0].image_count, 1);
        let turn = Uuid::parse_str(&frame.turns[0].id).unwrap();
        base.store
            .read(|db, _| {
                let details = db.input_details(db.current(turn)?.unwrap())?;
                assert_eq!(details.len(), 2);
                assert_eq!(details[0].representation, Representation::RenderedImage);
                assert_eq!(details[1].representation, Representation::OcrText);
                assert_eq!(
                    details
                        .iter()
                        .map(|e| (e.position, e.source_position))
                        .collect::<Vec<_>>(),
                    [(0, 0), (1, 0)]
                );
                assert!(details.iter().all(|edge| edge.reference == reference));
                Ok(())
            })
            .unwrap();
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        assert!(runner.close());
        directory::abandon(3);
    });
    let wire = server.join().unwrap().pop().unwrap().to_string();
    assert!(wire.contains("admitted OCR"));
    assert!(!wire.contains("later OCR") && !wire.contains("old OCR"));
    assert_eq!(wire.matches("image_url").count(), 2);
}

mod authority;
