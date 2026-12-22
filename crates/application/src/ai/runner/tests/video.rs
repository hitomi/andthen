//! One recording through the page, command, conversation and pin paths.
//! The synthetic video device renders one line of glyphs every quarter second.
use super::*;
use crate::{
    ai::presenter,
    content::{Retention, Selection},
    operations::{Builtin, Definition, Delivery, Devices, OperationId},
    pages::delivery::ActiveSource,
    pins::{registry::managed as pins, text::body},
    recording::{media::playback::Decode, register::register},
    workspace::{
        jobs,
        tasks::{State, Subscription},
    },
};
use andthen_core::{
    Point, Rect,
    browse::navigation::{Mode, Section, Selection as Row},
};
use std::{fs, io::Cursor};

const GLYPHS: [(char, &[u8; 15]); 3] = [
    ('L', b"#..#..#..#..###"),
    ('O', b"####.##.##.####"),
    ('T', b"###.#..#..#..#."),
];
static FRAMES: AtomicUsize = AtomicUsize::new(0);
static READS: AtomicUsize = AtomicUsize::new(0);

fn devices() -> Devices {
    Devices {
        video: Some(|path, seconds, remaining| {
            FRAMES.fetch_add(1, Ordering::SeqCst);
            assert_eq!(seconds, 1.27);
            assert!(!remaining.is_zero());
            let index = (seconds * 4.).floor() as usize;
            let source = fs::read_to_string(path).unwrap();
            let row = source.lines().nth(index).unwrap();
            let mut pixels = image::GrayImage::from_pixel(12, 5, image::Luma([255]));
            for (i, ch) in row.chars().enumerate() {
                let (_, glyph) = GLYPHS.iter().find(|(letter, _)| *letter == ch).unwrap();
                for (j, &dot) in glyph.iter().enumerate() {
                    if dot == b'#' {
                        pixels.put_pixel((4 * i + j % 3) as u32, (j / 3) as u32, image::Luma([0]));
                    }
                }
            }
            let mut png = Cursor::new(vec![]);
            pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
            Some((
                Decode {
                    width: 12.,
                    height: 5.,
                    cover: png.into_inner(),
                },
                index as f64 / 4.,
            ))
        }),
        recognize: |pixels, seal, done| {
            READS.fetch_add(1, Ordering::SeqCst);
            assert!(seal.is_none());
            let image = image::load_from_memory(&pixels).unwrap().to_luma8();
            assert_eq!(image.dimensions(), (12, 5));
            let text: String = (0..3)
                .map(|i| {
                    GLYPHS
                        .iter()
                        .find(|(_, glyph)| {
                            glyph.iter().enumerate().all(|(j, &dot)| {
                                let p = image.get_pixel(4 * i + (j % 3) as u32, (j / 3) as u32);
                                (p[0] == 0) == (dot == b'#')
                            })
                        })
                        .unwrap()
                        .0
                })
                .collect();
            done(Ok(text.into()));
            Box::new(|| {})
        },
        clipboard_layout: crate::input::output::Layout::Mac,
        codes: None,
        copy_intent: || panic!("unexpected clipboard access"),
        write: |_, _, _| panic!("unexpected clipboard write"),
    }
}

thread_local! {
    static OPENED: RefCell<Vec<(String, Arc<str>, bool)>> = const { RefCell::new(vec![]) };
}

fn restore() {
    pins::attach(pins::Host {
        screens: || {
            let screen = Rect::new(0., 0., 1200., 800.);
            vec![pins::Monitor::new("screen".into(), screen, screen)]
        },
        mouse: || Point::new(400., 320.),
        english: || true,
        checkpoint: |_| true,
        refresh: |_| {},
        open: |id| {
            let first = body(id).unwrap().text;
            assert!(!pins::view(id).unwrap().hidden);
            let awaiting = pins::awaiting_frame(id);
            OPENED.with_borrow_mut(|v| v.push((id.to_string(), first, awaiting)));
            pins::mounted(id);
            assert!(!pins::awaiting_frame(id));
            true
        },
    });
    assert!(pins::restore_workspace());
}

fn recording(store: &Arc<Live>) -> Selection {
    for (name, movie) in [
        ("control.mp4", "TTT\nTTT\nTTT\nTTT\nTTT\nTTT"),
        ("演示.mp4", "LLL\nOOO\nTLO\nLTO\nTOL\nLOT\nOLT"),
    ] {
        let path = store.root().join(name);
        fs::write(&path, movie).unwrap();
        store
            .write(|db| register(db, path.to_str().unwrap(), None))
            .unwrap();
    }
    let library = DesktopWorkspace::library().unwrap();
    library.local_dates(|_| Default::default(), |_, _| 0.);
    library.visit(Section::Recordings, None);
    library.reset_filter();
    assert!(library.set_query("演示".into()));
    let read = library
        .request_page(store.clone(), Mode::Refresh, false)
        .unwrap()
        .unwrap();
    assert!(
        library
            .accept_page(read.recv_blocking().unwrap())
            .unwrap()
            .accepted
    );
    let page = library.frame().unwrap();
    assert_eq!(page.cards.len(), 1);
    let id = Uuid::from_bytes(page.cards[0].key);
    library.set_selection(Row::single(Some(id)));
    let hits = ActiveSource::matches(&library);
    let source = hits.first().expect("recording search hit");
    let read = source.selection_job(None, None).unwrap();
    let input = std::thread::spawn(read).join().unwrap().unwrap();
    assert!(source.is_current());
    assert_eq!(input.single().unwrap().reference().id(), id);
    input
}

fn invoke(selection: &Selection, op: OperationId, params: &[(&str, &str)]) -> Subscription {
    let app = DesktopWorkspace::application().unwrap();
    let choice = app
        .tasks
        .menu(selection)
        .into_iter()
        .find(|c| c.offer.id == op)
        .unwrap();
    app.tasks
        .invoke(
            Uuid::new_v4(),
            &choice,
            params
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
        .unwrap()
}

fn pump(queue: &async_channel::Receiver<jobs::Job>) {
    while let Ok(job) = queue.try_recv() {
        jobs::drive(job).unwrap();
    }
}

fn finish(queue: &async_channel::Receiver<jobs::Job>, task: Subscription) -> Selection {
    pump(queue);
    match task.snapshot().unwrap().state {
        State::Complete(output) => {
            assert_eq!(output.len(), 1);
            output.select(&[0]).unwrap()
        }
        State::Failed(e) | State::PendingSave(e) => panic!("{e:?}"),
        _ => panic!("expected a published result"),
    }
}

#[test]
#[ignore = "requires ANDTHEN_TEST_WORKER pointing to a built andthen-worker"]
fn recording_hit_to_markdown_fragment_to_recovered_text_pin() {
    let worker = std::env::var_os("ANDTHEN_TEST_WORKER").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = crate::ai::delivery::tests::serve_with(listener, 1, false, |request| {
        let prompt = request["messages"][0]["content"].as_str().unwrap();
        let words = prompt.lines().last().unwrap();
        format!("前文\n**识别结果** __{words}__\n后文")
    });
    let root = std::env::temp_dir().join(format!("andthen-video-{}", Uuid::new_v4()));
    let queue = jobs::bind();
    let (pin_id, plain, chain, range) = {
        let store = configured_store(&root, address);
        let _desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        let _editor = app.editor();
        app.tasks.connect(devices());
        app.tasks
            .configure_worker(Some(crate::script::Runner::new(worker, true)));
        let script = Uuid::new_v4();
        app.tasks
            .replace_scripts(vec![Definition::script(
                script,
                "Markdown 转纯文字".into(),
                1,
                r#"if (arguments.length !== 1) throw Error("extra arguments");
               return input.replace(/(\*\*|__)(.+?)\1/g, "$2")"#
                    .into(),
                vec![],
                true,
            )])
            .unwrap();
        restore();
        assert!(OPENED.take().is_empty());
        let movie = recording(&store);
        let frame = finish(
            &queue,
            invoke(
                &movie,
                OperationId::Builtin(Builtin::ExtractFrame),
                &[("seconds", "1.27")],
            ),
        );
        assert_eq!(frame.retention(), Retention::Library);
        let ocr = finish(
            &queue,
            invoke(&frame, OperationId::Builtin(Builtin::RecognizeText), &[]),
        );
        assert_eq!(ocr.single().unwrap().text(), Some("LOT"));

        let (notify, inbox) = mpsc::channel();
        let system = Arc::new(Port {
            notify,
            calls: AtomicUsize::new(0),
        });
        presenter::install(Some(presenter::Present {
            open: handoff::accept,
            dismiss: || {},
        }));
        let template = andthen_core::actions::library::builtin_prompts()[1].id;
        let action = invoke(&ocr, OperationId::Template(template), &[]);
        let (mount, mut runner) = handoff::prepare(311, &system);
        assert!(mount.presented(311, runner.view().frame.epoch));
        assert!(matches!(action.snapshot().unwrap().state, State::HandedOff));
        assert!(runner.start(|| panic!()));
        drain(&mut runner, &inbox);
        assert_eq!(system.calls.load(Ordering::SeqCst), 1);
        let answer = runner.view().frame;
        assert_eq!(answer.turns.len(), 1);
        let turn = &answer.turns[0];
        assert_eq!(turn.answer.as_str(), "前文\n**识别结果** __LOT__\n后文！");
        assert_eq!(turn.image_count, 0);
        let start = turn.answer.find('\n').unwrap() + 1;
        let end = turn.answer.rfind('\n').unwrap();
        let chosen = chat::selection(
            answer.epoch,
            &answer.id,
            &turn.id,
            &turn.answer,
            Some(start..end),
        )
        .unwrap();
        assert_eq!(
            chosen.single().unwrap().text(),
            Some("**识别结果** __LOT__")
        );
        let result = finish(&queue, invoke(&chosen, OperationId::Script(script), &[]));
        let plain = result.single().unwrap().text().unwrap().to_owned();
        assert_eq!(plain, "识别结果 LOT");
        let chain = [&movie, &frame, &ocr, &chosen, &result].map(|selection| {
            assert_eq!(selection.retention(), Retention::Library);
            selection.single().unwrap().reference()
        });
        assert_eq!(chain[3].id(), Uuid::parse_str(&turn.id).unwrap());
        assert!(runner.close());
        directory::abandon(311);
        presenter::install(None);
        let pin = invoke(&result, OperationId::Builtin(Builtin::Pin), &[]);
        pump(&queue);
        let receipt = pin.snapshot().unwrap();
        assert_eq!(receipt.deliveries.len(), 1);
        assert_eq!(
            receipt.deliveries[0].outcome,
            crate::delivery::Outcome::Confirmed
        );
        assert_eq!(receipt.deliveries[0].attempt, 1);
        assert_eq!(receipt.deliveries[0].operation, Delivery::Pin);
        assert!(!receipt.deliveries[0].pending_record);
        let [(id, first, awaiting)] = OPENED.take().try_into().unwrap();
        assert!(awaiting);
        assert_eq!(first.as_ref(), plain);
        assert!(pins::checkpoint_workspace());
        assert!(app.tasks.pending().is_empty());
        pins::failed(&id);
        (id, plain, chain, start..end)
    };
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
    let wire = requests[0].to_string();
    assert!(wire.contains("LOT") && !wire.contains("image_url") && !wire.contains(".mp4"));
    {
        let store = Live::open(&root, true, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(store.clone());
        restore();
        let [(id, first, awaiting)] = OPENED.take().try_into().unwrap();
        assert!(!awaiting);
        assert_eq!(id, pin_id);
        assert_eq!(first.as_ref(), plain);
        let restored = pins::SelectionRequest::new(&id)
            .unwrap()
            .selection()
            .unwrap();
        assert_eq!(restored.single().unwrap().text(), Some(plain.as_str()));
        store
            .read(|db, _| {
                let [_, frame, _, _, script] = chain;
                assert_eq!(db.frame_seconds(frame)?, Some(1.25));
                for (index, pair) in chain.windows(2).enumerate() {
                    assert_eq!(db.outputs(pair[0])?, [pair[1]], "step {index}");
                    assert_eq!(db.inputs(pair[1])?, [pair[0]], "step {index}");
                }
                assert_eq!(db.input_details(script)?[0].range, Some(range));
                assert_eq!(
                    db.read_revision(script)?.unwrap().text.as_deref(),
                    Some(plain.as_str())
                );
                assert!(db.pending_deliveries()?.is_empty());
                Ok(())
            })
            .unwrap();
        assert_eq!(FRAMES.load(Ordering::SeqCst), 1);
        assert_eq!(READS.load(Ordering::SeqCst), 1);
        assert!(pins::remove(&id));
        pump(&queue);
        assert!(pins::checkpoint_workspace());
    }
    jobs::shutdown();
    fs::remove_dir_all(root).unwrap();
}
