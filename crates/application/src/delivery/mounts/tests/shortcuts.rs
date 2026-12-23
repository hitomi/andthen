//! Windows observes PNG and DIB at the same native position. Only those
//! bytes cross the device boundary. No layer or mask is supplied on read.
use super::*;
use crate::{
    capture::recognition::{composite::Composite, observations::Lines},
    input::{
        archive::encode_seal,
        monitor::NativeSnapshot as Item,
        output::{
            ClipboardDevice, ClipboardItem, CopyIntent, Format, Layout, NativeRead, NativeWrite,
            Position,
        },
    },
    platform::{ReadError, Sequence},
    preferences::Profile,
};

#[derive(Default)]
struct Board {
    image: RefCell<Option<Item>>,
    writes: Cell<u64>,
    reads: Cell<u64>,
}

fn position(format: Format) -> Position {
    Position {
        format,
        material: 0,
        item: 0,
        file: None,
        offset: None,
    }
}

impl ClipboardDevice for Board {
    fn layout(&self) -> Layout {
        Layout::Windows
    }
    fn sequence(&self) -> Option<Sequence> {
        Some(Sequence(10 + self.writes.get()))
    }
    fn write(&self, items: &[Item], _: CopyIntent) -> NativeWrite {
        let positions = match items {
            [Item::Image { masks: None, .. }] => {
                vec![position(Format::Png), position(Format::Bitmap)]
            }
            [Item::Text { .. }] => vec![position(Format::Plain)],
            _ => panic!("unexpected clipboard representation"),
        };
        self.writes.set(self.writes.get() + 1);
        self.image.replace(Some(items[0].clone()));
        NativeWrite::Written {
            generation: self.sequence().unwrap().0 as i64,
            application: None,
            positions,
        }
    }
}
impl Board {
    fn read(&self) -> Result<NativeRead, ReadError> {
        self.reads.set(self.reads.get() + 1);
        Ok(NativeRead {
            material: self.image.borrow().clone().ok_or(ReadError::Unavailable)?,
            positions: vec![position(Format::Png), position(Format::Bitmap)],
        })
    }
}

#[test]
fn qr_shortcuts_and_plain_paste_keep_the_original_use_grant() {
    use crate::{
        input::{
            incoming::Imported,
            output::{Receipt, Write},
        },
        platform::ClipboardContent,
        qr::Generation,
    };
    let directory = Sandbox::new();
    let _queue = jobs::bind();
    let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    let board = Board::default();
    let grant = app.authorize_import(Uuid::new_v4()).unwrap();
    let received = app
        .begin_import(&grant, Uuid::new_v4())
        .unwrap()
        .with_copy(&board)
        .unwrap()
        .read(|| Ok(Imported::Text("for QR".into())))
        .unwrap();
    assert!(matches!(
        received.copy(&app, &board),
        Ok(Write::Published { .. })
    ));
    drop(received);
    let runtime = jobs::runtime().unwrap();
    let sequence = || board.sequence().ok_or(ReadError::Unavailable);
    let original = sequence().unwrap();
    let open = || {
        runtime.block_on(app.open_clipboard_item(
            original,
            async {
                Ok(NativeRead {
                    material: board.image.borrow().clone().unwrap(),
                    positions: vec![position(Format::Plain)],
                })
            },
            sequence,
        ))
    };
    let ClipboardItem::Qr(input) = open().unwrap() else {
        panic!("expected QR")
    };
    let pasted = runtime
        .block_on(app.qr_clipboard(
            original,
            async { Ok(ClipboardContent::Text("for QR".into())) },
            sequence,
        ))
        .unwrap();
    let combined = app.tasks.qr_insert(None, "甲乙", 3..3, &pasted).unwrap();
    assert_eq!(combined.single().unwrap().text(), Some("甲for QR乙"));
    let independent = app.tasks.temporary("new", Origin::Authored);
    let appended = app
        .tasks
        .qr_insert(Some(&combined), "甲for QR乙", 0..0, &independent)
        .unwrap();
    let replaced = app
        .tasks
        .qr_insert(Some(&input), "for QR", 0..6, &independent)
        .unwrap();
    // Quick paste borrows the exact history occurrence without a board write.
    let event = Uuid::new_v4();
    let id = crate::input::archive::Content {
        text: "history",
        ..Default::default()
    }
    .save(
        &DesktopWorkspace::store().unwrap(),
        event.to_string().to_ascii_uppercase(),
        100.,
    )
    .unwrap();
    let history = app
        .tasks
        .reader()
        .unwrap()
        .stored_text(Uuid::parse_str(&id).unwrap(), 1, Some(event), "history")
        .unwrap();
    let quick = app
        .tasks
        .qr_insert(Some(&input), "for QR", 6..6, &history)
        .unwrap();
    assert_eq!(quick.single().unwrap().text(), Some("for QRhistory"));
    let full = app
        .tasks
        .qr_insert(Some(&input), "for QR", 0..6, &history)
        .unwrap();
    assert!(full.same_instance(&history));
    grant.revoke_use(Permission::Clipboard);
    for source in [&input, &pasted, &combined, &appended, &quick] {
        let fragment = source
            .single()
            .unwrap()
            .clone()
            .fragment(3..6)
            .unwrap()
            .into();
        assert!(matches!(
            runtime.block_on(
                app.copy_selected_text(&fragment, |_| panic!("revoked QR source copied"))
            ),
            Receipt::Failed
        ));
    }
    let image = runtime
        .block_on(
            Generation::start(app.tasks.clone(), input.clone(), 256)
                .unwrap()
                .render(),
        )
        .unwrap();
    grant.revoke_use(Permission::Process);
    assert!(open().is_err());
    assert!(
        runtime
            .block_on(app.qr_clipboard(
                original,
                async { panic!("revoked QR source read") },
                sequence
            ))
            .is_err()
    );
    assert!(
        app.tasks
            .qr_insert(Some(&input), "for QR", 6..6, &history)
            .is_err()
    );
    assert!(full.allows(Permission::Process));
    for source in [input, pasted, combined, appended, quick] {
        assert!(Generation::start(app.tasks.clone(), source, 512).is_err());
    }
    assert!(
        image
            .selection(&app.tasks)
            .unwrap()
            .allows(Permission::Process)
    );
    assert!(replaced.allows(Permission::Clipboard));
    assert!(
        runtime
            .block_on(
                Generation::start(app.tasks.clone(), replaced, 512)
                    .unwrap()
                    .render()
            )
            .is_some()
    );
    assert_eq!(board.writes.get(), 1);
}

#[test]
fn windows_qr_or_pin_reads_at_both_gestures_and_recognizes_only_visible_pixels() {
    thread_local! {
        static BOARD: Board = Board::default();
        static CALLS: Cell<usize> = const { Cell::new(0) };
    }
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    let profile = Profile::open(&directory.0.join("settings"));
    profile.remember(false);
    assert!(app.preferences.set(Rc::new(profile)).is_ok());
    assert!(DesktopWorkspace::history_paused());
    attach();
    let revision = db.revision();
    app.tasks.connect(Devices {
        video: None,
        clipboard_layout: Layout::Windows,
        codes: None,
        copy_intent: || CopyIntent::issue(BOARD.with(ClipboardDevice::sequence)),
        write: |app, intent, items| BOARD.with(|board| app.write_clipboard(intent, board, items)),
        recognize: |pixels, seal, done| {
            CALLS.set(CALLS.get() + 1);
            BOARD.with(|board| {
                let Some(Item::Image { data, .. }) = &*board.image.borrow() else {
                    panic!("no copy")
                };
                assert_eq!(&pixels, data.as_ref());
            });
            let input = Composite::load(&pixels, seal.as_deref(), 4096).unwrap();
            assert_eq!(input.pixels.dimensions(), (64, 32));
            for (x, y, pixel) in input.pixels.enumerate_pixels() {
                let excluded = (8..24).contains(&x) && (8..16).contains(&y);
                assert_eq!(pixel[0], if excluded { 255 } else { 0 });
            }
            let mut lines = Lines::default();
            for (word, x) in [("hidden", 0.2), ("visible", 0.7)] {
                if input.allowed(Rect::new(x, 0.3, 0.1, 0.1)) {
                    lines.push(word);
                }
            }
            done(Ok(Rc::from(lines.finish())));
            Box::new(|| {})
        },
    });
    {
        let mut png = std::io::Cursor::new(Vec::new());
        image::GrayImage::new(64, 32)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let seal = encode_seal(&[Rect::new(0.125, 0.25, 0.25, 0.25)]).unwrap();
        let source = app
            .tasks
            .reader()
            .unwrap()
            .temporary_image(
                png.into_inner().into(),
                Some(seal.into()),
                Origin::Screenshot,
            )
            .unwrap();
        let copied = action(&app, &source, Builtin::Copy);
        pump(&queue);
        assert_eq!(
            copied.snapshot().unwrap().deliveries[0].outcome,
            delivery::Outcome::Confirmed
        );
    }
    let runtime = jobs::runtime().unwrap();
    let sequence = || {
        BOARD
            .with(ClipboardDevice::sequence)
            .ok_or(ReadError::Unavailable)
    };
    let open = |trigger, read| {
        runtime.block_on(app.open_clipboard_item(trigger, std::future::ready(read), sequence))
    };
    let global = sequence().unwrap();
    assert_eq!(global, Sequence(11));
    assert_eq!(BOARD.with(|b| b.reads.get()), 0);
    // The local command samples at dispatch. WM_HOTKEY carries the sample
    // from the native message, even when the foreground queue runs later.
    let mut windows = vec![];
    for trigger in [sequence().unwrap(), global] {
        let ClipboardItem::Pin(receipt) = open(trigger, BOARD.with(Board::read)).unwrap() else {
            panic!("a protected image should mount");
        };
        pump(&queue);
        runtime.block_on(receipt.mounted()).unwrap();
        let opened = OPENED.take();
        assert_eq!(opened.len(), 1);
        let input = restored(&opened[0]);
        let scan = action(&app, &input, Builtin::RecognizeText);
        pump(&queue);
        let result = scan.snapshot().unwrap().ready.unwrap();
        assert_eq!(result.single().unwrap().text(), Some("visible"));
        assert_eq!(result.single().unwrap().retention(), Retention::Session);
        windows.push(opened[0].clone());
    }
    assert_ne!(windows[0], windows[1]);
    assert_eq!(BOARD.with(|b| b.reads.get()), 2);
    for window in windows {
        assert!(pins::remove(&window));
    }
    pump(&queue);
    assert!(app.tasks.pending().is_empty());
    assert!(matches!(
        open(global, Err(ReadError::Sensitive)),
        Err(ReadError::Sensitive)
    ));
    assert!(matches!(
        open(global, Err(ReadError::Unavailable)),
        Err(ReadError::Unavailable)
    ));
    let mut incomplete = BOARD.with(Board::read).unwrap();
    incomplete.positions.pop();
    assert!(matches!(
        open(global, Ok(incomplete)),
        Err(ReadError::Unsupported)
    ));
    let mut wrong = BOARD.with(Board::read).unwrap();
    wrong.positions[1].format = Format::BitmapV5;
    assert!(matches!(
        open(global, Ok(wrong)),
        Err(ReadError::Unsupported)
    ));
    let samples = Cell::new(11);
    let changed = runtime.block_on(app.open_clipboard_item(
        global,
        async { BOARD.with(Board::read) },
        || Ok(Sequence(samples.replace(12))),
    ));
    assert!(matches!(changed, Err(ReadError::Changed)));
    assert!(OPENED.take().is_empty());
    assert!(queue.is_empty());
    REJECT.set(true);
    let ClipboardItem::Pin(receipt) = open(global, BOARD.with(Board::read)).unwrap() else {
        panic!("missing pin receipt");
    };
    pump(&queue);
    assert!(runtime.block_on(receipt.mounted()).is_err());
    let rejected = OPENED.take();
    assert_eq!(rejected.len(), 1);
    assert!(pins::view(&rejected[0]).is_none());
    let text = NativeRead {
        material: Item::plain("for QR".into()),
        positions: vec![position(Format::Plain)],
    };
    let qr = runtime
        .block_on(app.open_clipboard_item(Sequence(12), async { Ok(text) }, || Ok(Sequence(12))));
    assert!(
        matches!(qr, Ok(ClipboardItem::Qr(value)) if value.single().unwrap().text() == Some("for QR"))
    );
    assert!(OPENED.take().is_empty());
    assert_eq!(CALLS.get(), 2);
    assert_eq!(BOARD.with(|b| b.writes.get()), 1);
    assert_eq!(db.revision(), revision);
    assert!(
        db.read(|catalog, _| catalog.clipboard_page("", "all", false, Default::default(), 1))
            .unwrap()
            .is_empty()
    );
    assert!(db.pending_publications().unwrap().is_empty());
}
