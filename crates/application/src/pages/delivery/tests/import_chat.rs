//! The row menu and operation panel each own a separate admission. Replace
//! the presenter and the model, keeping the real first frame and HTTP driver.
use super::*;
use crate::{
    ai::{delivery::System, directory, runner::Runner},
    content::{ContentRef, Origin, Representation},
    editor::Entry,
    input::{archive::encode_seal, incoming::Imported},
    operations::OperationId,
    workspace::{Application, jobs, tasks::State},
};
use andthen_core::{
    Rect,
    actions::library::Prompt,
    browse::navigation::{Mode, Section},
    intelligence::wire,
};
use andthen_storage::content::Query;
use serde_json::{Value, json};
use std::{cell::RefCell, net::TcpListener, sync::mpsc, time::Duration};

const TEMPLATE: Uuid = Uuid::from_u128(401);
struct Port(mpsc::Sender<()>);
impl System for Port {
    fn inline(&self, _: usize) -> Option<Vec<u8>> {
        panic!("stored image expected")
    }
    fn convert(&self, _: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn time_label(&self, _: f64) -> String {
        "10:45".into()
    }
    fn key(&self, _: Uuid, endpoint: &str) -> Result<String, String> {
        assert!(endpoint.starts_with("http://127.0.0.1:"));
        Ok(String::new())
    }
    fn wake(&self) {
        let _ = self.0.send(());
    }
}

thread_local! {
    static FRAME: RefCell<Option<(Runner,mpsc::Receiver<()>)>> = const { RefCell::new(None) };
}

fn mount(request: presenter::Request) -> bool {
    assert_eq!(request.template, (!request.offer).then_some(TEMPLATE));
    let scene = directory::launch(
        1,
        &request.ticket.to_string(),
        false,
        request.template,
        request.arguments,
        request.offer,
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    let runner = Runner::attach(&scene.id, false, scene.tip, Arc::new(Port(tx))).unwrap();
    assert!(request.mount.presented(1, runner.view().frame.epoch));
    assert!(FRAME.replace(Some((runner, rx))).is_none());
    true
}

fn send(store: &Live, expected: ContentRef, event: Uuid, image: bool, row: bool) {
    let (mut runner, rx) = FRAME.take().unwrap();
    if row {
        // The row opens the composer. Only a subsequent user gesture sends.
        assert!(!runner.start(|| panic!("unexpected clipboard read")));
        assert!(runner.command("chat.template", &TEMPLATE.to_string(), || panic!()));
        assert!(runner.command("chat.send", "", || panic!()));
    } else {
        assert!(runner.start(|| panic!("unexpected clipboard read")));
    }
    assert!(!runner.start(|| panic!("duplicate admission")));
    while runner.view().busy {
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        runner.wake();
    }
    let view = runner.view();
    assert!(!view.unsaved);
    assert_eq!(view.frame.turns.len(), 1, "{}", view.issue);
    assert_eq!(
        view.frame.turns[0].answer.as_str(),
        "你好！",
        "{}",
        view.frame.turns[0].issue
    );
    let turn: Uuid = view.frame.turns[0].id.parse().unwrap();
    store
        .read(|db, _| {
            let inputs = db.input_details(db.current(turn)?.unwrap())?;
            assert_eq!(inputs.len(), 1);
            let source = &inputs[0];
            assert_eq!(source.reference, expected);
            assert_eq!(source.event, Some(event));
            assert_eq!(source.member, Some(0));
            assert_eq!(source.source_position, 0);
            assert_eq!(
                source.representation,
                if image {
                    Representation::RenderedImage
                } else {
                    Representation::PlainText
                }
            );
            Ok(())
        })
        .unwrap();
    assert!(runner.close());
    directory::abandon(1);
}

fn compare(
    app: &Application,
    reference: ContentRef,
    event: Uuid,
    source: &str,
    url: &str,
    image: bool,
) {
    let store = app.store().unwrap();
    let library = &app.library;
    let id = reference.id();
    library.visit(Section::Library, Some(id));
    let page = library
        .request_page(store.clone(), Mode::Refresh, false)
        .unwrap()
        .unwrap();
    assert!(
        library
            .accept_page(page.recv_blocking().unwrap())
            .unwrap()
            .accepted
    );
    library.set_selection(andthen_core::browse::navigation::Selection::single(Some(
        id,
    )));
    let row = Job::prepare(library, store.clone(), id, Want::Ai).unwrap();
    jobs::runtime().unwrap().block_on(row.ask(false)).unwrap();
    send(&store, reference, event, image, true);

    let reader = app.tasks.reader().unwrap();
    let prepare = ActiveSource::selected(library)
        .unwrap()
        .selection_job(None, None)
        .unwrap();
    let card = prepare().unwrap();
    let query = Query {
        origin: Some(Origin::Import),
        app: Some(source),
        url: Some(url),
        ..Default::default()
    };
    let page = reader.search(&query, 10, 0).unwrap();
    assert_eq!(page.total, 1);
    let exact = reader.resolve(&page.hits[0], None).unwrap();
    for selected in [card, exact] {
        let item = selected.single().unwrap();
        assert_eq!(item.reference(), reference);
        assert_eq!(item.event(), Some(event));
        assert_eq!(item.member(), Some(0));
        if image {
            let rendered = reader.rendered(&selected).unwrap();
            assert_eq!(
                crate::markup::recognition_masks(rendered.markup.as_deref(), 256, 256).unwrap(),
                [Rect::new(0., 0., 64., 256.)]
            );
        }
        let choice = app
            .tasks
            .menu(&selected)
            .into_iter()
            .find(|choice| choice.offer.id == OperationId::Template(TEMPLATE))
            .unwrap();
        let action = app
            .tasks
            .invoke(Uuid::new_v4(), &choice, Default::default())
            .unwrap();
        assert!(matches!(action.snapshot().unwrap().state, State::HandedOff));
        send(&store, reference, event, image, false);
    }
}

#[test]
fn imported_row_panel_and_exact_hit_send_only_their_own_event_before_and_after_reopen() {
    let root = std::env::temp_dir().join(new_record_id());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = Uuid::new_v4();
    let prompt = Entry::from(Prompt {
        id: TEMPLATE,
        name: "Source",
        body: "{{app}}|{{url}}|{{ text or image }}".into(),
        pinned: false,
        parameters: None,
    });
    let settings = json!({
        "services":[{"id":Uuid::new_v4(),"name":"Loopback","address":address,
            "models":[{"id":model,"name":"local","contextCharacters":4096,"maxImages":1}]}],
        "language":"简体中文","templates":[prompt],"defaultModelID":model
    });
    let server = crate::ai::delivery::tests::serve(listener, 12, false);
    let pixels = crate::qr::Artwork::encode("card", 256).unwrap().into_png();
    let seal = encode_seal(&[Rect::new(0., 0., 0.25, 1.)]).unwrap();
    let mut cases = vec![];
    for existing in [false, true] {
        let store = Live::open(&root, existing, 1 << 20).unwrap();
        if !existing {
            store
                .write(|db| {
                    db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap())
                })
                .unwrap();
        }
        let _desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        app.library
            .local_dates(|_| Default::default(), |_, _| 20261221.);
        presenter::install(Some(presenter::Present {
            open: mount,
            dismiss: || {},
        }));
        if !existing {
            for (source, url, material) in [
                (
                    "Writer",
                    "https://text.invalid/",
                    Imported::Text("captured".into()),
                ),
                (
                    "Camera",
                    "https://image.invalid/",
                    Imported::Image {
                        pixels: pixels.clone(),
                        protection: Some(seal.clone().into()),
                    },
                ),
            ] {
                let grant = app.authorize_import(Uuid::new_v4()).unwrap();
                let event = Uuid::new_v4();
                let image = matches!(material, Imported::Image { .. });
                let received = app
                    .begin_persistent_import(&grant, event)
                    .unwrap()
                    .read_at(
                        Some(source.into()),
                        Some(url.into()),
                        1_760_000_000_000,
                        || Ok(material),
                    )
                    .unwrap();
                cases.push((
                    received
                        .selection(&app)
                        .unwrap()
                        .single()
                        .unwrap()
                        .reference(),
                    event,
                    source,
                    url,
                    image,
                ));
            }
        }
        for &(reference, event, source, url, image) in &cases {
            compare(&app, reference, event, source, url, image);
        }
        presenter::install(None);
    }
    let requests = server.join().unwrap();
    let image = wire::Exchange {
        before: "Camera|https://image.invalid/|",
        after: "",
        answer: "",
        image_count: 1,
    };
    let expected: Value = serde_json::from_slice(
        &wire::encode("local", false, &[image], &[pixels.as_ref()]).unwrap(),
    )
    .unwrap();
    assert_eq!(requests.len(), 12);
    for session in requests.as_chunks::<6>().0 {
        for body in &session[..3] {
            assert_eq!(body, &requests[0]);
            assert_eq!(
                body["messages"],
                json!([{"role":"user","content":"Writer|https://text.invalid/|captured"}])
            );
        }
        for body in &session[3..] {
            assert_eq!(body, &requests[3]);
            assert_eq!(body["messages"], expected["messages"]);
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}
