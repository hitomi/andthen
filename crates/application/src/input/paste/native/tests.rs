use super::*;
use crate::input::archive::Content;
use std::cell::RefCell;
use std::rc::Rc;
use uuid::Uuid;

thread_local! {
    static SEQ:Cell<i64>=const{Cell::new(8)};
    static WRITES:RefCell<Vec<(String,bool)>>=const{RefCell::new(Vec::new())};
}

#[derive(Default)]
struct Receiver {
    replace: bool,
    image: bool,
    sent: Cell<usize>,
    problem: Cell<i32>,
}
impl Destination for Receiver {
    fn validate(&self) -> Result<(), i32> {
        Ok(())
    }
    fn active(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        "文稿"
    }
    fn bundle(&self) -> Option<&str> {
        Some("test.editor")
    }
    fn local(&self) -> bool {
        false
    }
    fn insert(&self, text: Option<&Selection>, check: &dyn Fn() -> bool) -> Fact {
        if self.replace {
            SEQ.set(SEQ.get() + 1);
        }
        if text.is_none() == self.image && check() {
            self.sent.set(self.sent.get() + 1);
            Fact::Sent
        } else {
            Fact::Failed
        }
    }
}
impl Receiver {
    fn submit(&self, entry: Entry) {
        let prepared = crate::workspace::jobs::runtime()
            .unwrap()
            .block_on(Request::selected(entry, false).prepare(Builtin::Paste));
        self.problem.set(
            prepared
                .and_then(|p| p.send(Some(self)))
                .err()
                .unwrap_or_default(),
        );
    }
}

#[test]
fn delivery_keeps_frozen_formats_and_only_records_consented_uses_after_the_native_gate() {
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let live = andthen_storage::live::Live::open(&root, false, 4096).unwrap();
    let workspace = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    let profile = app
        .preferences
        .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.join("prefs"))));
    let monitor = app.clipboard(8);
    let event = Uuid::new_v4();
    let key = Content {
        text: "🖋️🌍 原稿",
        rich: Some(b"native"),
        ..Default::default()
    }
    .save(&live, event.to_string().to_ascii_uppercase(), 100.)
    .unwrap();
    let entry = Entry {
        id: Uuid::parse_str(&key).unwrap().into_bytes(),
        event: event.into_bytes(),
        has_event: true,
        original: true,
        plain: false,
        version: 1,
    };
    install(Board {
        group: |_, _, _| panic!("unexpected multi-item write"),
        generation: || SEQ.get(),
        readable: |_| true,
        copied: || {},
        png: |_| panic!("text cannot request image conversion"),
        bitmap: None,
        write: |output, _, _| {
            WRITES
                .with_borrow_mut(|v| v.push((output.text.clone().unwrap(), output.rich.is_some())));
            SEQ.set(SEQ.get() + 1);
            Write::Published {
                generation: SEQ.get(),
                application: Some("test.app".into()),
            }
        },
    });
    // A paste that finishes reading an old row must not clear a newer
    // clipboard, nor insert a keystroke into the target afterwards.
    let delayed = crate::workspace::jobs::runtime()
        .unwrap()
        .block_on(Request::selected(entry, false).prepare(Builtin::Paste));
    SEQ.set(SEQ.get() + 1);
    let target = Receiver::default();
    assert_eq!(
        delayed.and_then(|packet| packet.send(Some(&target))),
        Err(STALE)
    );
    assert_eq!(target.sent.get(), 0);
    assert!(WRITES.take().is_empty());
    let private = Receiver::default();
    private.submit(entry);
    assert_eq!(private.sent.get(), 1);
    assert_eq!(private.problem.get(), 0);
    let stale = Receiver::default();
    stale.submit(Entry {
        version: 2,
        ..entry
    });
    assert_eq!(stale.problem.get(), STALE);
    profile.remember(true);
    let replaced = Receiver {
        replace: true,
        ..Default::default()
    };
    replaced.submit(Entry {
        plain: true,
        ..entry
    });
    assert_eq!(replaced.sent.get(), 0);
    assert_eq!(replaced.problem.get(), CHANGED);
    let inserted = Receiver::default();
    inserted.submit(entry);
    assert_eq!(inserted.sent.get(), 1);
    assert_eq!(inserted.problem.get(), 0);
    assert_eq!(
        WRITES.take(),
        vec![
            ("🖋️🌍 原稿".into(), true),
            ("🖋️🌍 原稿".into(), false),
            ("🖋️🌍 原稿".into(), true)
        ]
    );
    let (tx, rx) = std::sync::mpsc::channel();
    monitor.journal.submit(move || tx.send(()).unwrap());
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    let mut rows = vec![];
    live.read(|db, _| {
        db.usage_page(&key, None, 10, |_, row| {
            rows.push(serde_json::from_slice::<serde_json::Value>(row).unwrap());
            Ok(())
        })
    })
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["action"], "paste");
    assert_eq!(rows[0]["app"], "文稿");
    assert_eq!(rows[1]["action"], "copy");
    // The intermediate board write is a delivery step. It must never
    // become a new history observation or shadow the original rich event.
    assert_eq!(rows[1]["id"], event.to_string().to_ascii_uppercase());
    assert_eq!(rows[1]["format"], "原格式");
    assert_eq!(monitor.identity(SEQ.get()).0.as_deref(), Some("AndThen"));
    BOARD.set(None);
    drop((monitor, app, workspace, live));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_copy_and_paste_convert_the_frozen_non_png_before_checking_pixels() {
    const TIFF: &[u8] = b"TIFF fixture";
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let live = andthen_storage::live::Live::open(&root, false, 4 << 20).unwrap();
    let workspace = DesktopWorkspace::isolated(live.clone());
    DesktopWorkspace::application()
        .unwrap()
        .preferences
        .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.join("prefs"))))
        .remember(false);
    let event = Uuid::new_v4();
    let owner = Content {
        image: Some(TIFF),
        ..Default::default()
    }
    .save(&live, event.to_string(), 100.)
    .unwrap();
    let entry = Entry {
        id: Uuid::parse_str(&owner).unwrap().into_bytes(),
        version: 1,
        event: event.into_bytes(),
        has_event: true,
        ..Default::default()
    };
    let board = Board {
        group: |_, _, _| panic!("unexpected multi-item write"),
        generation: || SEQ.get(),
        readable: |_| unreachable!(),
        copied: || {},
        png: |original| {
            assert_eq!(original, TIFF);
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(3, 2)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            Some(png.into_inner())
        },
        bitmap: Some(|png| {
            assert_eq!(crate::local::decode(png).unwrap().width(), 3);
            Some(vec![1, 2, 3])
        }),
        write: |value, bitmap, _| {
            assert_eq!(crate::local::decode(&value.composite).unwrap().height(), 2);
            assert_eq!(bitmap, Some([1, 2, 3].as_slice()));
            assert!(value.markup.is_none());
            SEQ.set(SEQ.get() + 1);
            Write::Published {
                generation: SEQ.get(),
                application: None,
            }
        },
    };
    let runtime = crate::workspace::jobs::runtime().unwrap();
    let initial = SEQ.get();
    install(Board {
        png: |_| Some(b"\x89PNG\r\n\x1a\ninvalid".to_vec()),
        ..board
    });
    assert!(matches!(
        runtime.block_on(Request::replay(entry, None).prepare(Builtin::Copy)),
        Err(FORMAT)
    ));
    install(board);
    runtime
        .block_on(copy_entry(Request::replay(entry, None), || true))
        .unwrap();
    let receiver = Receiver {
        image: true,
        ..Default::default()
    };
    receiver.submit(entry);
    assert_eq!(receiver.problem.get(), 0);
    assert_eq!(receiver.sent.get(), 1);
    assert_eq!(SEQ.get(), initial + 2);
    BOARD.set(None);
    drop((workspace, live));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn conversion_preserves_archive_bytes_and_seals_the_exact_published_png() {
    const TIFF: &[u8] = b"TIFF fixture";
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
    let mut masks = Vec::new();
    plist::to_writer_binary(
        &mut masks,
        &serde_json::json!({"version":1,"marks":[],"sealedMasks":[[[0.1,0.2],[0.3,0.4]]]}),
    )
    .unwrap();
    let mut value = Output {
        markup: Some(masks.clone()),
        composite: TIFF.to_vec(),
        ..Default::default()
    };
    assert_eq!(load::normalize(&mut value, |_| None), Err(OFFLINE));
    assert_eq!(
        load::normalize(&mut value, |_| Some(PNG.to_vec()))
            .unwrap()
            .as_deref(),
        Some(TIFF)
    );
    assert_eq!(value.composite, PNG);
    assert_eq!(value.markup.as_ref(), Some(&masks));
    value.markup = Some(b"corrupt".to_vec());
    assert!(load::normalize(&mut value, |_| panic!()).is_err());
}

#[test]
fn qr_and_sealed_pin_copies_publish_independent_pixels_without_history() {
    use crate::{
        content::Origin,
        input::monitor::NativeSnapshot,
        input::output::Layout,
        input::output::Receipt,
        operations::{Delivery, Devices},
        qr::Artwork,
        qr::Generation,
        workspace::jobs,
    };
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let live = andthen_storage::live::Live::open(&root, false, 4 << 20).unwrap();
    let workspace = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    app.preferences
        .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.join("prefs"))))
        .remember(true);
    let monitor = app.clipboard(8);
    let revision = live.revision();
    let source = app.tasks.temporary("临时码图", Origin::Selection);
    let generated = jobs::runtime()
        .unwrap()
        .block_on(
            Generation::start(app.tasks.clone(), source, 512)
                .unwrap()
                .render(),
        )
        .unwrap();
    let png = Artwork::encode("临时码图", 512).unwrap().into_png();
    let board = Board {
        generation: || SEQ.get(),
        bitmap: None,
        png: |_| panic!("PNG already encoded"),
        readable: |_| unreachable!(),
        copied: || unreachable!(),
        group: |_, _, _| unreachable!(),
        write: |value, _, _| {
            assert!(value.markup.is_none());
            assert_eq!(
                value.composite,
                Artwork::encode("临时码图", 512)
                    .unwrap()
                    .into_png()
                    .as_ref()
            );
            SEQ.set(SEQ.get() + 1);
            if SEQ.get() == 11 {
                return Write::Unknown(11);
            }
            Write::Published {
                generation: SEQ.get(),
                application: Some("test.app".into()),
            }
        },
    };
    install(board);
    let read = || {
        let items = [NativeSnapshot::image(
            std::sync::Arc::new(png.to_vec()),
            |_| None,
        )];
        let layout = if cfg!(windows) {
            Layout::Windows
        } else {
            Layout::Mac
        };
        let positions = layout.positions(&items).unwrap();
        app.verify_clipboard_read(SEQ.get(), &positions, &items)?;
        let [item] = items;
        let copy = app.tasks.reader().unwrap().preview(item).unwrap();
        let frame = copy.single().unwrap().session_image().unwrap();
        assert_eq!(frame.pixels, png);
        assert!(frame.markup.is_none());
        Ok::<_, i32>(())
    };
    let queue = jobs::bind();
    app.tasks.connect(Devices {
        clipboard_layout: if cfg!(windows) {
            Layout::Windows
        } else {
            Layout::Mac
        },
        codes: None,
        video: None,
        recognize: |_, _, _| unreachable!(),
        copy_intent: || BOARD.get().unwrap().intent(),
        write: |_, intent, items| {
            let [NativeSnapshot::Image { data, .. }] = items.items else {
                panic!("expected one QR image")
            };
            assert!(intent.consume(Some(Sequence(SEQ.get() as u64))));
            (BOARD.get().unwrap().write)(&Output::generated(data.as_ref().clone()), None, intent)
        },
    });
    let receipt = generated.invoke(&app.tasks, Delivery::Copy).unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let receipt = jobs::runtime().unwrap().block_on(receipt).unwrap();
    assert_eq!(receipt.outcome, Fact::Confirmed);
    jobs::shutdown();
    assert_eq!(SEQ.get(), 9);
    read().unwrap();

    let mut masks = Vec::new();
    plist::to_writer_binary(
        &mut masks,
        &serde_json::json!({"version":1,"marks":[],"sealedMasks":[[[0.1,0.2],[0.3,0.4]]]}),
    )
    .unwrap();
    let copy = |intent| {
        let mut value = Output::generated(png.to_vec());
        value.markup = Some(masks.clone());
        copy_temporary_image(value, None, intent)
    };
    let stale = board.intent();
    let current = board.intent();
    assert!(matches!(copy(stale), Receipt::Failed));
    assert!(matches!(copy(current), Receipt::Copied));
    assert!(matches!(copy(current), Receipt::Failed));
    assert_eq!(SEQ.get(), 10);
    read().unwrap();
    assert!(matches!(copy(board.intent()), Receipt::Unknown));
    assert!(read().is_err());
    assert_eq!(SEQ.get(), 11);

    let (tx, rx) = std::sync::mpsc::channel();
    monitor.journal.submit(move || tx.send(()).unwrap());
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert_eq!(live.revision(), revision);
    assert!(
        live.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
            .is_empty()
    );
    assert!(app.tasks.history.pending().is_empty());
    BOARD.set(None);
    drop((monitor, app, workspace, live));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn real_queue_records_board_and_insertion_facts_and_never_replays_uncertain_sends() {
    use std::time::{Duration, Instant};
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Fault {
        Clean,
        LostTarget,
        Changed,
        NewIntent,
        Permission,
        SameGeneration,
        PartialWrite,
        LostReservationReply,
        OfflineAfterCopy,
        StaleAfterCopy,
        UnknownSend,
        Local,
    }
    thread_local! {
        static INTENT:Cell<Uuid>=const{Cell::new(Uuid::nil())};
        static FAULT:Cell<Fault>=const{Cell::new(Fault::Clean)};
        static BOARDS:Cell<usize>=const{Cell::new(0)};
        static FILE_CHECKS:Cell<usize>=const{Cell::new(0)};
    }
    fn steps() -> Vec<Option<Fact>> {
        DesktopWorkspace::store()
            .unwrap()
            .read(|db, _| db.delivery_steps(INTENT.get(), 0, 1))
            .unwrap()
    }
    #[derive(Default)]
    struct Endpoint {
        sent: Cell<usize>,
        problem: Cell<i32>,
        gates: Cell<usize>,
        item: Uuid,
    }
    impl Destination for Endpoint {
        fn validate(&self) -> Result<(), i32> {
            if FAULT.get() == Fault::LostTarget {
                Err(-611)
            } else {
                Ok(())
            }
        }
        fn active(&self) -> bool {
            FAULT.get() != Fault::Permission || BOARDS.get() == 0
        }
        fn local(&self) -> bool {
            FAULT.get() == Fault::Local
        }
        fn name(&self) -> &str {
            "Synthetic editor"
        }
        fn bundle(&self) -> Option<&str> {
            Some("org.example.editor")
        }
        fn insert(&self, text: Option<&Selection>, check: &dyn Fn() -> bool) -> Fact {
            self.gates.set(self.gates.get() + 1);
            assert_eq!(text.and_then(|source| source.single()?.text()), Some("one"));
            assert_eq!(
                steps(),
                if self.local() {
                    vec![None]
                } else {
                    vec![Some(Fact::Confirmed), None]
                }
            );
            assert!(check());
            let _hold = (FAULT.get() == Fault::StaleAfterCopy).then(|| {
                DesktopWorkspace::application()
                    .unwrap()
                    .tasks
                    .before_delete(&[self.item])
                    .unwrap()
            });
            match FAULT.get() {
                Fault::Changed => SEQ.set(SEQ.get() + 1),
                Fault::NewIntent => {
                    CopyIntent::issue(Some(Sequence(SEQ.get() as u64)));
                }
                _ => (),
            }
            if !check() {
                return Fact::Failed;
            }
            self.sent.set(self.sent.get() + 1);
            match FAULT.get() {
                Fault::Local => Fact::Confirmed,
                Fault::UnknownSend => Fact::Unknown,
                _ => Fact::Sent,
            }
        }
    }
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let live = andthen_storage::live::Live::open(&root, false, 4096).unwrap();
    let owner = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    app.preferences
        .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.join("prefs"))))
        .remember(true);
    let monitor = app.clipboard(8);
    let path = root.join("file.png");
    std::fs::write(&path, b"file").unwrap();
    let entry = |text: &str| {
        let id = Uuid::new_v4();
        let owner = Content {
            text,
            details: crate::input::archive::Details {
                files: if text == "file" {
                    vec![path.to_string_lossy().into_owned()]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            ..Default::default()
        }
        .save(&live, id.to_string().to_ascii_uppercase(), 100.)
        .unwrap();
        Entry {
            id: Uuid::parse_str(&owner).unwrap().into_bytes(),
            version: 1,
            event: id.into_bytes(),
            has_event: true,
            plain: false,
            original: false,
        }
    };
    let one = entry("one");
    let two = entry("two");
    let file = entry("file");
    install(Board {
        group: |_, _, _| panic!(),
        generation: || SEQ.get(),
        readable: |_| {
            FILE_CHECKS.set(FILE_CHECKS.get() + 1);
            FAULT.get() != Fault::OfflineAfterCopy || BOARDS.get() == 0
        },
        copied: || {},
        png: |_| panic!(),
        bitmap: None,
        write: |_, _, _| {
            assert_eq!(steps(), vec![None]);
            BOARDS.set(BOARDS.get() + 1);
            if FAULT.get() != Fault::SameGeneration {
                SEQ.set(SEQ.get() + 1);
            }
            if FAULT.get() == Fault::PartialWrite {
                return Write::Unknown(SEQ.get());
            }
            if FAULT.get() == Fault::LostReservationReply {
                // The registration reached disk, but the caller never
                // acquired the one-shot permit for this attempt.
                DesktopWorkspace::store()
                    .unwrap()
                    .begin_insertion(INTENT.get(), 0, 1)
                    .unwrap();
            }
            Write::Published {
                generation: SEQ.get(),
                application: Some("test".into()),
            }
        },
    });
    use Fault::*;
    for (fault, boards, sent, expected) in [
        (LostTarget, 0, 0, vec![Some(Fact::Failed)]),
        (
            OfflineAfterCopy,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (
            StaleAfterCopy,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (PartialWrite, 1, 0, vec![Some(Fact::Unknown)]),
        (SameGeneration, 1, 0, vec![Some(Fact::Unknown)]),
        (
            LostReservationReply,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (
            Permission,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (
            Changed,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (
            NewIntent,
            1,
            0,
            vec![Some(Fact::Confirmed), Some(Fact::Failed)],
        ),
        (
            UnknownSend,
            1,
            1,
            vec![Some(Fact::Confirmed), Some(Fact::Unknown)],
        ),
        (
            Fault::Clean,
            1,
            1,
            vec![Some(Fact::Confirmed), Some(Fact::Sent)],
        ),
        (Local, 0, 1, vec![Some(Fact::Confirmed)]),
    ] {
        BOARDS.set(0);
        FILE_CHECKS.set(0);
        FAULT.set(fault);
        let one = if fault == OfflineAfterCopy { file } else { one };
        let queue = Session::freeze(&[one, two]).unwrap();
        let endpoint = Endpoint {
            item: Uuid::from_bytes(one.id),
            ..Default::default()
        };
        let request = Request::selected(one, endpoint.local());
        INTENT.set(request.delivery_id);
        let prepared = crate::workspace::jobs::runtime()
            .unwrap()
            .block_on(request.prepare(Builtin::Paste));
        assert_eq!(steps(), vec![None]);
        let result = queue
            .submit(
                one,
                false,
                || true,
                || prepared?.send(Some(&endpoint)).map(|_| true),
            )
            .unwrap();
        endpoint.problem.set(result.err().unwrap_or_default());
        assert_eq!(BOARDS.get(), boards, "{fault:?}");
        assert_eq!(endpoint.sent.get(), sent, "{fault:?}");
        assert!(endpoint.gates.get() <= 1);
        let advanced = matches!(fault, Fault::Clean | Local);
        assert_eq!(
            queue.current(),
            Some(if advanced { two } else { one }),
            "{fault:?}"
        );
        match fault {
            PartialWrite | SameGeneration => assert_eq!(endpoint.problem.get(), UNKNOWN),
            UnknownSend => assert_eq!(endpoint.problem.get(), UNKNOWN_INSERTION),
            OfflineAfterCopy => {
                // Check once before writing and again at the insertion boundary.
                assert_eq!(FILE_CHECKS.get(), 2);
                assert_eq!(endpoint.problem.get(), COPIED_OFFLINE);
            }
            StaleAfterCopy => assert_eq!(endpoint.problem.get(), COPIED_STALE),
            LostReservationReply | Permission => {
                assert_eq!(endpoint.gates.get(), 0);
                assert_eq!(endpoint.problem.get(), COPY_ONLY);
            }
            _ => {}
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while steps().contains(&Option::None) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(steps(), expected, "{fault:?}");
        assert_eq!(BOARDS.get(), boards);
        assert_eq!(endpoint.sent.get(), sent);
        let _ = app.tasks.pending();
    }
    BOARD.set(Option::None);
    let (tx, rx) = std::sync::mpsc::channel();
    monitor.journal.submit(move || tx.send(()).unwrap());
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    drop((monitor, app, owner, live));
    std::fs::remove_dir_all(root).unwrap();
}
