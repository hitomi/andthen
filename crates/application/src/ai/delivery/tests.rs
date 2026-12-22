mod branches;
mod recovery;
use super::*;
use crate::{ai::directory, workspace::DesktopWorkspace};
use serde_json::json;
use std::rc::Rc;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct Temp(std::path::PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Adapter {
    store: Arc<Live>,
    notify: mpsc::Sender<()>,
    conversation: String,
    lookups: AtomicUsize,
}
impl Adapter {
    fn transcript(&self) -> Option<Value> {
        let mut result = None;
        self.store
            .read(|db, _| {
                db.browse(
                    std::slice::from_ref(&self.conversation),
                    false,
                    |_, record| {
                        result = Some(serde_json::from_slice(record.metadata.unwrap()).unwrap());
                        Ok(())
                    },
                )
            })
            .unwrap();
        result
    }
}
impl System for Adapter {
    fn inline(&self, index: usize) -> Option<Vec<u8>> {
        (index == 0).then(|| b"GIF8-inline".to_vec())
    }
    fn convert(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
        assert!(bytes.starts_with(b"GIF8"));
        Ok(None)
    }
    fn key(&self, _: Uuid, endpoint: &str) -> Result<String, String> {
        assert!(endpoint.starts_with("http://127.0.0.1:"));
        let body = self.transcript().unwrap();
        assert_eq!(
            body["turns"].as_array().unwrap().last().unwrap()["status"],
            "生成中"
        );
        self.lookups.fetch_add(1, Ordering::SeqCst);
        Ok(String::new())
    }
    fn wake(&self) {
        let _ = self.notify.send(());
    }
    fn time_label(&self, _: f64) -> String {
        "11:00".into()
    }
}
use crate::ai::runner::State;
struct Fixture {
    book: Rc<Book>,
    chat: Rc<Session>,
    io: Arc<Adapter>,
    inbox: mpsc::Receiver<()>,
    ui: State,
    _desktop: DesktopWorkspace,
    _root: Temp,
}
fn model() -> Uuid {
    Uuid::from_u128(4)
}
fn input() -> Input {
    Input {
        template: json!({"id":crate::ai::archive::FREE,"name":"本地测试","body":"{{clipboard}} · {{input}}","pinned":false}),
        model: Some(model()),
        origin: "剪贴板".into(),
        ..Default::default()
    }
}
impl Fixture {
    fn new(address: &str) -> Self {
        Self::services(address, None)
    }
    fn services(address: &str, peer: Option<&str>) -> Self {
        Self::configured(address, peer, &[])
    }
    fn configured(address: &str, peer: Option<&str>, templates: &[Value]) -> Self {
        let root = Temp(std::env::temp_dir().join(format!("andthen-ai-{}", Uuid::new_v4())));
        let store = Live::open(&root.0, false, 4 << 30).unwrap();
        let mut settings = json!({
            "services":[{"id":Uuid::new_v4(),"name":"模拟","address":address,
                "models":[{"id":model(),"name":"test","contextCharacters":4096,"maxImages":1,"directAnswers":"all"}]}],
            "language":"简体中文","templates":templates,"defaultModelID":model(),
        });
        if let Some(address) = peer {
            settings["services"].as_array_mut().unwrap().push(json!({"id":Uuid::new_v4(),"name":"服务二","address":address,
                "models":[{"id":Uuid::from_u128(5),"name":"text-only","contextCharacters":4096,"maxImages":0,"directAnswers":"all"}]}));
        }
        store
            .write(|db| {
                db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap())
            })
            .unwrap();
        let desktop = DesktopWorkspace::isolated(store.clone());
        let book = Book::desktop().unwrap();
        let ticket = directory::stage_blank().unwrap();
        let scene = directory::open_draft(1, &ticket, false, None).unwrap();
        let chat = crate::ai::composer::owner(&scene.id).unwrap();
        chat.batch.take();
        chat.set_question("问题");
        let (notify, inbox) = mpsc::channel();
        let io = Arc::new(Adapter {
            store,
            notify,
            conversation: key(chat.id),
            lookups: AtomicUsize::new(0),
        });
        Self {
            _desktop: desktop,
            _root: root,
            chat,
            book,
            io,
            inbox,
            ui: State::default(),
        }
    }
    fn reopen(&mut self) {
        let id = Uuid::from_bytes(self.chat.id.bytes);
        directory::abandon(1);
        assert!(
            directory::ArchiveRead::start(id, false)
                .unwrap()
                .load()
                .install(1, |_| "12:34".to_owned())
        );
        self.chat = DesktopWorkspace::conversations()
            .unwrap()
            .get(self.chat.id)
            .unwrap();
    }
    fn submit(&mut self, plan: Admission) -> TurnId {
        let id = plan.id();
        assert!(self.chat.submit(plan, self.io.clone(), 0., &mut self.ui));
        id
    }
    fn checkpoint(&mut self) -> (TurnId, Uuid) {
        self.chat.set_question("original-question");
        let plan = self
            .chat
            .admit(&self.book, input(), false, clip)
            .unwrap()
            .unwrap();
        let id = self.submit(plan);
        for n in 1..20 {
            self.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            self.chat
                .advance(id, Advance::Wake, n as f64, 0, &mut self.ui);
            if self
                .chat
                .transcript
                .access()
                .rows
                .last()
                .is_some_and(|r| !r.answer.is_empty())
            {
                break;
            }
        }
        assert!(self.chat.running.borrow().is_some());
        assert_eq!(
            self.chat
                .transcript
                .access()
                .rows
                .last()
                .unwrap()
                .answer
                .as_str(),
            "你好"
        );
        self.chat.save(&self.io.store).unwrap();
        let metadata = self.io.transcript().unwrap();
        assert_eq!(metadata["turns"][0]["answer"], "你好");
        assert_eq!(metadata["turns"][0]["status"], "生成中");
        let turn = Uuid::from_bytes(id.bytes);
        let key = self
            .io
            .store
            .read(|db, _| db.finalization_key(turn))
            .unwrap()
            .unwrap();
        assert!(self.io.store.receipt(key).unwrap().is_none());
        (id, key)
    }
    fn drain(&mut self, id: TurnId) {
        for i in 1..32 {
            if self.chat.running.borrow().is_none() {
                return;
            }
            self.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            self.chat
                .advance(id, Advance::Wake, i as f64 * 5., 0, &mut self.ui);
        }
        panic!("run was not retired");
    }
}
fn clip() -> Option<Clipboard> {
    Some(Clipboard {
        text: Some("内容".into()),
        app: Some("源".into()),
    })
}

pub(in crate::ai) fn serve_twice(listener: TcpListener) -> std::thread::JoinHandle<Vec<Value>> {
    serve(listener, 2, false)
}

pub(in crate::ai) fn serve(
    listener: TcpListener,
    count: usize,
    interrupt: bool,
) -> std::thread::JoinHandle<Vec<Value>> {
    std::thread::spawn(move || {
        let mut bodies = vec![];
        for i in 0..count {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut bytes = vec![0u8; length.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            bodies.push(serde_json::from_slice::<Value>(&bytes).unwrap());
            let body = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"！\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let body = if interrupt && i == 0 {
                body.split_once("\n\n").unwrap().0
            } else {
                body
            };
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
        bodies
    })
}
#[test]
fn live_stream_and_retry_reuse_the_committed_request_without_native_or_catalog_callbacks() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut fixture = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
    let server = serve_twice(listener);
    assert!(
        fixture
            .chat
            .admit(&fixture.book, input(), true, || panic!())
            .unwrap()
            .is_none()
    );
    let plan = fixture
        .chat
        .admit(&fixture.book, input(), false, clip)
        .unwrap()
        .unwrap();
    let first = fixture.submit(plan);
    fixture.drain(first);
    assert!(fixture.ui.published && fixture.ui.refresh && !fixture.ui.unsaved);
    let after = fixture.io.transcript().unwrap();
    assert_eq!(after["turns"][0]["status"], "已完成");
    assert_eq!(after["turns"][0]["answer"], "你好！");
    fixture.reopen();
    assert_eq!(fixture.chat.transcript.access().refs.len(), 1);
    fixture.chat.set_question("不应发送");
    let mut retry = input();
    retry.retry = Some(Uuid::from_bytes(first.bytes));
    retry.model = None;
    let next = fixture
        .chat
        .admit(&fixture.book, retry, false, || panic!())
        .unwrap()
        .unwrap();
    let id = fixture.submit(next);
    fixture.drain(id);
    let bodies = server.join().unwrap();
    assert_eq!(bodies[0], bodies[1]);
    assert_eq!(bodies[0]["messages"][0]["content"], "内容 · 问题");
    assert_eq!(bodies[0]["reasoning_effort"], "none");
    let transcript = fixture.io.transcript().unwrap();
    assert_eq!(transcript["turns"][1]["retryOf"], key(first));
    assert_eq!(transcript["turns"][1]["sources"], json!(["源"]));
    assert_eq!(transcript["turns"][1]["status"], "已完成");
    assert_eq!(fixture.chat.draft.borrow().question, "不应发送");
    assert_eq!(fixture.io.lookups.load(Ordering::SeqCst), 2);
}

#[test]
fn cancellation_and_invalid_sources_never_access_a_credential() {
    let mut f = Fixture::new("http://127.0.0.1:1/v1");
    let plan = f
        .chat
        .admit(&f.book, input(), false, clip)
        .unwrap()
        .unwrap();
    let id = f.submit(plan);
    f.chat.advance(id, Advance::Cancel, 0., 0, &mut f.ui);
    f.drain(id);
    assert!(f.io.transcript().is_none());
    assert_eq!(f.chat.draft.borrow().question, "问题");
    let mut missing = input();
    missing.template["body"] = json!("{{ocr}}");
    missing.source = Link {
        record: Some(Uuid::new_v4().to_string()),
        version: Some(1),
    };
    missing.ocr = Some("过期".into());
    assert!(f.chat.admit(&f.book, missing, false, || panic!()).is_err());
    assert!(f.chat.running.borrow().is_none());
    assert!(f.io.transcript().is_none());
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);
    assert!(!f.ui.published && !f.ui.refresh);
}

#[test]
fn changed_settings_during_a_credential_read_prevent_transmission() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut f = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
    let plan = f
        .chat
        .admit(&f.book, input(), false, clip)
        .unwrap()
        .unwrap();
    let id = f.submit(plan);
    f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
    f.chat.advance(id, Advance::Wake, 1., 0, &mut f.ui);
    f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
    f.chat.advance(id, Advance::Wake, 2., 1, &mut f.ui);
    assert!(f.chat.running.borrow().is_none());
    assert_eq!(f.io.transcript().unwrap()["turns"][0]["status"], "失败");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn image_source(store: &Live, ocr: Option<&str>) -> (Link, String, Arc<[u8]>) {
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(32, 16)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let seal =
        crate::input::archive::encode_seal(&[andthen_core::Rect::new(0., 0., 0.5, 1.)]).unwrap();
    let mut image = crate::images::publication::Render::import(
        crate::library::new_record_id(),
        "选图".into(),
        "32 × 16 px".into(),
        png.get_ref(),
        b"thumbnail",
    );
    image.markup = Some(&seal);
    let result = image.publish(store).unwrap();
    let reference = result.selection().single().unwrap().reference();
    let record = result.record;
    if let Some(text) = ocr {
        let mut body: Value = serde_json::from_slice(&record.body).unwrap();
        body["ocr"] = text.into();
        let next = serde_json::to_vec(&body).unwrap();
        store
            .publish_record(false, |repo| {
                repo.write_recognition(&record.id, &record.body, Some(&seal), &next)
            })
            .unwrap();
    }
    (
        Link {
            record: Some(record.id),
            version: Some(reference.version().unwrap() as isize),
        },
        record.digest,
        seal.into(),
    )
}

#[test]
fn staged_library_prompt_owns_the_image_and_sources_before_native_submission() {
    let f = Fixture::new("http://127.0.0.1:1/v1");
    let (link, digest, seal) = image_source(&f.io.store, None);
    f.chat.batch.replace(Some(crate::ai::session::LibraryInput {
        rows: vec![Material {
            title: "图".into(),
            id: Some(digest.clone()),
            inline: false,
            link: link.clone(),
            fields: Default::default(),
            attachment: Some(Attachment::Stored(Some(seal.clone()))),
        }],
        sources: vec!["Finder".into(), "Finder".into(), "浏览器".into()],
        ..Default::default()
    }));
    let mut request = input();
    request.template["body"] = "{{image}} {{input}}".into();
    let plan = f
        .chat
        .admit(&f.book, request, false, || panic!())
        .unwrap()
        .unwrap();
    assert_eq!(plan.journal.origin, "资料库");
    assert!(
        plan.turn.sources.is_empty(),
        "Unverified app names cannot accompany a versioned selection"
    );
    assert_eq!(plan.turn.prompt.images[0].id.as_ref(), Some(&digest));
    let guard = plan.guard.unwrap().source;
    assert_eq!(guard.apps, ["Finder", "Finder", "浏览器"]);
    let rows = guard.images;
    assert_eq!(rows[0].link.version, link.version);
    assert_eq!(rows[0].link.record, link.record);
    assert!(matches!(&rows[0].attachment,Some(Attachment::Stored(Some(b))) if b==&seal));
    // A native attachment without a library link retains the attributed
    // origins of this draft, deduplicated in their original order.
    let mut batch = f.chat.batch.borrow_mut().take().unwrap();
    batch.rows[0].attachment = Some(Attachment::Native(0));
    batch.rows[0].inline = true;
    batch.rows[0].link = Link::default();
    batch.rows[0].id = None;
    f.chat.batch.replace(Some(batch));
    let mut request = input();
    request.template["body"] = "{{image}} {{input}}".into();
    let plan = f
        .chat
        .admit(&f.book, request, false, || panic!())
        .unwrap()
        .unwrap();
    assert_eq!(plan.turn.sources, ["Finder", "浏览器"]);
}

#[test]
fn staged_text_and_recognition_keep_the_selected_copy_without_borrowing_host_fields() {
    let f = Fixture::new("http://127.0.0.1:1/v1");
    for recognized in [false, true] {
        let value = "识别\u{0}{{app}}";
        let source = if recognized {
            image_source(&f.io.store, Some(value)).0
        } else {
            Link::default()
        };
        f.chat.batch.replace(Some(crate::ai::session::LibraryInput {
            text: Some(value.into()),
            app: Some("访达".into()),
            url: Some("local".into()),
            origin: if recognized {
                crate::ai::session::Origin::Ocr
            } else {
                crate::ai::session::Origin::Library
            },
            source: source.clone(),
            ocr: recognized.then(|| value.into()),
            ..Default::default()
        }));
        let mut request = input();
        request.text = Some("other".into());
        request.app = Some("other".into());
        request.url = None;
        request.template["body"] = "{{text}} {{app}} {{url}} {{input}}".into();
        let plan = f
            .chat
            .admit(&f.book, request, false, || panic!())
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.journal.origin,
            if recognized { "OCR" } else { "资料库" }
        );
        assert_eq!(plan.turn.sources, ["访达"]);
        assert_eq!(plan.turn.prompt.before, format!("{value} 访达 local 问题"));
        let guard = plan.guard.unwrap().source;
        assert_eq!(guard.source.version, source.version);
        assert_eq!(guard.source.record, source.record);
        assert_eq!(guard.ocr.as_deref(), recognized.then_some(value));
    }
}

#[test]
fn direct_context_crosses_services_without_reopening_its_ancestors() {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = |s: &TcpListener| format!("http://{}/v1", s.local_addr().unwrap());
    let mut f = Fixture::services(&address(&first), Some(&address(&second)));
    let original = serve(first, 3, false);
    let peer = serve(second, 1, false);
    f.chat.set_question("private-A");
    let mut request = input();
    request.template["body"] = "{{input}} {{image}}".into();
    request.apps = vec!["A-origin".into()];
    request.images.push(Material {
        title: "A-attachment".into(),
        id: None,
        inline: true,
        link: Default::default(),
        fields: Default::default(),
        attachment: Some(Attachment::Native(0)),
    });
    let plan = f
        .chat
        .admit(&f.book, request, false, || panic!())
        .unwrap()
        .unwrap();
    let a = f.submit(plan);
    f.drain(a);
    f.chat.set_question("B-only");
    let next = f
        .chat
        .admit(&f.book, input(), false, || panic!())
        .unwrap()
        .unwrap();
    assert_eq!(next.turn.context, [key(a)]);
    let b = f.submit(next);
    f.drain(b);
    f.reopen();
    let volume = f.io.store.root().join("Images-0001.sqlite");
    let offline = volume.with_extension("offline");
    std::fs::rename(&volume, &offline).unwrap();
    let digest = f.io.transcript().unwrap()["turns"][0]["prompt"]["images"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(f.io.store.image(&digest).ok().flatten().is_none());
    f.chat.set_excluded(&[a]);
    f.chat.set_question("C-only");
    let mut request = input();
    request.model = Some(Uuid::from_u128(5));
    let next = f
        .chat
        .admit(&f.book, request, false, || panic!())
        .unwrap()
        .unwrap();
    assert_eq!(next.turn.context, [key(b)]);
    let c = f.submit(next);
    f.drain(c);
    let wire = peer.join().unwrap().pop().unwrap();
    let snapshot = f.io.transcript().unwrap()["turns"][2].clone();
    assert_eq!(wire["model"], "text-only");
    assert_eq!(wire["messages"].as_array().unwrap().len(), 3);
    assert_eq!(wire["messages"][0]["content"], "B-only");
    assert_eq!(wire["messages"][1]["content"], "你好！");
    assert_eq!(wire["messages"][2]["content"], "C-only");
    for forbidden in [
        "private-A",
        "A-origin",
        "A-attachment",
        "image_url",
        &digest,
        &key(a),
    ] {
        assert!(!wire.to_string().contains(forbidden));
        assert!(!snapshot.to_string().contains(forbidden));
    }
    f.io.store
        .read(|db, _| {
            let reference = |id: TurnId| db.current(Uuid::from_bytes(id.bytes)).unwrap().unwrap();
            assert_eq!(db.inputs(reference(c))?, [reference(b)]);
            assert_eq!(db.inputs(reference(b))?, [reference(a)]);
            Ok(())
        })
        .unwrap();
    std::fs::rename(&offline, &volume).unwrap();
    let mut retry = input();
    retry.model = Some(Uuid::from_u128(5));
    retry.retry = Some(Uuid::from_bytes(b.bytes));
    let plan = f
        .chat
        .admit(&f.book, retry, false, || panic!())
        .unwrap()
        .unwrap();
    let repeated = f.submit(plan);
    f.drain(repeated);
    let wire = original.join().unwrap();
    assert_eq!(wire[1], wire[2]);
    assert!(wire[1].to_string().contains("private-A") && wire[1].to_string().contains("image_url"));
    assert_eq!(f.io.transcript().unwrap()["turns"][3]["retryOf"], key(b));
}

#[test]
fn a_running_snapshot_stays_navigation_only_after_real_completion_and_independent_work() {
    use crate::workspace::{Application, Probe};
    use andthen_storage::{
        archive::Snapshot,
        content::{Query, Target, TurnRecovery},
    };
    let root = Temp(std::env::temp_dir().join(format!("turn-snapshot-{}", Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = serve_twice(listener);
    let (chat, turn, final_key) = {
        let mut f = Fixture::new(&address);
        let (id, key) = f.checkpoint();
        let backup = root.0.join("backup");
        f.io.store.backup(&backup, false).unwrap();
        Snapshot::inspect(&backup.join("AndThen.sqlite"))
            .unwrap()
            .restore(&root.0.join("copy"))
            .unwrap();
        let turn = Uuid::from_bytes(id.bytes);
        f.drain(id);
        assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
        assert_eq!(f.io.transcript().unwrap()["turns"][0]["answer"], "你好！");
        assert_eq!(f.io.store.receipt(key).unwrap().unwrap().outputs().len(), 1);
        (f.chat.id, turn, key)
    };
    for pass in 0..2 {
        let store = Live::open(&root.0.join("copy"), true, 4096).unwrap();
        let app = Rc::new(Application::new(store.clone()));
        let _desktop = DesktopWorkspace::adopt(
            app.clone(),
            root.0.clone(),
            false,
            |_, _| true,
            |op| op < Probe::Busy as i32,
        )
        .unwrap();
        let book = Book::desktop().unwrap();
        assert!(book.interruptions().is_empty() && !book.recovery_failed());
        let id = Uuid::from_bytes(chat.bytes);
        store
            .read(|db, _| {
                assert_eq!(db.turn_recovery(turn)?, TurnRecovery::Snapshot);
                let page = db.search_content(
                    &Query {
                        text: "original-question",
                        ..Default::default()
                    },
                    10,
                    0,
                )?;
                assert_eq!(page.total, 1);
                assert_eq!(page.hits[0].target, Target::Navigation { conversation: id });
                assert_eq!(page.hits[0].turn, Some(turn));
                assert!(db.current(turn)?.is_none());
                Ok(())
            })
            .unwrap();
        assert!(
            directory::ArchiveRead::start(id, false)
                .unwrap()
                .load()
                .install(1, |_| String::new())
        );
        let old = app.conversations.get(chat).unwrap();
        assert_eq!(old.recovery(), Some(TurnRecovery::Snapshot));
        assert!(!old.transcript.access().refs[0].has_answer);
        assert_eq!(old.transcript.access().rows[0].answer.as_str(), "你好");
        assert!(old.admit(&book, input(), false, || panic!()).is_err());
        assert!(!app.conversations.blocks_switch());
        assert!(store.receipt(final_key).unwrap().is_none());
        if pass == 1 {
            let ticket = directory::stage_blank().unwrap();
            let opening = directory::open_draft(2, &ticket, false, None).unwrap();
            let new = crate::ai::composer::owner(&opening.id).unwrap();
            new.set_question("independent-question");
            let mut request = input();
            request.template["body"] = "{{input}}".into();
            let plan = new
                .admit(&book, request, false, || panic!())
                .unwrap()
                .unwrap();
            let next = plan.id();
            let (notify, inbox) = mpsc::channel();
            let io = Arc::new(Adapter {
                store: store.clone(),
                notify,
                conversation: key(new.id),
                lookups: AtomicUsize::new(0),
            });
            let mut ui = State::default();
            assert!(new.submit(plan, io.clone(), 0., &mut ui));
            while new.running.borrow().is_some() {
                inbox.recv_timeout(Duration::from_secs(5)).unwrap();
                new.advance(next, Advance::Wake, 1., 0, &mut ui);
            }
            assert_eq!(io.lookups.load(Ordering::SeqCst), 1);
            assert_eq!(io.transcript().unwrap()["turns"][0]["answer"], "你好！");
            assert_ne!(
                store
                    .read(|db, _| db.finalization_key(Uuid::from_bytes(next.bytes)))
                    .unwrap(),
                Some(final_key)
            );
            assert!(store.receipt(final_key).unwrap().is_none());
        }
        assert!(DesktopWorkspace::should_terminate());
        DesktopWorkspace::will_terminate();
    }
    let requests = server.join().unwrap();
    assert_eq!(requests[1]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(
        requests[1]["messages"][0]["content"],
        "independent-question"
    );
}

#[test]
fn neither_a_detached_session_nor_retired_workspace_can_start_an_admitted_call() {
    let mut fixture = Fixture::new("http://127.0.0.1:1/v1");
    let detached = Session::new(fixture.chat.id);
    detached.set_question("detached");
    assert!(
        detached
            .admit(&fixture.book, input(), false, || panic!(
                "read without owner"
            ))
            .is_err()
    );
    let app = DesktopWorkspace::application().unwrap();
    let before = fixture
        .chat
        .admit(&fixture.book, input(), false, clip)
        .unwrap()
        .unwrap();
    {
        let _gate = app.tasks.close_vote().unwrap();
        assert!(
            fixture
                .chat
                .admit(&fixture.book, input(), false, || panic!(
                    "read while closing"
                ))
                .is_err()
        );
        assert!(
            !fixture
                .chat
                .submit(before, fixture.io.clone(), 0., &mut fixture.ui)
        );
    }
    let plan = fixture
        .chat
        .admit(&fixture.book, input(), false, clip)
        .unwrap()
        .unwrap();
    drop(fixture._desktop);
    assert!(
        fixture
            .chat
            .admit(&fixture.book, input(), false, || panic!(
                "read after shutdown"
            ))
            .is_err()
    );
    assert!(
        !fixture
            .chat
            .submit(plan, fixture.io.clone(), 0., &mut fixture.ui)
    );
    assert!(fixture.io.transcript().is_none());
    assert_eq!(fixture.io.lookups.load(Ordering::SeqCst), 0);
}
