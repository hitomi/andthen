//! Exercise window ownership with the real overlay queue, GPUI and HTTP
//! transport. The fixture uses an empty synthetic credential and no OS vault.
use super::*;
use crate::operations::probe::{project, wait};
use andthen_application::{local::Library, operations::OperationId, workspace::tasks::State};
use andthen_core::browse::navigation::{Mode, Section};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use uuid::Uuid;

static SERVICE: OnceLock<Uuid> = OnceLock::new();
static CALLS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn key(id: Uuid, url: &str) -> Option<String> {
    if SERVICE.get() != Some(&id) {
        return None;
    }
    assert!(url.starts_with("http://127.0.0.1:"));
    CALLS.fetch_add(1, Ordering::SeqCst);
    Some(String::new())
}

pub(crate) struct Probe {
    template: Uuid,
    conditional: Uuid,
    listener: TcpListener,
}

pub(crate) fn install(library: &Library) -> Probe {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let service = Uuid::new_v4();
    SERVICE.set(service).unwrap();
    let model = Uuid::new_v4();
    let template = Uuid::new_v4();
    let conditional = Uuid::new_v4();
    let settings = serde_json::json!({
        "services":[{"id":service, "name":"Local probe","address":address,
            "models":[{"id":model,"name":"test","contextCharacters":4096,"maxImages":0}]}],
        "language":"简体中文","defaultModelID":model,
        "templates":[{"id":template,"name":"First frame","body":"{{text}}","pinned":false},
            {"id":conditional, "name":"Conditional OCR", "pinned":false,
            "body":"{% if param.mode == 'ocr' %}{{ ocr }}{% else %}{{ image }}{% endif %}",
            "parameters":[{"id":Uuid::new_v4(),"key":"mode","label":"Mode","kind":"choice",
            "options":["image","ocr"],"defaultValue":"image"}]}]
    });
    library
        .store()
        .write(|db| db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap()))
        .unwrap();
    Probe {
        template,
        conditional,
        listener,
    }
}

fn only() -> Rc<Conversation> {
    LIVE.with_borrow(|all| {
        assert_eq!(all.len(), 1);
        all.values().next().unwrap().clone()
    })
}

impl Probe {
    pub(crate) async fn exercise(self, cx: &gpui::AsyncApp) {
        let app = DesktopWorkspace::application().unwrap();
        let prompt = format!("synthetic handoff {}Ａ７", "A7 ".repeat(20));
        let input = app.tasks.temporary(
            prompt.clone(),
            andthen_application::content::Origin::Selection,
        );
        let choice = app
            .tasks
            .menu(&input)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Template(self.template))
            .unwrap();
        let submit = || app.tasks.invoke(Uuid::new_v4(), &choice, HashMap::new());

        assert!(overlay::discard_launch(false, submit).is_err());
        let lost = overlay::discard_launch(true, submit).unwrap();
        assert!(matches!(lost.snapshot().unwrap().state, State::Failed(_)));
        let closed_early = submit().unwrap();
        overlay::close(only().key);
        wait(cx, "close before first frame", || {
            matches!(closed_early.snapshot().unwrap().state, State::Failed(_)).then_some(())
        })
        .await;
        assert!(!has_windows());
        assert!(app.open_ai(input.clone(), "Synthetic", None, None, true));
        let preview = only();
        wait(cx, "interactive preview", || {
            controls(preview.key, false).then_some(())
        })
        .await;
        overlay::close(preview.key);
        wait(cx, "preview release", || (!has_windows()).then_some(())).await;
        drop(preview);
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);

        let (received, request) = mpsc::channel();
        let (finish, release) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut socket, body) = read_request(&self.listener);
            assert!(
                String::from_utf8(body)
                    .unwrap()
                    .contains("synthetic handoff")
            );
            received.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(20)).unwrap();
            respond(&mut socket);
            self.listener
        });
        let action = submit().unwrap();
        let session = only();
        let tip = session.key;
        assert!(matches!(action.snapshot().unwrap().state, State::Running));
        assert!(!controls(tip, false));
        wait(cx, "single loopback request", || request.try_recv().ok()).await;
        assert!(matches!(action.snapshot().unwrap().state, State::HandedOff));
        let frame = view(tip).unwrap().frame;
        assert!(view(tip).unwrap().tip && frame.busy);
        presented(tip, frame.epoch);
        let expand = || command(tip, "expand", &session.id, "");
        overlay::discard_launch(true, expand);
        assert!(controls(tip, false) && !expanding(tip));
        expand();
        let Some(Target::Editor(editor)) = session.opening.get() else {
            panic!()
        };
        expand();
        assert!(controls(tip, false) && !controls(editor, false));
        assert!(view(tip).unwrap().tip && !view(editor).unwrap().tip);
        wait(cx, "expanded editor first frame", || {
            controls(editor, false).then_some(())
        })
        .await;
        assert!(!controls(tip, false));
        closed(tip);
        command(tip, "stop", &session.id, "");
        assert!(view(editor).unwrap().busy);
        let stale = session.prepare_library().unwrap();
        library_closed();
        assert!(reveal(stale).is_none());
        assert!(controls(editor, false));
        let target = session.prepare_library().unwrap();
        let id = reveal(target).unwrap();
        app.visit_library(Section::Conversations, Some(id));
        cx.update(|cx| crate::shell::show("conversations", true, cx));
        wait(cx, "opened library", crate::shell::library_window).await;
        crate::library::projection::request(Mode::Refresh, false, cx, project);
        assert!(controls(editor, false));
        wait(cx, "library chat first frame", || {
            controls(target, true).then_some(())
        })
        .await;
        assert!(!controls(editor, false));
        command(editor, "chat.stop", &session.id, "");
        assert!(view(target).unwrap().busy);
        finish.send(()).unwrap();
        wait(cx, "shared final answer", || {
            let frame = view(target)?.frame;
            (!frame.busy && frame.turns.last()?.answer.as_str() == "done").then_some(())
        })
        .await;
        let listener = server.join().unwrap();
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        crate::operations::probe::process_answer_fragment(cx).await;
        command(target, "chat.question", &session.id, "continue");
        assert_eq!(view(target).unwrap().frame.question, "continue");
        closed(target);
        assert!(!has_windows());
        eprintln!("GPUI AI handoff passed");
        let (sent, received) = mpsc::channel();
        let service = std::thread::spawn(move || {
            let (mut socket, body) = read_request(&listener);
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(request["messages"][0]["content"], "visible-ocr-only");
            assert!(!request.to_string().contains("image_url"));
            respond(&mut socket);
            sent.send(()).unwrap();
        });
        crate::operations::probe::choose_ocr(cx, self.conditional).await;
        wait(cx, "OCR-only request", || received.try_recv().ok()).await;
        let active = only();
        wait(cx, "OCR-only completion", || {
            let frame = view(active.key)?.frame;
            (!frame.busy
                && frame.turns.last()?.complete
                && frame.turns.last()?.answer.as_str() == "done")
                .then_some(())
        })
        .await;
        overlay::close(active.key);
        wait(cx, "OCR-only release", || (!has_windows()).then_some(())).await;
        service.join().unwrap();
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
        cx.update(crate::operations::retire);
        eprintln!("GPUI conditional OCR passed");
        crate::operations::probe::navigate_prompts(cx, id, &prompt).await;
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }
}

fn read_request(listener: &TcpListener) -> (std::net::TcpStream, Vec<u8>) {
    let (socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&socket);
    let mut length = None;
    for line in reader.by_ref().lines() {
        let line = line.unwrap();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = Some(n.trim().parse().unwrap());
        }
    }
    let mut body = vec![0u8; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    (socket, body)
}
fn respond(socket: &mut std::net::TcpStream) {
    let data = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{data}",
        data.len()
    )
    .unwrap();
}
