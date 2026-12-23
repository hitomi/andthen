use super::*;
use crate::{input::QuickEffect, preferences::Profile};
use andthen_storage::live::Live;

#[derive(Default)]
struct Field {
    panel: Cell<i64>,
    valid: Cell<bool>,
    inserted: RefCell<Vec<String>>,
}
impl surface::LocalEditor for Rc<Field> {
    fn bind(&self, window: i64) {
        self.panel.set(window);
    }
    fn current(&self) -> bool {
        self.valid.get()
    }
    fn insert(&self, input: &crate::content::Selection, gate: &dyn Fn() -> bool) -> bool {
        if !self.current() || !gate() {
            return false;
        }
        let item = input.single().unwrap();
        assert_eq!(item.retention(), crate::content::Retention::Library);
        assert!(item.occurrence().is_some());
        self.inserted.borrow_mut().push(item.text().unwrap().into());
        true
    }
}

struct FrameBytes {
    index: Option<usize>,
    format: crate::input::output::Format,
    data: std::sync::Arc<Vec<u8>>,
}
struct Mock {
    recognized: RefCell<Option<crate::capture::recognition::Still>>,
    images: RefCell<Vec<FrameBytes>>,
    file: RefCell<Option<String>>,
    local: RefCell<Option<Rc<Field>>>,
    native_focus: Cell<usize>,
    geometry: Cell<Option<(Rect, Rect)>>,
    selection: Cell<&'static str>,
    board_text: Cell<&'static str>,
    copied: Cell<bool>,
    insertions: Cell<usize>,
    conflict: Cell<bool>,
    reads: Cell<usize>,
    checks: Cell<usize>,
    count: Cell<i64>,
    moved: Cell<bool>,
    lost: Cell<bool>,
    processing: Cell<Option<u64>>,
    palette: Cell<i32>,
    window: Cell<u64>,
    review: Cell<Option<u64>>,
    failure: Cell<i32>,
}

impl TargetPort for Mock {
    fn target(&self, op: Op, _: u64, _: i64) -> Option<Reading> {
        let mock = self;
        let geometry = mock.geometry.get();
        let facts = Facts {
            pid: 123,
            anchor: geometry.map_or(Rect::new(100., 90., 0., 24.), |pair| pair.0),
            window: geometry.map(|pair| pair.1).unwrap_or_default(),
            has_window: geometry.is_some(),
            current: !mock.lost.get(),
            located: true,
            ..Default::default()
        };
        let mut text = "";
        match op {
            Op::Acquire | Op::Validate | Op::Bind => {
                mock.native_focus.set(mock.native_focus.get() + 1);
            }
            Op::Selection => text = mock.selection.get(),
            Op::Shortcut => {
                text = mock.selection.get();
                if mock.moved.get() {
                    mock.selection.set("另一段");
                }
            }
            Op::Check => {
                mock.checks.set(mock.checks.get() + 1);
                text = mock.selection.get();
            }
            _ => (),
        }
        Some(Reading {
            facts,
            app: Some("Browser".into()),
            bundle: Some("test".into()),
            url: Some("https://example.org".into()),
            text: (!text.is_empty()).then(|| text.to_owned()),
            ..Default::default()
        })
    }
    fn post(&self, _: u64, copy: bool, text: bool, proof: &dyn Fn() -> bool) -> Post {
        if !proof() {
            return Post::Changed;
        }
        if copy {
            self.copied.set(true);
            self.count.set(self.count.get() + 1);
        } else if text {
            self.insertions.set(self.insertions.get() + 1);
        }
        Post::Ok
    }
}
impl Reader for Mock {
    fn activity(&self) -> Activity {
        Activity {
            pid: 123,
            bundle: Some("test".into()),
            generation: self.count.get(),
            pressed: false,
        }
    }
    fn authorized(&self, bundle: Option<&str>) -> bool {
        bundle == Some("test")
    }
    fn displays(&self) -> (Vec<Rect>, Vec<Rect>) {
        let main = Rect::new(0., 0., 500., 450.);
        (
            vec![main, Rect::new(-300., -40., 300., 700.)],
            vec![main, Rect::new(-300., -40., 300., 670.)],
        )
    }
    fn editor(&self, _: i64) -> Option<surface::Editor> {
        Some(surface::Editor {
            name: "AndThen".into(),
            bundle: Some("test".into()),
            lease: Box::new(self.local.borrow().clone()?),
        })
    }
    fn control(&self, _: Option<&str>, _: &str) {}
    fn generation(&self) -> Option<i64> {
        Some(self.count.get())
    }
    fn position(&self) -> Rect {
        Rect::default()
    }
    fn header(&self) -> Option<monitor::Header> {
        Some(monitor::Header {
            markers: [if self.conflict.get() {
                "other".into()
            } else {
                "test".into()
            }]
            .into(),
            ..Default::default()
        })
    }
    fn recognize(&self, image: crate::capture::recognition::Still, qr: bool) -> bool {
        assert!(qr);
        self.recognized.replace(Some(image));
        true
    }
    fn read(&self) -> Result<crate::input::output::NativeRead, ReadError> {
        self.reads.set(self.reads.get() + 1);
        if self.moved.get() {
            self.count.set(self.count.get() + 1);
        }
        use crate::input::output::{Format, NativeRead, Position};
        if let Some(path) = self.file.borrow().clone() {
            return Ok(NativeRead {
                material: monitor::NativeSnapshot::Files {
                    paths: vec![path],
                    describe: |_| None,
                },
                positions: vec![Position {
                    format: Format::FileUrl,
                    material: 0,
                    item: 0,
                    file: Some(0),
                    offset: None,
                }],
            });
        }
        let raw = self.images.borrow();
        if !raw.is_empty() {
            let mut positions = Vec::new();
            let mut items = Vec::new();
            for (item, frame) in raw.iter().enumerate() {
                let pixel = Position {
                    material: item,
                    item,
                    format: frame.format,
                    file: None,
                    offset: None,
                };
                positions.push(pixel);
                if frame.index.is_some() {
                    positions.push(Position {
                        format: Format::ItemIndex,
                        offset: frame.index,
                        ..pixel
                    });
                }
                items.push(monitor::NativeSnapshot::image(
                    frame.data.clone(),
                    |bytes| crate::local::preview(&crate::local::decode(bytes).ok()?).ok(),
                ));
            }
            return Ok(NativeRead {
                material: if items.len() == 1 {
                    items.pop().unwrap()
                } else {
                    monitor::NativeSnapshot::Group(items)
                },
                positions,
            });
        }
        Ok(NativeRead {
            material: monitor::NativeSnapshot::plain(self.board_text.get().into()),
            positions: vec![Position {
                format: Format::Plain,
                material: 0,
                item: 0,
                file: None,
                offset: None,
            }],
        })
    }
}
impl surface::Screens for Mock {
    fn processing_focus(&self) -> Option<u64> {
        self.processing.get()
    }
    fn observe(&self, _: i32, _: bool, _: bool) {}
    fn present(&self, _: Rect, _: usize, state: surface::Projection) -> u64 {
        self.palette.set(state.mode);
        self.window.set(self.window.get() + 1);
        self.refresh(self.window.get(), state);
        self.window.get()
    }
    fn refresh(&self, _: u64, state: surface::Projection) {
        self.review.set(state.review);
        self.failure.set(state.failure);
    }
    fn close(&self, _: u64) {
        self.palette.set(0);
    }
    fn progress(&self, _: Rect, _: bool, _: bool, _: i32) -> u64 {
        18
    }
    fn end_progress(&self, _: u64) {}
    fn focus(&self, _: u64, _: bool) {}
    fn move_window(&self, _: u64, _: Rect, _: usize) {}
    fn feedback(&self, _: i32) {}
}
fn fixture(body: impl FnOnce(Rc<Driver>, Rc<Mock>)) {
    let dir = std::env::temp_dir().join(format!("andthen-bubbles-{}", uuid::Uuid::new_v4()));
    {
        let db = Live::open(&dir, false, 4096).unwrap();
        let _desktop = DesktopWorkspace::isolated(db);
        let app = DesktopWorkspace::application().unwrap();
        let profile = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&dir.join("profile"))));
        profile.panel_edit("bubble", "", "1", true);
        let mock = Rc::new(Mock {
            recognized: RefCell::default(),
            images: RefCell::default(),
            file: RefCell::default(),
            local: RefCell::default(),
            native_focus: Cell::default(),
            geometry: Cell::default(),
            selection: Cell::new("字词"),
            board_text: Cell::new("actual browser copy"),
            copied: Cell::new(false),
            insertions: Cell::default(),
            conflict: Cell::new(false),
            reads: Cell::new(0),
            checks: Cell::new(0),
            count: Cell::new(100),
            moved: Cell::new(false),
            lost: Cell::default(),
            processing: Cell::default(),
            palette: Cell::default(),
            window: Cell::default(),
            review: Cell::default(),
            failure: Cell::default(),
        });
        assert!(start(
            mock.clone(),
            mock.clone(),
            100,
            |_| Box::pin(async {}),
            mock.clone()
        ));
        body(driver().unwrap(), mock);
        stop();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn single_video_shortcut_rechecks_board_owner_and_frozen_file_before_mounting() {
    use crate::{
        input::output::Layout, operations::Devices, pins::registry::managed as pins,
        recording::media::playback::Decode, workspace::jobs,
    };
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    static DECODES: AtomicUsize = AtomicUsize::new(0);
    thread_local! {static OPENS: Cell<usize> = const { Cell::new(0) };}
    fixture(|_, board| {
        let app = DesktopWorkspace::application().unwrap();
        let file = app.store().unwrap().root().join("clip.mp4");
        fs::write(&file, b"clip").unwrap();
        board.file.replace(Some(file.to_str().unwrap().into()));
        let previous = UI.replace(Some(Presenter {
            present: |_, _| panic!("unexpected preview"),
            retire: |_| {},
            cancel_hint: || {},
            movie: |paths| matches!(paths, [path] if path.ends_with(".mp4")),
            thumbnail: |_, _| {},
            peek: || {},
            history_changed: || {},
        }));
        pins::attach(pins::Host {
            screens: || {
                let frame = Rect::new(0., 0., 1000., 800.);
                vec![pins::Monitor::new("screen".into(), frame, frame)]
            },
            mouse: || andthen_core::Point::new(100., 200.),
            english: || true,
            checkpoint: |_| true,
            refresh: |_| {},
            open: |id| {
                OPENS.set(OPENS.get() + 1);
                pins::mounted(id);
                true
            },
        });
        app.tasks.connect(Devices {
            video: Some(|path, seconds, _| {
                DECODES.fetch_add(1, Ordering::Relaxed);
                assert_eq!(fs::read(path).unwrap(), b"clip");
                Some((
                    Decode {
                        width: 256.,
                        height: 256.,
                        cover: crate::qr::Artwork::encode("frame", 256)
                            .unwrap()
                            .into_png()
                            .to_vec(),
                    },
                    seconds,
                ))
            }),
            clipboard_layout: Layout::Mac,
            codes: None,
            copy_intent: || panic!("video pin requested a clipboard write"),
            write: |_, _, _| panic!("unexpected write"),
            recognize: |_, _, _| panic!("unexpected recognition"),
        });
        let queue = jobs::bind();
        let trigger = || {
            assert!(queue.is_empty());
            assert!(shortcut("pin", None));
            queue.try_recv().unwrap()
        };
        let reject = |job: jobs::Job| {
            jobs::runtime().unwrap().block_on(async {
                tokio::time::timeout(Duration::from_secs(5), job)
                    .await
                    .unwrap()
                    .unwrap();
            });
            assert!(queue.is_empty());
        };
        // Native read has completed. A newer system generation must stop the
        // queued handoff before even dispatching the movie reader.
        let stale = trigger();
        board.count.set(board.count.get() + 1);
        reject(stale);
        assert_eq!(DECODES.load(Ordering::Relaxed), 0);
        assert_eq!(OPENS.get(), 0);

        let run = |replace| {
            let action = trigger();
            tokio::task::LocalSet::new().block_on(jobs::runtime().unwrap(), async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let wait = tokio::task::spawn_local(action);
                    // Admission has frozen the file identity. Substitute an
                    // equal-length file at the same path before preparation.
                    let mount = queue.recv().await.unwrap();
                    if replace {
                        fs::rename(&file, file.with_extension("old")).unwrap();
                        fs::write(&file, b"swap").unwrap();
                    }
                    mount.await.unwrap();
                    wait.await.unwrap().unwrap();
                })
                .await
                .unwrap()
            });
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
        };
        run(false);
        let rows = app.pins.borrow().manager();
        let [pin] = rows.as_slice() else {
            panic!("expected one mounted video")
        };
        assert_eq!(pins::movie(&pin.id).unwrap().path(), file.to_str().unwrap());
        assert!(pins::remove(&pin.id));
        while let Ok(job) = queue.try_recv() {
            jobs::drive(job).unwrap();
        }
        run(true);
        let detached = trigger();
        stop();
        reject(detached);
        assert_eq!(DECODES.load(Ordering::Relaxed), 1);
        assert_eq!(OPENS.get(), 1);
        assert!(app.pins.borrow().manager().is_empty());
        assert_eq!(board.reads.get(), 4);
        UI.set(previous);
        jobs::shutdown();
    });
}

#[test]
fn processing_focus_preserves_only_the_frozen_frame_and_releases_the_external_target() {
    for special in [false, true] {
        fixture(|active, mock| {
            let open = || {
                let ticket = active.state.ticket();
                if special {
                    let monitor = bind(&active).unwrap();
                    tokio::runtime::Builder::new_current_thread()
                        .build()
                        .unwrap()
                        .block_on(active.copy(ticket, &monitor, None))
                        .unwrap();
                } else {
                    let input = active.sample(selection::SCHEDULE, 0);
                    active.state.probe.borrow_mut().advance(input);
                    let probe = active.state.probe.borrow().ticket;
                    assert!(active.resolve_selection(ticket, probe, None));
                }
                active.state.frame.get()
            };
            let frame = open();
            assert_eq!(active.surface.owner(), Some(123));
            mock.lost.set(true);
            mock.processing.set(Some(frame));
            let checks = mock.checks.get();
            activated(456, 456);
            changed(active.surface.mode.get());
            assert!(ClipboardFrame::is_current(frame));
            assert_eq!(active.surface.owner(), None);
            assert_eq!(mock.checks.get(), checks);

            // A focus gap during handoff can invalidate a live selection.
            // Only a matching frozen copy survives until another app takes focus.
            mock.processing.set(None);
            if special {
                assert!(validate(frame));
                activated(789, 456);
            }
            assert!(!validate(frame));
            assert!(ClipboardFrame::get(frame).is_none());

            mock.lost.set(false);
            let next = open();
            mock.processing.set(Some(frame));
            activated(456, 456);
            assert!(ClipboardFrame::get(next).is_none());

            let third = open();
            mock.processing.set(Some(third));
            activated(789, 456);
            assert!(ClipboardFrame::get(third).is_none());

            // Esc restores the source field. The next foreground poll must
            // keep this toolbar alive without reinstating the paste target.
            let toolbar = open();
            let collapse = || {
                mock.processing.set(Some(toolbar));
                mock.lost.set(true);
                activated(456, 456);
                assert_eq!(active.surface.owner(), None);
                mock.processing.set(None);
                mock.lost.set(false);
                resume_toolbar(toolbar, Some(42));
            };
            collapse();
            activated(123, 456);
            assert_eq!(active.surface.owner(), None);
            let source = ClipboardFrame::get(toolbar).unwrap();
            let command = source.toolbar(toolbar, false);
            let launch =
                || command.execute("chooseScript", "", true, |_| panic!("unexpected copy"));
            assert!(matches!(launch(), QuickEffect::Opening(_)));

            collapse();
            if special {
                mock.lost.set(true);
            } else {
                mock.selection.set("另一段");
            }
            activated(123, 456);
            if special {
                assert!(matches!(launch(), QuickEffect::Opening(_)));
                assert_eq!(active.surface.owner(), None);
                assert!(shortcut("closeInput", None));
            }
            assert!(ClipboardFrame::get(toolbar).is_none());
            assert!(matches!(launch(), QuickEffect::Stale));
            assert_eq!(mock.insertions.get(), 0);
        });
    }
}

#[test]
fn explicit_copy_survives_a_collapsed_range_and_new_board_without_reusing_the_target() {
    fixture(|active, mock| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let monitor = bind(&active).unwrap();
        let copy = || runtime.block_on(active.copy(active.state.ticket(), &monitor, None));
        mock.lost.set(true);
        assert_eq!(copy(), Err(3));
        assert_eq!(mock.reads.get(), 0);
        assert_eq!(active.state.frame.get(), 0);

        mock.lost.set(false);
        copy().unwrap();
        let token = active.state.frame.get();
        let frame = ClipboardFrame::get(token).unwrap();
        let toolbar = frame.toolbar(token, false);
        // The app collapsed its range after publishing. Position validation
        // now fails, but the user still sees the just-copied text.
        mock.selection.set("");
        mock.lost.set(true);
        assert!(matches!(
            toolbar.execute("chooseScript", "", true, |_| panic!("unexpected copy")),
            QuickEffect::Opening(_)
        ));
        activated(123, 456);
        assert_eq!(active.surface.owner(), None);
        layout_changed();
        assert!(validate(token));

        mock.processing.set(Some(token));
        mock.board_text.set("new copy");
        mock.count.set(mock.count.get() + 1);
        changed(active.surface.mode.get());
        let input = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        assert_eq!(input.single().unwrap().text(), Some("actual browser copy"));
        assert_eq!(mock.reads.get(), 1);
        mock.processing.set(None);
        mock.lost.set(false);
        command(token, "details");
        assert_eq!(mock.palette.get(), 2);
        assert!(surface::command(mock.window.get(), "enter", "", "").is_none());
        assert_eq!(mock.insertions.get(), 0);

        active.close();
        copy().unwrap();
        let next = active.state.frame.get();
        assert_ne!(token, next);
        command(token, "finishPreview");
        assert!(matches!(
            toolbar.execute("copy", "", true, |_| panic!("stale write")),
            QuickEffect::Stale
        ));
        assert_eq!(ClipboardFrame::get(next).unwrap().text, "new copy");
    });
}

#[test]
fn changed_selection_refuses_delivery_and_closed_window_drops_frame() {
    fixture(|active, mock| {
        let input = active.sample(selection::SCHEDULE, 0);
        assert_eq!(
            active.state.probe.borrow_mut().advance(input),
            selection::Action::Wait
        );
        let probe = active.state.probe.borrow().ticket;
        let ticket = active.state.ticket();
        assert!(active.resolve_selection(ticket, probe, None));
        let token = active.state.frame.get();
        let frame = ClipboardFrame::get(token).unwrap();
        assert_eq!(frame.text, "字词");
        assert!(frame.bubble_valid());
        let from_panel = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        let from_button = frame
            .selected_text(&DesktopWorkspace::application().unwrap())
            .unwrap();
        let event = from_panel.single().unwrap().occurrence().unwrap();
        assert_eq!(event.app.as_deref(), Some("Browser"));
        assert_eq!(event.url.as_deref(), Some("https://example.org"));
        assert_eq!(from_button.single().unwrap().occurrence(), Some(event));
        mock.selection.set("已更改");
        let effect = frame
            .toolbar(token, false)
            .execute("copy", "", true, |_| panic!("no stale write"));
        assert!(matches!(effect, QuickEffect::Stale));
        changed(active.surface.mode.get());
        assert!(ClipboardFrame::get(token).is_none());
        assert!(!frame.bubble_valid());
    })
}

#[test]
fn accepted_selection_keeps_the_clicked_text_and_releases_it_on_close() {
    use crate::input::output::{Receipt, Write};
    fixture(|active, mock| {
        let input = active.sample(selection::SCHEDULE, 0);
        assert_eq!(
            active.state.probe.borrow_mut().advance(input),
            selection::Action::Wait
        );
        let probe = active.state.probe.borrow().ticket;
        assert!(active.resolve_selection(active.state.ticket(), probe, None));
        let token = active.state.frame.get();
        let frame = ClipboardFrame::get(token).unwrap();
        let effect = frame
            .toolbar(token, false)
            .execute("copy", "", true, |text| {
                assert_eq!(text, "字词");
                mock.selection.set("另一段文字");
                changed(active.surface.mode.get());
                Write::Published {
                    generation: 101,
                    application: None,
                }
            });
        assert!(matches!(effect, QuickEffect::Copied(Receipt::Copied)));
        let checks = mock.checks.get();
        let input = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        assert_eq!(input.single().unwrap().text(), Some("字词"));
        assert_eq!(mock.checks.get(), checks);
        resume_toolbar(token, None);
        assert!(!ClipboardFrame::is_current(token));
        assert!(mock.checks.get() > checks);
        active.close();
        assert!(!ClipboardFrame::is_current(token));
    });
}

#[test]
fn failed_toolbar_actions_recheck_selection_without_invalidating_owned_input() {
    use crate::input::output::{Receipt, Write};
    fixture(|active, mock| {
        let input = active.sample(selection::SCHEDULE, 0);
        active.state.probe.borrow_mut().advance(input);
        let probe = active.state.probe.borrow().ticket;
        assert!(active.resolve_selection(active.state.ticket(), probe, None));
        let token = active.state.frame.get();
        let command = ClipboardFrame::get(token).unwrap().toolbar(token, false);
        assert!(matches!(
            command.execute("run", "invalid", true, |_| panic!("unexpected copy")),
            QuickEffect::Stale
        ));
        command.resume();
        let checks = mock.checks.get();
        assert!(matches!(
            command.execute("copy", "", true, |_| Write::Failed),
            QuickEffect::Copied(Receipt::Failed)
        ));
        assert!(mock.checks.get() > checks);
        let frozen = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        command.resume();
        mock.selection.set("另一段文字");
        assert!(matches!(
            command.execute("copy", "", true, |_| panic!("stale write")),
            QuickEffect::Stale
        ));
        changed(active.surface.mode.get());
        assert!(ClipboardFrame::get(token).is_none());
        assert_eq!(frozen.single().unwrap().text(), Some("字词"));
    });
}

#[test]
fn copy_hint_reuses_the_observed_payload_and_origin_without_reading_the_new_board() {
    fixture(|active, mock| {
        let queue = crate::workspace::jobs::bind();
        let observed = Record::now();
        let hint = monitor::Hint {
            event: observed,
            session: DesktopWorkspace::worker_token().unwrap(),
            generation: 100,
            material: monitor::NativeSnapshot::plain("first copy".into()),
            app: Some("Source".into()),
            url: Some("https://example.org".into()),
        };
        mock.count.set(101);
        mock.board_text.set("second copy");
        open_hint(hint);
        paste_step(&queue);
        let token = peek_view().unwrap().frame;
        let selected = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        let item = selected.single().unwrap();
        assert_eq!(item.text(), Some("first copy"));
        let event = item.occurrence().unwrap();
        assert_eq!(event.id.into_bytes(), observed.id);
        assert_eq!(event.app.as_deref(), Some("Source"));
        assert_eq!(event.url.as_deref(), Some("https://example.org"));
        assert_eq!(mock.reads.get(), 0);
        active.close();
        assert!(!ClipboardFrame::is_current(token));
        crate::workspace::jobs::shutdown();
    });
}

#[test]
fn temporary_quick_copy_and_color_conversions_cannot_enable_persistence() {
    use crate::input::output::{Receipt, Write};
    for (op, expected) in [
        ("copy", "#123456"),
        ("literal", "#123456"),
        ("rgb", "rgb(18, 52, 86)"),
    ] {
        fixture(|active, mock| {
            let app = DesktopWorkspace::application().unwrap();
            let preferences = app.preferences.get().unwrap();
            preferences.remember(true);
            assert!(preferences.allowed(false, "org.andthen.test"));
            mock.board_text.set("#123456");
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let monitor = bind(&active).unwrap();
            runtime
                .block_on(active.copy(active.state.ticket(), &monitor, None))
                .unwrap();
            let token = active.state.frame.get();
            let frame = ClipboardFrame::get(token).unwrap();
            assert!(frame.ephemeral);
            let db = app.store().unwrap();
            // The initial explicit capture also queues its own history entry.
            monitor.flush().unwrap();
            let revision = db.revision();
            let mut writes = 0;
            let reply = frame.toolbar(token, false).execute(op, "", true, |text| {
                assert_eq!(text, expected);
                writes += 1;
                Write::Published {
                    generation: 111,
                    application: Some("org.andthen.test".into()),
                }
            });
            assert!(matches!(reply, QuickEffect::Copied(Receipt::Copied)));
            assert_eq!(writes, 1);
            monitor.flush().unwrap();
            assert_eq!(db.revision(), revision);
            assert!(app.tasks.pending().is_empty());
        });
    }
}

#[test]
fn explicit_copy_uses_board_instead_of_selected_text_and_rejects_late_owners() {
    fixture(|active, mock| {
        let clock = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let monitor = bind(&active).unwrap();
        let copy = || clock.block_on(active.copy(active.state.ticket(), &monitor, None));
        assert!(copy().is_ok());
        assert!(mock.copied.get());
        assert!(!monitor.state.get().busy());
        let token = active.state.frame.get();
        let frame = ClipboardFrame::get(token).unwrap();
        assert_eq!(frame.text, "actual browser copy");
        assert!(frame.bubble_valid());
        let load = ClipboardFrame::selection_job(token).unwrap();
        let selected = std::thread::spawn(load).join().unwrap().unwrap();
        assert_eq!(
            selected.single().unwrap().text(),
            Some("actual browser copy")
        );
        assert_eq!(frame.source.as_deref(), Some("Browser"));
        let event = selected.single().unwrap().occurrence().unwrap();
        assert_eq!(event.app, frame.source);
        assert_eq!(event.url, frame.source_url());
        assert_eq!(selected.single().unwrap().member(), Some(0));
        assert_eq!(mock.checks.get(), 0);
        active.reset();
        assert!(active.state.snapshot.borrow().is_none());
        assert!(ClipboardFrame::selection_job(token).is_err());
        mock.conflict.set(true);
        assert_eq!(copy(), Err(2));
        assert_eq!(mock.reads.get(), 1);
        mock.conflict.set(false);
        mock.moved.set(true);
        assert_eq!(copy(), Err(2));
        assert!(!monitor.state.get().busy());
        assert_eq!(active.state.frame.get(), 0);
    });
}

#[test]
fn shortcut_source_checks_a_changed_selection_and_allows_blank_input() {
    fixture(|_, mock| {
        let (text, app, url, _) = shortcut::shortcut_input().unwrap();
        assert_eq!(text, "字词");
        assert_eq!(app, "Browser");
        assert_eq!(url, "https://example.org");
        mock.moved.set(true);
        assert!(shortcut::shortcut_input().is_none());
        mock.moved.set(false);
        mock.selection.set("");
        assert!(shortcut::shortcut_input().unwrap().0.is_empty());
    });
}

#[test]
fn linked_history_honors_copy_event_and_routes_ime_without_replacing_the_requested_record() {
    use crate::{
        input::{archive::Content, history::browser},
        library::new_record_id,
    };
    use andthen_core::input::{ENTER, ESCAPE, FIND, Route};
    fixture(|_, mock| {
        let db = DesktopWorkspace::store().unwrap();
        let first = new_record_id();
        let copy = Content {
            text: "同一份",
            ..Default::default()
        };
        let row = copy.save(&db, first.clone(), 1.).unwrap();
        copy.save(&db, new_record_id(), 2.).unwrap();
        Content {
            text: "另一份",
            ..Default::default()
        }
        .save(&db, new_record_id(), 3.)
        .unwrap();
        let id = uuid::Uuid::parse_str(&row).unwrap();
        let event = uuid::Uuid::parse_str(&first).unwrap();
        assert!(open_history(id, Some(event)));
        assert_eq!(mock.palette.get(), 2);
        let page = browser::current().unwrap();
        assert!(
            page.active
                .unwrap()
                .key
                .starts_with(&format!("{id}/1/{event}/"))
        );
        let action = |key, marked, command| {
            palette_key(
                mock.window.get(),
                andthen_core::input::Event {
                    mode: 2,
                    key,
                    marked,
                    command_only: command,
                    ..Default::default()
                },
                Default::default(),
            )
        };
        assert_eq!(action(ENTER, true, false), Route::Pass);
        assert_eq!(action(ENTER, false, false), Route::Confirm);
        assert_eq!(action(FIND, false, true), Route::FocusSearch);
        assert!(browser::current().unwrap().searching);
        assert_eq!(action(ESCAPE, false, false), Route::EndSearch);
        assert!(!browser::current().unwrap().searching);
        assert!(open_history(id, None));
        assert_eq!(browser::focused(), Some(id.into_bytes()));
    });
}

fn paste_step(queue: &async_channel::Receiver<crate::workspace::jobs::Job>) {
    crate::workspace::jobs::runtime()
        .unwrap()
        .block_on(queue.try_recv().unwrap())
        .unwrap();
}

#[test]
fn deferred_enter_and_click_never_paste_after_navigation_or_retargeting() {
    use crate::{input::archive::Content, library::new_record_id, workspace::jobs};
    use andthen_core::input::{DOWN, ENTER, Event, Route};
    fixture(|_, mock| {
        let store = DesktopWorkspace::store().unwrap();
        for (text, stamp) in [("second", 1.), ("first", 2.)] {
            Content {
                text,
                ..Default::default()
            }
            .save(&store, new_record_id(), stamp)
            .unwrap();
        }
        let field = Rc::new(Field::default());
        field.valid.set(true);
        mock.local.replace(Some(field.clone()));
        let queue = jobs::bind();
        assert!(shortcut("paste", None));
        let token = mock.window.get();
        let press = |key| {
            palette_key(
                token,
                Event {
                    mode: 1,
                    key,
                    ..Default::default()
                },
                Default::default(),
            )
        };
        assert_eq!(press(ENTER), Route::Confirm);
        let (paste, first) = surface::command(token, "enter", "", "").unwrap();
        assert!(paste);
        let row = crate::input::history::browser::current()
            .unwrap()
            .active
            .unwrap()
            .key;
        let (_, click) = surface::command(token, "confirm", &row, "").unwrap();
        assert_eq!(press(DOWN), Route::Next);
        first();
        click();
        assert!(queue.is_empty());
        assert!(field.inserted.borrow().is_empty());

        assert_eq!(press(ENTER), Route::Confirm);
        let (_, second) = surface::command(token, "enter", "", "").unwrap();
        surface::panel_event(token, "close", "");
        let new_field = Rc::new(Field::default());
        new_field.valid.set(true);
        mock.local.replace(Some(new_field.clone()));
        assert!(shortcut("paste", None));
        let replacement = mock.window.get();
        assert_ne!(token, replacement);
        assert_eq!(press(DOWN), Route::Pass);
        second();
        assert!(queue.is_empty());
        assert!(field.inserted.borrow().is_empty());
        assert!(new_field.inserted.borrow().is_empty());

        let row = crate::input::history::browser::current()
            .unwrap()
            .rows
            .remove(1)
            .key;
        let (paste, click) = surface::command(replacement, "confirm", &row, "").unwrap();
        assert!(paste);
        click();
        paste_step(&queue);
        jobs::shutdown();
        assert_eq!(new_field.inserted.borrow().as_slice(), ["second"]);
        assert_eq!(mock.palette.get(), 0);
    });
}

#[test]
fn stale_palette_and_repeated_commit_never_paste_to_a_new_target() {
    thread_local! {static BOARD:Cell<i64>=const{Cell::new(100)};}
    use crate::input::{archive::Content, output::Write, paste::native};
    fixture(|_, mock| {
        let store = DesktopWorkspace::store().unwrap();
        Content {
            text: "你好",
            ..Default::default()
        }
        .publish(&store)
        .unwrap();
        native::install(native::Board {
            group: |_, _, _| panic!("unexpected multi-item write"),
            generation: || BOARD.get(),
            readable: |_| true,
            copied: || {},
            png: |_| None,
            bitmap: None,
            write: |value, _, _| {
                assert_eq!(value.text.as_deref(), Some("你好"));
                BOARD.set(101);
                Write::Published {
                    generation: 101,
                    application: Some("test".into()),
                }
            },
        });
        assert!(shortcut("paste", None));
        let jobs = crate::workspace::jobs::bind();
        let old = mock.window.get();
        assert_eq!(mock.palette.get(), 1);
        surface::panel_event(old, "close", "");
        assert!(shortcut("paste", None));
        let current = mock.window.get();
        assert_ne!(current, old);
        surface::panel_event(old, "enter", "");
        assert_eq!(mock.insertions.get(), 0);
        surface::panel_event(current, "enter", "");
        surface::panel_event(current, "enter", "");
        assert!(
            DesktopWorkspace::application()
                .unwrap()
                .paste
                .borrow()
                .upgrade()
                .is_none()
        );
        paste_step(&jobs);
        assert!(jobs.is_empty());
        crate::workspace::jobs::shutdown();
        assert_eq!(mock.insertions.get(), 1);
        assert_eq!(mock.palette.get(), 0);
    });
}

#[test]
fn delayed_preview_completion_cannot_close_another_card_or_removal_review() {
    use crate::input::{archive::Content, history::browser};
    fixture(|_, mock| {
        let store = DesktopWorkspace::store().unwrap();
        for text in ["one", "two"] {
            Content {
                text,
                ..Default::default()
            }
            .publish(&store)
            .unwrap();
        }
        assert!(shortcut("history", None));
        let token = mock.window.get();
        let page = browser::current().unwrap();
        let original = page.preview.unwrap();
        let (_, done) = surface::command(token, "finishPreview", &original, "").unwrap();
        let other = page
            .rows
            .iter()
            .find(|row| row.key != page.active.as_ref().unwrap().key)
            .unwrap();
        surface::panel_event(token, "pick", &other.key);
        done();
        let current = browser::current().unwrap().preview.unwrap();
        assert_ne!(original, current);
        let (_, done) = surface::command(token, "finishPreview", &current, "").unwrap();
        surface::panel_event(token, "clear", "all");
        done();
        assert!(mock.review.get().is_some() && browser::current().is_some());
    });
}

#[test]
fn history_review_rechecks_the_snapshot_on_confirmation() {
    use crate::input::{archive::Content, history::browser};
    fixture(|_, mock| {
        let store = DesktopWorkspace::store().unwrap();
        let original = Content {
            text: "原件",
            ..Default::default()
        };
        original.publish(&store).unwrap();
        assert!(shortcut("history", None));
        let token = mock.window.get();
        surface::panel_event(token, "clear", "all");
        let review = mock.review.get().unwrap();
        surface::panel_event(token, "delete", "invalid");
        assert_eq!(mock.review.get(), Some(review));
        Content {
            text: "刚复制",
            ..Default::default()
        }
        .publish(&store)
        .unwrap();
        surface::panel_event(token, "delete", &review.to_string());
        assert_eq!(mock.review.get(), None);
        assert_eq!(mock.failure.get(), -603);
        assert!(browser::active().is_some());
    });
}

#[test]
fn in_process_history_targets_are_native_independent_and_fail_closed_after_focus_changes() {
    use crate::input::{archive::Content, paste::native};
    thread_local! { static BOARD: Cell<i64> = const { Cell::new(0) }; }
    fixture(|_, mock| {
        let store = DesktopWorkspace::store().unwrap();
        let field = Rc::new(Field::default());
        mock.local.replace(Some(field.clone()));
        field.valid.set(true);
        Content {
            text: "a\u{301} 你好\n",
            ..Default::default()
        }
        .publish(&store)
        .unwrap();
        native::install(native::Board {
            group: |_, _, _| panic!("unexpected multi-item write"),
            generation: || BOARD.get(),
            readable: |_| true,
            copied: || {},
            png: |_| None,
            bitmap: None,
            write: |_, _, _| panic!("owned text fields must never write the board"),
        });
        let jobs = crate::workspace::jobs::bind();
        let open = || {
            assert!(shortcut("paste", None));
            let token = mock.window.get();
            surface::ready(token, 42);
            assert_eq!(field.panel.get(), 42);
            token
        };
        let token = open();
        field.valid.set(false);
        surface::panel_event(token, "enter", "");
        paste_step(&jobs);
        assert!(field.inserted.borrow().is_empty());

        field.valid.set(true);
        surface::panel_event(token, "close", "");
        let replaced = open();
        BOARD.set(2);
        surface::panel_event(replaced, "enter", "");
        paste_step(&jobs);
        assert_eq!(field.inserted.borrow().len(), 1);
        assert_eq!(BOARD.get(), 2);
        surface::panel_event(replaced, "close", "");

        let current = open();
        BOARD.set(1);
        surface::panel_event(current, "enter", "");
        surface::panel_event(current, "enter", "");
        assert!(
            DesktopWorkspace::application()
                .unwrap()
                .paste
                .borrow()
                .upgrade()
                .is_none()
        );
        paste_step(&jobs);
        assert!(jobs.is_empty());
        crate::workspace::jobs::shutdown();
        assert_eq!(field.inserted.borrow().as_slice(), ["a\u{301} 你好\n"; 2]);
        assert_eq!(mock.native_focus.get(), 0);
        assert_eq!(mock.insertions.get(), 0);
    });
}

#[test]
fn selection_clips_to_visible_glyphs_but_shortcuts_can_use_a_portrait_source_window() {
    fixture(|driver, mock| {
        let window = Rect::new(-260., 120., 200., 540.);
        mock.geometry
            .set(Some((Rect::new(-240., 610., 45., 35.), window)));
        let selection = driver.observation(Op::Selection, 1).unwrap().facts;
        assert!(selection.located);
        assert_eq!(selection.anchor, Rect::new(-240., 610., 45., 20.));
        mock.geometry
            .set(Some((Rect::new(-240., 640., 45., 10.), window)));
        assert!(!driver.observation(Op::Locate, 1).unwrap().facts.located);
        assert_eq!(
            driver.observation(Op::Shortcut, 1).unwrap().facts.anchor,
            Rect::new(-160., 375., 0., 0.)
        );
    });
}

#[test]
fn shared_picker_leases_do_not_publish_for_a_replaced_picker_or_a_changed_target() {
    use crate::input::{archive::Content, output::Write, paste::native};
    thread_local! {static WRITES:Cell<usize>=const{Cell::new(0)};}
    fixture(|_, mock| {
        let jobs = crate::workspace::jobs::bind();
        let db = DesktopWorkspace::store().unwrap();
        let app = DesktopWorkspace::application().unwrap();
        let owner = Content {
            text: "a複合",
            ..Default::default()
        }
        .publish(&db)
        .unwrap();
        native::install(native::Board {
            group: |_, _, _| panic!("unexpected multi-item write"),
            png: |_| None,
            bitmap: None,
            copied: || {},
            generation: || 22 + WRITES.get() as i64,
            readable: |_| true,
            write: |value, _, _| {
                assert_eq!(value.text.as_deref(), Some("a複合"));
                WRITES.set(WRITES.get() + 1);
                Write::Published {
                    generation: 22 + WRITES.get() as i64,
                    application: Some("AndThen".into()),
                }
            },
        });
        let request = || {
            assert!(shortcut("paste", None));
            let id = mock.window.get();
            surface::panel_event(id, "enter", "");
            id
        };
        let timeline = || {
            let mut entries = vec![];
            db.read(|catalog, _| {
                catalog.usage_page(&owner, None, 50, |_, row| {
                    entries.push(serde_json::from_slice::<serde_json::Value>(row).unwrap());
                    Ok(())
                })
            })
            .unwrap();
            entries
        };

        let old = request();
        surface::panel_event(old, "close", "");
        assert!(shortcut("paste", None));
        let current = mock.window.get();
        paste_step(&jobs);
        assert_eq!(mock.window.get(), current);
        assert_eq!(mock.palette.get(), 1);
        assert_eq!(WRITES.get(), 0);
        surface::panel_event(current, "enter", "");
        mock.lost.set(true);
        paste_step(&jobs);
        assert_eq!(WRITES.get(), 0);
        assert_eq!(mock.insertions.get(), 0);

        mock.lost.set(false);
        request();
        paste_step(&jobs);
        assert_eq!(WRITES.get(), 1);
        assert_eq!(mock.insertions.get(), 1);
        assert!(jobs.is_empty());
        assert_eq!(timeline().len(), 1);
        app.preferences.get().unwrap().remember(true);
        request();
        paste_step(&jobs);
        // The journal receipt follows the foreground delivery.
        paste_step(&jobs);
        assert_eq!(WRITES.get(), 2);
        assert_eq!(mock.insertions.get(), 2);
        let events = timeline();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["action"], "paste");
        assert_eq!(events[0]["app"], "Browser");
        crate::workspace::jobs::shutdown();
    })
}

#[test]
fn temporary_preview_replay_owns_the_write_without_creating_an_event() {
    use crate::input::{output::Write, paste::native};
    thread_local! {
        static SEQUENCE: Cell<i64> = const { Cell::new(100) };
    }
    fixture(|active, mock| {
        native::install(native::Board {
            group: |_, _, _| panic!("unexpected group"),
            generation: || SEQUENCE.get(),
            readable: |_| true,
            copied: || SEQUENCE.set(101),
            png: |_| None,
            bitmap: None,
            write: |value, _, _| {
                assert_eq!(value.text.as_deref(), Some("local preview"));
                Write::Published {
                    generation: 101,
                    application: Some("org.test.local".into()),
                }
            },
        });
        let app = DesktopWorkspace::application().unwrap();
        let profile = app.preferences.get().unwrap();
        profile.remember(true);
        mock.board_text.set("local preview");
        let jobs = crate::workspace::jobs::bind();
        peek::open(&active, None);
        paste_step(&jobs);
        let frame = peek_view().unwrap().frame;
        assert!(ClipboardFrame::get(frame).unwrap().ephemeral);
        let db = app.store().unwrap();
        let monitor = app.clipboard(100);
        monitor.flush().unwrap();
        let initial = db.revision();
        assert!(peek_action("copy", &frame.to_string()));
        paste_step(&jobs);
        monitor.flush().unwrap();
        assert_eq!(SEQUENCE.get(), 101);
        assert_eq!(db.revision(), initial);
        assert!(app.tasks.pending().is_empty());
        crate::workspace::jobs::shutdown();
    });
}

#[test]
fn preview_copy_does_not_replace_a_newer_copy_while_waiting_in_the_queue() {
    use crate::input::paste::native;
    thread_local! {
        static SEQUENCE: Cell<i64> = const { Cell::new(100) };
    }
    fixture(|active, _| {
        native::install(native::Board {
            group: |_, _, _| panic!("unexpected multi-item write"),
            generation: || SEQUENCE.get(),
            readable: |_| true,
            copied: || panic!("a superseded preview cannot report success"),
            png: |_| None,
            bitmap: None,
            write: |_, _, _| panic!("a superseded preview cannot publish"),
        });
        let jobs = crate::workspace::jobs::bind();
        peek::open(&active, None);
        paste_step(&jobs);
        let frame = peek_view().unwrap().frame;
        assert_ne!(frame, 0);
        assert!(peek_action("copy", &frame.to_string()));
        SEQUENCE.set(101);
        paste_step(&jobs);
        assert_eq!(peek_view().unwrap().error, -14);
        assert!(andthen_peek_selected(frame));
        crate::workspace::jobs::shutdown();
    });
}

mod positional_read {
    use super::*;
    use crate::{
        input::{
            archive::encode_seal,
            monitor::NativeSnapshot as Item,
            output::{ClipboardDevice, CopyIntent, Format, Layout, NativeWrite, Write},
        },
        platform::Sequence,
    };
    impl ClipboardDevice for Mock {
        fn sequence(&self) -> Option<Sequence> {
            Some(Sequence(self.count.get() as u64))
        }
        fn layout(&self) -> Layout {
            Layout::Mac
        }
        fn write(&self, items: &[Item], _: CopyIntent) -> NativeWrite {
            let mut raw = self.images.borrow_mut();
            assert!(raw.is_empty());
            for (index, item) in items.iter().enumerate() {
                let Item::Image { data, .. } = item else {
                    panic!("expected only unannotated native image bytes")
                };
                raw.push(FrameBytes {
                    index: (items.len() > 1).then_some(index),
                    format: Format::Png,
                    data: data.clone(),
                });
            }
            self.count.set(self.count.get() + 1);
            NativeWrite::Written {
                generation: self.count.get(),
                application: None,
                positions: Layout::Mac.positions(items).unwrap(),
            }
        }
    }

    #[test]
    fn active_fetch_rejects_native_reordering_missing_indices_and_format_conversion() {
        fixture(|active, board| {
            let app = DesktopWorkspace::application().unwrap();
            {
                let items =
                    [(); 3].map(|_| Item::image(std::sync::Arc::new(vec![42, 43]), |_| None));
                let intent = CopyIntent::issue(board.sequence());
                assert!(matches!(
                    app.write_clipboard(
                        intent,
                        board.as_ref(),
                        crate::input::output::ClipboardWrite::fixture(&items)
                    ),
                    Write::Published { .. }
                ));
            }
            let read = || active.fetch(active.state.ticket());
            let (_, Item::Group(items)) = read().unwrap() else {
                panic!("lost image positions")
            };
            assert_eq!(items.len(), 3);
            assert!(items.iter().all(
                |item| matches!(item, Item::Image { data, .. } if data.as_slice() == [42,43])
            ));
            board.images.borrow_mut().swap(0, 1);
            assert!(read().is_err());
            board.images.borrow_mut().swap(0, 1);
            board.images.borrow_mut()[1].index = None;
            assert!(read().is_err());
            board.images.borrow_mut()[1].index = Some(1);
            board.images.borrow_mut()[1].format = Format::Tiff;
            assert!(read().is_err());
            board.count.set(board.count.get() + 1);
            let (_, Item::Group(items)) = read().unwrap() else {
                panic!("lost external copy")
            };
            assert!(items.iter().all(
                |item| matches!(item, Item::Image { data, .. } if data.as_slice() == [42,43])
            ));
        });
    }

    #[test]
    fn closed_preview_can_retry_an_independent_copy_but_a_replaced_readout_rejects_late_replies() {
        use crate::{capture::recognition as scan, input::incoming::Imported, workspace::jobs};
        use uuid::Uuid;
        fixture(|active, board| {
            let app = DesktopWorkspace::application().unwrap();
            let queue = jobs::bind();
            let pixels = crate::qr::Artwork::encode("preview", 256)
                .unwrap()
                .into_png();
            let source = app.authorize_import(Uuid::new_v4()).unwrap();
            let write = app
                .begin_import(&source, Uuid::new_v4())
                .unwrap()
                .with_copy(board.as_ref())
                .unwrap()
                .read(|| {
                    Ok(Imported::Image {
                        pixels: pixels.clone(),
                        protection: None,
                    })
                })
                .unwrap()
                .copy(&app, board.as_ref())
                .unwrap();
            assert!(matches!(write, Write::Published { .. }));
            peek::open(&active, None);
            paste_step(&queue);
            let token = peek_view().unwrap().frame;
            assert!(peek_action("qr", &token.to_string()));
            paste_step(&queue);
            assert!(!andthen_peek_selected(token));
            let image = board.recognized.take().unwrap();
            assert_eq!(image.pixels, pixels);
            assert!(image.current());
            let qr = scan::begin(10, true, false, Some(&image), |_| {});
            assert!(scan::finish_native(10, qr, vec![], (0, 0), "", true));
            let retry = || {
                scan::perform(
                    10,
                    "retry",
                    &scan::frame(10).unwrap().id,
                    "",
                    Rect::default(),
                    true,
                    |_| panic!("unexpected write"),
                )
            };
            let scan::Delivery::Retry(next, 1) = retry() else {
                panic!("missing authorized retry")
            };
            assert!(scan::finish_native(10, next, vec![], (0, 0), "", true));
            let pending = scan::begin(11, false, false, Some(&image), |_| {});
            let result = scan::begin(12, false, false, Some(&image), |_| {});
            let text = "transient text";
            assert!(scan::finish_ocr(12, result, text, ""));
            let selection = scan::frame(12)
                .unwrap()
                .copy_fragment(0, text, 0..text.len())
                .unwrap();
            source.revoke();
            assert!(selection.valid() && image.current());
            assert_eq!(selection.single().unwrap().text(), Some(text));
            assert_eq!(selection.retention(), crate::content::Retention::Session);
            let scan::Delivery::Retry(current, 2) = retry() else {
                panic!("retiring the original sender must not retire the board copy")
            };
            assert!(!scan::finish_native(10, next, vec![], (0, 0), "", true));
            assert!(scan::finish_native(10, current, vec![], (0, 0), "", true));
            let replacement = scan::begin(11, false, false, Some(&image), |_| {});
            assert_ne!(pending, replacement);
            assert!(!scan::finish_ocr(11, pending, "late", ""));
            assert!(scan::frame(11).unwrap().codes.is_empty());
            assert!(scan::finish_ocr(11, replacement, "fresh", ""));
            let stale = scan::Still::clipboard(
                pixels.clone(),
                DesktopWorkspace::generation().unwrap().wrapping_add(1),
            );
            assert_eq!(scan::begin(13, true, false, Some(&stale), |_| {}), 0);
            for token in [10, 11, 12] {
                scan::close(token);
            }
            assert!(!scan::finish_ocr(11, replacement, "late", ""));
            assert!(matches!(
                scan::perform(10, "retry", "", "", Rect::default(), true, |_| panic!()),
                scan::Delivery::Ignore
            ));
            jobs::shutdown();
        });
    }

    #[test]
    fn copy_close_reopen_and_recognize_repeated_positions_with_history_off() {
        use crate::input::incoming::Imported;
        use crate::{
            content::Origin, content::Retention, content::Selection, input::bubbles::peek,
            operations::Builtin, operations::Devices, operations::OperationId, workspace::jobs,
        };
        use uuid::Uuid;
        thread_local! {
            static DEVICE:RefCell<Option<Rc<Mock>>>=const{RefCell::new(None)};
            static OBSERVED:RefCell<Vec<(Vec<u8>,Vec<u8>)>>=const{RefCell::new(Vec::new())};
        }
        fixture(|active, board| {
            let app = DesktopWorkspace::application().unwrap();
            app.preferences.get().unwrap().remember(false);
            let store = app.store().unwrap();
            let revision = store.revision();
            DEVICE.replace(Some(board.clone()));
            app.tasks.connect(Devices {
                video: None,
                clipboard_layout: crate::input::output::Layout::Mac,
                codes: None,
                copy_intent: || {
                    CopyIntent::issue(DEVICE.with_borrow(|d| d.as_ref().unwrap().sequence()))
                },
                write: |app, intent, items| {
                    DEVICE.with_borrow(|d| {
                        app.write_clipboard(intent, d.as_ref().unwrap().as_ref(), items)
                    })
                },
                recognize: |pixels, seal, complete| {
                    let Some(seal) = seal else {
                        OBSERVED.with_borrow_mut(|seen| seen.push((pixels, Vec::new())));
                        complete(Ok(Rc::from("both")));
                        return Box::new(|| {});
                    };
                    let data: plist::Value = plist::from_bytes(&seal).unwrap();
                    let masks = data.as_dictionary().unwrap()["sealedMasks"]
                        .as_array()
                        .unwrap();
                    assert_eq!(masks.len(), 1);
                    let x = masks[0].as_array().unwrap()[0].as_array().unwrap()[0]
                        .as_real()
                        .unwrap();
                    OBSERVED.with_borrow_mut(|seen| seen.push((pixels, seal.to_vec())));
                    complete(Ok(Rc::from(if x == 0. { "right" } else { "left" })));
                    Box::new(|| {})
                },
            });
            let queue = jobs::bind();
            let drive = || {
                while let Ok(job) = queue.try_recv() {
                    jobs::drive(job).unwrap();
                }
            };
            let invoke = |selection: Selection, id: Builtin| {
                let choice = app
                    .tasks
                    .menu(&selection)
                    .into_iter()
                    .find(|choice| choice.offer.id == OperationId::Builtin(id))
                    .unwrap();
                app.tasks
                    .invoke(Uuid::new_v4(), &choice, Default::default())
                    .unwrap()
            };
            let pixels = crate::qr::Artwork::encode("sealed", 256)
                .unwrap()
                .into_png();
            let seals = [0., 0.5, 0.].map(|x| encode_seal(&[Rect::new(x, 0., 0.5, 1.)]).unwrap());
            let middle = app.authorize_import(Uuid::new_v4()).unwrap();
            {
                let reader = app.tasks.reader().unwrap();
                let images = seals
                    .iter()
                    .enumerate()
                    .map(|(i, seal)| {
                        if i == 1 {
                            return app
                                .begin_import(&middle, Uuid::new_v4())
                                .unwrap()
                                .read(|| {
                                    Ok(Imported::Image {
                                        pixels: pixels.clone(),
                                        protection: Some(seal.clone().into()),
                                    })
                                })
                                .unwrap()
                                .selection(&app)
                                .unwrap()
                                .single()
                                .unwrap()
                                .clone();
                        }
                        reader
                            .temporary_image(
                                pixels.clone(),
                                Some(seal.clone().into()),
                                Origin::Screenshot,
                            )
                            .unwrap()
                            .single()
                            .unwrap()
                            .clone()
                    })
                    .collect();
                let internal = Selection::new(images).unwrap();
                for (image, expected) in internal.items().iter().zip(["right", "left", "right"]) {
                    let read = invoke(image.clone().into(), Builtin::RecognizeText);
                    drive();
                    let ready = read.snapshot().unwrap().ready.unwrap();
                    assert_eq!(ready.single().unwrap().text(), Some(expected));
                }
                let output = invoke(internal, Builtin::Copy);
                drive();
                assert_eq!(output.snapshot().unwrap().deliveries.len(), 1);
            }
            assert_eq!(board.count.get(), 101);
            assert_eq!(board.reads.get(), 0);
            peek::open(&active, None);
            drive();
            let mut previous = None;
            let mut event = None;
            for i in 0..3 {
                if i > 0 {
                    peek::move_by(1);
                }
                let view = peek::peek_view().unwrap();
                assert_eq!((view.count, view.index), (3, i));
                if let Some(stale) = previous {
                    assert!(ClipboardFrame::selection_job(stale).is_err());
                }
                previous = Some(view.frame);
                let load = ClipboardFrame::selection_job(view.frame).unwrap();
                let selection = std::thread::spawn(load).join().unwrap().unwrap();
                assert_eq!(selection.retention(), Retention::Session);
                let member = selection.single().unwrap();
                assert_eq!(member.member(), Some(i));
                if i == 1 {
                    middle.revoke();
                }
                assert!(member.valid());
                assert!(member.session_image().unwrap().markup.is_none());
                assert_eq!(
                    member.event().unwrap(),
                    *event.get_or_insert(member.event().unwrap())
                );
                let job = invoke(selection, Builtin::RecognizeText);
                drive();
                let ready = job.snapshot().unwrap().ready.unwrap();
                assert_eq!(ready.single().unwrap().text(), Some("both"));
                assert_eq!(ready.single().unwrap().retention(), Retention::Session);
            }
            let frame = previous.unwrap();
            let load = ClipboardFrame::selection_job(frame).unwrap();
            let frozen = std::thread::spawn(load).join().unwrap().unwrap();
            let pending = invoke(frozen.clone(), Builtin::RecognizeText);
            assert!(app.tasks.cancel(pending.id()));
            drive();
            assert!(pending.snapshot().unwrap().ready.is_none());
            assert_eq!(OBSERVED.with_borrow(Vec::len), 6);
            active.close();
            assert!(ClipboardFrame::selection_job(frame).is_err());
            peek::open(&active, None);
            drive();
            let load = ClipboardFrame::selection_job(peek::peek_view().unwrap().frame).unwrap();
            let fresh = std::thread::spawn(load).join().unwrap().unwrap();
            assert_ne!(
                fresh.single().unwrap().event(),
                frozen.single().unwrap().event()
            );
            let read = invoke(fresh, Builtin::RecognizeText);
            drive();
            assert_eq!(
                read.snapshot()
                    .unwrap()
                    .ready
                    .unwrap()
                    .single()
                    .unwrap()
                    .text(),
                Some("both")
            );
            active.close();
            let observed = OBSERVED.take();
            assert_eq!(observed.len(), 7);
            for ((data, mask), expected) in observed.iter().zip(&seals) {
                assert_eq!(data.as_slice(), pixels.as_ref());
                assert_eq!(mask, expected);
            }
            for (data, mask) in &observed[3..] {
                assert_eq!(data.as_slice(), pixels.as_ref());
                assert!(mask.is_empty());
            }
            assert_eq!(board.reads.get(), 2);
            assert_eq!(board.count.get(), 101);
            assert_eq!(store.revision(), revision);
            assert!(
                store
                    .read(|db, _| db.clipboard_page("", "all", false, Default::default(), 1))
                    .unwrap()
                    .is_empty()
            );
            assert!(store.pending_publications().unwrap().is_empty());
            assert!(app.tasks.pending().is_empty());
            DEVICE.take();
            jobs::shutdown();
        });
    }
}
