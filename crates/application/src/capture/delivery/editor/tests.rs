use super::*;
use crate::{
    capture::edit::{ALTERNATE, CONFIRM},
    library::new_record_id,
    workspace::jobs,
};
use andthen_core::Point;

thread_local! { static EVENTS: RefCell<Vec<i32>> = const { RefCell::new(Vec::new()) }; }
struct Viewer;
impl crate::capture::edit::ReceiptView for Viewer {
    fn update(&self, edit: &Edit, revision: Option<i64>) {
        if revision.is_some() {
            assert!(edit.delivery_message(false).is_some());
            record(Operation::Report as i32);
        }
    }
}
fn events() -> Vec<i32> {
    EVENTS.take()
}
fn record(op: i32) {
    EVENTS.with_borrow_mut(|v| v.push(op));
}

#[derive(Default)]
struct Probe {
    scene: Option<Lease>,
    suspended: Cell<bool>,
    releases: Cell<u32>,
}
struct Held(Rc<Probe>);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.releases.set(self.0.releases.get() + 1);
    }
}
impl Probe {
    fn mount(self: &Rc<Self>) -> Presentation {
        let held = Held(self.clone());
        Box::new(move |op| {
            let probe = &held.0;
            if op == Operation::Suspend
                && let Some(scene) = &probe.scene
            {
                probe.suspended.set(scene.can_change());
            }
            assert_ne!(
                op,
                Operation::Report,
                "native host must not present editor errors"
            );
            record(op as i32);
        })
    }
}
fn pixels(shade: u8) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(22, 27, image::Rgba([shade, shade, shade, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    png.into_inner()
}
fn original() -> &'static [u8] {
    static DATA: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| pixels(180));
    &DATA
}
fn masked() -> &'static [u8] {
    static DATA: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| pixels(0));
    &DATA
}
fn mask_bytes() -> &'static [u8] {
    static DATA: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        crate::input::archive::encode_seal(&[andthen_core::Rect::new(0.0, 0.0, 1., 1.)]).unwrap()
    });
    &DATA
}
fn sample() -> Rendered<'static> {
    Rendered {
        base: original(),
        composite: masked(),
        markup: Some(mask_bytes()),
    }
}
fn services() -> Services {
    Services {
        choose: || panic!("no export requested"),
        saved: || record(Operation::Notice as i32),
        measure: |pixels, base, marks| {
            assert_eq!(pixels, masked());
            assert_eq!(base, original());
            assert_eq!(marks, Some(mask_bytes()));
            Some(RasterInfo {
                size: Point::new(22., 27.),
                labels: vec!["ok".into()],
                thumbnail: vec![],
            })
        },
        recognize: |_, _, _, masks| {
            assert_eq!(masks, Some(mask_bytes()));
            record(Operation::Save as i32);
        },
        copy: |_, intent, items| {
            assert!(intent.accepts(Some(crate::platform::Sequence(14))));
            let [crate::input::monitor::NativeSnapshot::Image { data, masks, .. }] = items.items
            else {
                panic!()
            };
            assert_eq!(data.as_slice(), masked());
            assert_eq!(masks.as_deref(), Some(mask_bytes()));
            record(Operation::Copy as i32);
            crate::input::output::Write::Failed
        },
        read: |_, _, _| panic!("copy should not send an image to AI"),
    }
}

#[test]
fn template_choice_belongs_to_one_render_and_cancel_releases_the_editor() {
    use crate::{ai::presenter, editor::menu::Selection};
    use Operation::*;
    thread_local! {
        static OPEN: Cell<Option<presenter::Request>> = const { Cell::new(None) };
    }
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let translation = app
            .editor()
            .menu()
            .unwrap()
            .items
            .into_iter()
            .find(|item| {
                !item.script && item.parameters.iter().any(|field| field.key == "language")
            })
            .unwrap();
        let selection = Selection {
            id: translation.id,
            revision: translation.revision,
            overrides: Some([("language".into(), "日语".into())].into()),
        };
        let scene = Lease::default();
        assert!(scene.activate_editor());
        assert!(scene.install_editor(Edit::default()));
        let probe = Rc::new(Probe::default());
        presenter::install(Some(presenter::Present {
            dismiss: || {},
            open: |request| {
                // A refused window releases the prompt before any save or send.
                assert!(OPEN.replace(Some(request)).is_none());
                false
            },
        }));
        let submit = |destination: Destination, revision| {
            let commit = Commit::begin(&scene, destination, 5, probe.mount(), || panic!()).unwrap();
            let (id, key) = commit.capture_identity();
            rendered(
                commit,
                revision,
                false,
                "capture".into(),
                Some(&sample()),
                services(),
            );
            if revision == 5 {
                assert_eq!(events(), [Suspend as i32, Release as i32, Recover as i32]);
            } else {
                // A superseded render is discarded before the editor is suspended.
                assert_eq!(events(), [Release as i32, Recover as i32]);
            }
            assert_eq!(
                live.commit_fact(key),
                Ok(andthen_storage::content::CommitFact::Uncommitted)
            );
            assert!(live.read(|db, _| db.current(id)).unwrap().is_none());
            OPEN.take()
        };
        assert!(submit(Destination::Template(selection.clone()), 6).is_none());
        let mut stale = selection.clone();
        stale.revision.push('x');
        assert!(submit(Destination::Template(stale), 5).is_none());
        let selected = submit(Destination::Template(selection.clone()), 5).unwrap();
        assert_eq!(selected.template, Some(selection.id));
        assert_eq!(selected.arguments, selection.overrides);
        assert!(app.conversations.take_images(selected.ticket).is_none());
        let free = submit((Action::Ai as u8).into(), 5).unwrap();
        assert!(free.template.is_none() && free.arguments.is_none());
        assert_eq!(probe.releases.get(), 4);
        presenter::install(None);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_rejected_pin_keeps_the_saved_frame_until_the_retry_is_mounted() {
    use crate::capture::scene::freeze::{Freeze, Mode};
    use crate::{capture::edit::Recovery, pins::registry::managed as pins};
    use Operation::*;
    use andthen_core::Rect;
    thread_local! {
        static OPEN: RefCell<Option<String>> = const { RefCell::new(None) };
        static ACCEPT: Cell<bool> = const { Cell::new(true) };
    }
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        pins::attach(pins::Host {
            screens: || {
                let main = Rect::new(0., 0., 1440., 900.);
                vec![
                    pins::Monitor::new("main".into(), main, main),
                    pins::Monitor::new(
                        "left".into(),
                        Rect::new(-894., -294., 888., 1396.),
                        Rect::new(-900., -300., 900., 1440.),
                    ),
                ]
            },
            mouse: || panic!("a direct screenshot pin must not consult the pointer"),
            english: || true,
            open: |key| {
                OPEN.set(Some(key.into()));
                ACCEPT.get()
            },
            checkpoint: |_| true,
            refresh: |_| {},
        });
        assert!(pins::restore_workspace());
        let edit = Edit::default();
        let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
        edit.observe(&view);
        let scene = Lease::default();
        Freeze::begin(scene.clone(), Mode::Select, None, false, vec![]).unwrap();
        // 2x pixels at the top-left corner of a portrait display. The
        // selection may overlap the menu bar or extend outside the work area.
        let selection = Rect::new(-899.5, 1049.5, 75., 90.);
        scene
            .change()
            .select_region(selection, selection.origin(), false);
        scene.change().edit = Some(edit.clone());
        let probe = Rc::new(Probe::default());
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(150, 180)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let payload = Rendered {
            base: bytes.get_ref(),
            composite: bytes.get_ref(),
            markup: None,
        };
        let submit = |action: Action, retry: bool| {
            let next =
                Commit::begin(&scene, action as u8, 5, probe.mount(), CopyIntent::fixture).unwrap();
            assert_eq!(next.reuses_frame(), retry);
            // A later change to scene geometry cannot move this submission.
            scene.change().select_region(
                Rect::new(25., 50., 75., 90.),
                Point::new(30., 60.),
                false,
            );
            let mut ports = services();
            ports.recognize = |_, _, _, _| record(Save as i32);
            ports.measure = if retry {
                |_, _, _| panic!("pin retry attempted another publication")
            } else {
                |_, _, _| {
                    Some(RasterInfo {
                        size: Point::new(150., 180.),
                        labels: vec![],
                        thumbnail: vec![],
                    })
                }
            };
            rendered(
                next,
                5,
                false,
                "capture".into(),
                (!retry).then_some(&payload),
                ports,
            );
            jobs::runtime()
                .unwrap()
                .block_on(queue.try_recv().unwrap())
                .unwrap();
            OPEN.take().unwrap()
        };

        let first = submit(Action::Pin, false);
        assert!(pins::awaiting_frame(&first));
        assert_eq!(pins::view(&first).unwrap().frame, selection);
        assert_eq!(events(), [Save as i32]);
        assert_eq!(probe.releases.get(), 0);
        let saved = edit.publication.revision.borrow().clone().unwrap();
        saved
            .identity
            .verify(&live, &edit.publication.id.to_string().to_uppercase(), None)
            .unwrap();
        pins::failed(&first);
        assert_eq!(events(), [Release as i32, Recover as i32, Report as i32]);
        assert_eq!(edit.recovery(5), Some(Recovery::RetryPin));
        assert_eq!(edit.recovery(6), None);
        assert_eq!(
            edit.delivery_message(true),
            Some(super::super::Notice::Pin.message(true))
        );
        assert!(pins::view(&first).is_none());

        ACCEPT.set(false);
        let rejected = submit(Action::RetryPin, true);
        assert_eq!(events(), [Release as i32, Recover as i32, Report as i32]);
        assert!(pins::view(&rejected).is_none());
        ACCEPT.set(true);
        let retry = submit(Action::Pin, true);
        assert!(pins::awaiting_frame(&retry));
        assert_eq!(pins::view(&retry).unwrap().frame, selection);
        pins::mounted(&first);
        pins::failed(&rejected);
        assert!(events().is_empty());
        pins::mounted(&retry);
        assert_eq!(
            events(),
            [Release as i32, RetainFocus as i32, PinClose as i32]
        );
        assert!(!pins::awaiting_frame(&retry));
        pins::mounted(&retry);
        assert!(events().is_empty());
        assert_eq!(probe.releases.get(), 3);
        assert!(Arc::ptr_eq(
            &saved,
            edit.publication.revision.borrow().as_ref().unwrap()
        ));
        assert!(pins::remove(&retry));
        assert!(pins::checkpoint_workspace());
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn transfer_uses_the_saved_receipt_but_follows_new_readout_intent() {
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        let edit = Edit::default();
        let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
        edit.observe(&view);
        let scene = crate::capture::scene::Lease::default();
        scene.change().edit = Some(edit.clone());

        let probe = Rc::new(Probe::default());
        let render = |command| {
            Commit::begin(&scene, command, 5, probe.mount(), CopyIntent::fixture).unwrap()
        };
        let submit = |next: Commit, revision| {
            // A retry must use Rust's saved frame even with no supplied image.
            let payload = (!next.reuses_frame()).then(sample);
            rendered(
                next,
                revision,
                false,
                "capture".into(),
                payload.as_ref(),
                services(),
            );
        };
        let finish = || {
            jobs::runtime()
                .unwrap()
                .block_on(queue.try_recv().unwrap())
                .unwrap()
        };
        use Operation::*;
        let first = render(CONFIRM);
        let next = render(CONFIRM);
        submit(first, 5);
        assert!(events().is_empty());
        submit(next, 6);
        assert_eq!(events(), [Release as i32, Recover as i32]);
        submit(render(CONFIRM), 5);
        finish();
        assert_eq!(
            events(),
            [
                Save as i32,
                Copy as i32,
                Release as i32,
                Recover as i32,
                Report as i32
            ]
        );
        assert!(
            edit.publication
                .revision
                .borrow()
                .as_ref()
                .unwrap()
                .identity
                .source
                .is_none()
        );
        edit.read_intent().copied();
        let alternate = render(ALTERNATE);
        assert!(alternate.reuses_frame());
        submit(alternate, 5);
        finish();
        assert_eq!(
            events(),
            [Copy as i32, Release as i32, Recover as i32, Report as i32]
        );
        let saved = edit.publication.revision.borrow().clone().unwrap();
        let normal = render(CONFIRM);
        assert!(!normal.reuses_frame());
        submit(normal, 5);
        finish();
        // Save in the event log is the recognition callback. The same
        // pixels must still pass through publication and verify its baseline,
        // but must not launch a second OCR task for an unchanged version.
        let confirmed = edit.publication.revision.borrow().clone().unwrap();
        assert!(!std::sync::Arc::ptr_eq(&saved, &confirmed));
        assert_eq!(saved.identity.version, confirmed.identity.version);
        assert_eq!(saved.identity.image, confirmed.identity.image);
        assert_eq!(saved.markup, confirmed.markup);
        confirmed
            .identity
            .verify(
                &live,
                &edit.publication.id.to_string().to_uppercase(),
                confirmed.markup.as_deref(),
            )
            .unwrap();
        assert_eq!(events(), [Notice as i32, Release as i32, Close as i32]);
        assert_eq!(probe.releases.get(), 5);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_clipboard_keeps_the_committed_revision_and_stale_retries_do_not_copy() {
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        let edit = Edit::default();
        let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
        edit.observe(&view);
        let scene = crate::capture::scene::Lease::default();
        scene.change().edit = Some(edit.clone());
        scene.change().origin = Some("editor".into());
        let probe = Rc::new(Probe::default());
        let run = |command, services| {
            let next =
                Commit::begin(&scene, command, 2, probe.mount(), CopyIntent::fixture).unwrap();

            rendered(next, 2, false, "capture".into(), Some(&sample()), services);
            while let Ok(task) = queue.try_recv() {
                jobs::runtime().unwrap().block_on(task).unwrap();
            }
            events()
        };
        use Operation::*;
        assert!(edit.requested(Action::ExportOnly as u8).is_none());
        assert_eq!(
            run(CONFIRM, services()),
            [
                Save as i32,
                Copy as i32,
                Release as i32,
                Recover as i32,
                Report as i32
            ]
        );
        assert_eq!(
            edit.publication
                .revision
                .borrow()
                .as_ref()
                .unwrap()
                .identity
                .source
                .as_deref(),
            Some("editor")
        );
        crate::workspace::CatalogSession::remove(
            crate::workspace::CatalogSession::new(live.clone()).token(),
            &[edit.publication.id.to_string().to_uppercase()],
        )
        .unwrap();
        assert_eq!(
            run(CONFIRM, services()),
            [Release as i32, Recover as i32, Report as i32]
        );
        assert_eq!(
            edit.delivery_message(false),
            Some(crate::capture::delivery::Notice::Storage(STALE).message(false))
        );
        // The stale origin must not be read or recreated by the recovery route.
        let rescue = Services {
            choose: || {
                Box::pin(async {
                    let write: PngWriter = Box::new(|png| png == masked());
                    Some(write)
                })
            },
            ..services()
        };
        assert_eq!(
            run(Action::ExportOnly as u8, rescue),
            [
                Suspend as i32,
                Release as i32,
                Recover as i32,
                Report as i32
            ]
        );
        assert!(
            edit.delivery_message(true)
                .unwrap()
                .contains("PNG exported")
        );
        assert_eq!(edit.recovery(2), None);
        assert_eq!(probe.releases.get(), 3);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn export_is_a_single_masked_write_and_cancellation_retains_the_selection() {
    use Operation::*;
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live);
        let queue = jobs::bind();
        let edit = Edit::default();
        let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
        edit.observe(&view);
        let scene = crate::capture::scene::Lease::default();
        scene.change().edit = Some(edit.clone());
        let probe = Rc::new(Probe {
            scene: Some(scene.clone()),
            ..Default::default()
        });
        let library = DesktopWorkspace::library().unwrap();
        let run = |choose: fn() -> PngChooser| {
            let next = Commit::begin(
                &scene,
                Action::Export as u8,
                1,
                probe.mount(),
                CopyIntent::fixture,
            )
            .unwrap();
            let ports = Services {
                choose,
                ..services()
            };
            rendered(next, 1, false, "capture".into(), Some(&sample()), ports);
            assert_eq!(events(), [Suspend as i32]);
            assert!(probe.suspended.take());
            while let Ok(job) = queue.try_recv() {
                assert!(library.transferring());
                jobs::runtime().unwrap().block_on(job).unwrap();
            }
            assert!(!library.transferring());
            events()
        };
        assert_eq!(
            run(|| Box::pin(async { None })),
            [Release as i32, Recover as i32]
        );
        assert!(edit.publication.revision.borrow().is_none());
        assert_eq!(
            run(|| Box::pin(async {
                let write: PngWriter = Box::new(|_| false);
                Some(write)
            })),
            [Release as i32, Recover as i32, Report as i32]
        );
        assert_eq!(
            edit.delivery_message(true),
            Some(crate::capture::delivery::Notice::Storage(WRITE_ERROR).message(true))
        );
        assert!(edit.publication.revision.borrow().is_none());
        assert_eq!(
            run(|| Box::pin(async {
                let write: PngWriter = Box::new(|png| png == masked());
                Some(write)
            })),
            [Save as i32, Notice as i32, Release as i32, Close as i32]
        );
        assert!(edit.publication.revision.borrow().is_some());
        assert_eq!(probe.releases.get(), 3);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_capture_recovery_serializes_first_publication_and_edited_revision() {
    use crate::{capture::delivery::window::Window, capture::scene::Review, content::ContentRef};
    for order in ["early", "late", "conflict", "removed"] {
        let root = std::env::temp_dir().join(new_record_id());
        {
            let store = Live::open(&root, false, 1 << 28).unwrap();
            let _desktop = DesktopWorkspace::isolated(store.clone());
            let app = DesktopWorkspace::application().unwrap();
            let queue = jobs::bind();
            let review = Rc::new(Review::default());
            let count = Rc::new(Cell::new(0));
            let copied = count.clone();
            let capture = Window::begin(
                Rc::downgrade(&review),
                original().into(),
                None,
                move |_, frames| {
                    let [crate::input::monitor::NativeSnapshot::Image { data, .. }] = frames.items
                    else {
                        panic!()
                    };
                    assert_eq!(data.as_slice(), original());
                    copied.set(copied.get() + 1);
                    assert!(
                        DesktopWorkspace::application()
                            .unwrap()
                            .tasks
                            .blocks_close()
                    );
                    crate::input::output::Write::Published {
                        generation: 1,
                        application: None,
                    }
                },
            )
            .unwrap();
            jobs::runtime().unwrap().block_on(capture.start());
            // Disconnect after the real copy, before the I/O job starts.
            let away = root.with_extension("offline");
            std::fs::rename(&root, &away).unwrap();
            let result = jobs::runtime().unwrap().block_on(capture.publish(
                "Capture".into(),
                "22 × 27 px".into(),
                |_| None,
                |_, _, _| panic!("unsaved"),
                true,
            ));
            std::fs::rename(&away, &root).unwrap();
            assert!(result.is_err());
            assert!(review.settle());
            let scene = Lease::default();
            capture.activate(false, |_, edit| scene.change().edit = Some(edit));
            let edit = scene.read().edit().unwrap().clone();
            let id = edit.publication.id;
            let pending = app.tasks.pending()[0];
            assert!(pending.handled_by(&crate::capture::first::REPAIR));
            let run = || jobs::drive(queue.try_recv().unwrap()).unwrap();
            let probe = Rc::new(Probe::default());
            let mut job = Commit::begin(&scene, CONFIRM, 8, probe.mount(), CopyIntent::fixture);
            app.tasks.retry(pending).unwrap();
            assert!(app.tasks.retry(pending).is_err());
            let first = queue.try_recv().unwrap();
            if order != "late" {
                jobs::drive(first).unwrap();
            } else {
                use std::task::{Context, Waker};
                let mut first = first;
                let _runtime = jobs::runtime().unwrap().enter();
                let mut cx = Context::from_waker(Waker::noop());
                // Occupy the real writer. Poll the retry far enough for
                // Publish to own the first attempt, then submit the edit.
                let edit_work = store
                    .read(|_, _| {
                        assert!(first.as_mut().poll(&mut cx).is_pending());
                        rendered(
                            job.take().unwrap(),
                            8,
                            false,
                            "Edit".into(),
                            Some(&sample()),
                            services(),
                        );
                        let mut editing = queue.try_recv().unwrap();
                        assert!(editing.as_mut().poll(&mut cx).is_pending());
                        assert!(edit.publication.revision.borrow().is_none());
                        Ok(editing)
                    })
                    .unwrap();
                jobs::drive(first).unwrap();
                jobs::drive(edit_work).unwrap();
            }
            let key = id.to_string().to_uppercase();
            if order == "removed" {
                let guard = app.tasks.before_delete(&[id]).unwrap();
                store
                    .publish_record(false, |repo| repo.remove(std::slice::from_ref(&key)))
                    .unwrap();
                drop(guard);
            } else if order == "conflict" {
                let replacement = pixels(111);
                let mut update = Render::import(
                    key.clone(),
                    "Other".into(),
                    "22 × 27 px".into(),
                    &replacement,
                    b"preview",
                );
                update.details.baseline = Some(
                    jobs::runtime()
                        .unwrap()
                        .block_on(edit.publication.first.as_ref().unwrap().ensure())
                        .unwrap()
                        .baseline,
                );
                update.publish(&store).unwrap();
            }
            if order != "late" {
                rendered(
                    job.take().unwrap(),
                    8,
                    false,
                    "Edit".into(),
                    Some(&sample()),
                    services(),
                );
                run();
            }
            assert_eq!(count.get(), 1);
            let reader = app.tasks.reader().unwrap();
            let current = store.read(|db, _| db.current(id)).unwrap();
            if order == "removed" {
                assert!(current.is_none())
            } else {
                let original_ref = ContentRef::new(id, 1).unwrap();
                let initial = reader.select(original_ref, None, None).unwrap();
                assert_eq!(
                    reader.rendered(&initial).unwrap().pixels.as_ref(),
                    original()
                );
                let changed = reader.select(current.unwrap(), None, None).unwrap();
                let output = reader.rendered(&changed).unwrap();
                assert_eq!(output.reference.version(), Some(2));
                if order == "conflict" {
                    assert_eq!(output.pixels.as_ref(), pixels(111));
                } else {
                    assert_eq!(output.pixels.as_ref(), masked());
                    assert_eq!(output.markup.as_deref(), Some(mask_bytes()));
                }
            }
            assert!(app.tasks.pending().is_empty());
            assert_eq!(
                edit.delivery_message(true).is_some(),
                matches!(order, "conflict" | "removed")
            );
            events();
            jobs::shutdown();
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn reopen_transformed_copy(owner: &str, source: Uuid, queue: &async_channel::Receiver<jobs::Job>) {
    use crate::{images::vision, pins::registry::managed as pins};
    use andthen_core::content::ContentRef;
    let drain = || {
        while let Ok(job) = queue.try_recv() {
            jobs::drive(job).unwrap();
        }
    };
    for direction in [pins::Direction::Right, pins::Direction::Vertical] {
        assert!(pins::orient(owner, direction, |done| assert!(done)));
        drain();
    }
    let picture = pins::original(owner).unwrap();
    let subject = Rc::new(RefCell::new(None));
    let target = subject.clone();
    assert!(picture.save_copy(
        |pixels, base, seal| {
            assert_eq!(pixels, base);
            assert_eq!(seal, Some(mask_bytes()));
            Some(RasterInfo {
                size: Point::new(27., 22.),
                labels: vec![],
                thumbnail: vec![],
            })
        },
        move |id, version, digest, seal| {
            assert_ne!(id, source);
            target.replace(Some(Arc::new(vision::Subject::new(
                id, version, digest, seal,
            ))));
        },
        || {}
    ));
    drain();
    assert!(pins::remove(owner));
    let copy = subject.take().unwrap();
    let reader = DesktopWorkspace::application()
        .unwrap()
        .tasks
        .reader()
        .unwrap();
    for (id, pixels) in [(source, masked()), (copy.id, picture.pixels().as_ref())] {
        let selected = reader
            .select(ContentRef::new(id, 1).unwrap(), None, None)
            .unwrap();
        let rendered = reader.rendered(&selected).unwrap();
        assert_eq!(rendered.pixels.as_ref(), pixels);
        assert_eq!(rendered.markup.as_deref(), Some(mask_bytes()));
    }
    let completed = Rc::new(Cell::new(false));
    let finished = completed.clone();
    vision::start(
        copy,
        true,
        |png, seal, done| {
            let pixels = image::load_from_memory(&png).unwrap().into_rgba8();
            assert_eq!(pixels.dimensions(), (27, 22));
            assert!(pixels.pixels().all(|p| p.0 == [0, 0, 0, 255]));
            assert_eq!(
                crate::markup::recognition_masks(seal.as_deref(), 27, 22).unwrap(),
                [andthen_core::Rect::new(0., 0., 27., 22.)]
            );
            done(Ok("".into()));
            Box::new(|| {})
        },
        true,
        Some(Box::new(move |outcome| {
            assert!(matches!(outcome,Ok(text) if text.is_empty()));
            finished.set(true);
        })),
    );
    drain();
    assert!(completed.get());
}

#[test]
fn double_click_publishes_one_masked_frame_and_only_retries_failed_destinations() {
    use crate::{
        capture::{
            edit::Recovery,
            scene::freeze::{Freeze, Mode},
        },
        input::output::Write,
        pins::registry::managed as pins,
        preferences::Profile,
    };
    use Operation::*;
    use andthen_core::Rect;
    thread_local! {
        static OPEN: Cell<Option<String>> = const { Cell::new(None) };
        static WRITES: Cell<usize> = const { Cell::new(0) };
        static ATTEMPTS: Cell<usize> = const { Cell::new(0) };
        static ERROR: Cell<bool> = const { Cell::new(false) };
    }
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root.join("library"), false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let profile = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&root.join("settings"))));
        let queue = jobs::bind();
        pins::attach(pins::Host {
            screens: || {
                let rect = Rect::new(0., 0., 1440., 900.);
                vec![pins::Monitor::new("main".into(), rect, rect)]
            },
            mouse: || panic!("must use the frozen selection"),
            english: || true,
            open: |key| {
                assert!(OPEN.replace(Some(key.into())).is_none());
                true
            },
            checkpoint: |_| true,
            refresh: |_| {},
        });
        assert!(pins::restore_workspace());
        for (mode, copied, fail_copy, fail_pin) in [
            ("pinAndCopy", false, false, false),
            ("pinAndCopy", false, true, true),
            ("pinAndCopy", false, false, true),
            ("pinAndCopy", false, true, false),
            ("pinAndCopy", true, false, false),
            ("pin", false, false, false),
            ("copy", false, false, false),
            ("copy", true, false, false),
        ] {
            WRITES.set(0);
            ATTEMPTS.set(0);
            ERROR.set(fail_copy);
            profile.panel_edit("capture.doubleClick", "", mode, true);
            assert_eq!(profile.capture().double_click.tag(), mode);
            let scene = Lease::default();
            Freeze::begin(scene.clone(), Mode::Select, None, false, vec![]).unwrap();
            let selection = Rect::new(120., 100., 22., 27.);
            scene
                .change()
                .select_region(selection, selection.origin(), false);
            let edit = Edit::default();
            if copied {
                edit.read_intent().copied();
            }
            let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
            edit.observe(&view);
            scene.change().edit = Some(edit.clone());
            let probe = Rc::new(Probe::default());
            let issue = |retry: bool| {
                let job = Commit::begin(&scene, Destination::DoubleClick, 5, probe.mount(), || {
                    ATTEMPTS.set(ATTEMPTS.get() + 1);
                    CopyIntent::fixture()
                })
                .unwrap();
                assert_eq!(job.reuses_frame(), retry);
                let mut ports = services();
                ports.copy = |_, _, items| {
                    let [crate::input::monitor::NativeSnapshot::Image { data, masks, .. }] =
                        items.items
                    else {
                        panic!()
                    };
                    assert_eq!(data.as_slice(), masked());
                    assert_eq!(masks.as_deref(), Some(mask_bytes()));
                    WRITES.set(WRITES.get() + 1);
                    if ERROR.replace(false) {
                        Write::Failed
                    } else {
                        Write::Published {
                            generation: 43,
                            application: None,
                        }
                    }
                };
                if retry {
                    ports.measure = |_, _, _| panic!("duplicate save");
                }
                let payload = (!retry).then(sample);
                rendered(job, 5, true, "Saved".into(), payload.as_ref(), ports);
                while let Ok(work) = queue.try_recv() {
                    jobs::drive(work).unwrap();
                }
            };
            issue(false);
            let saved=edit.publication.revision.borrow().clone().unwrap_or_else(||panic!("save failed in {mode}, copied={copied}, fail_copy={fail_copy}, fail_pin={fail_pin}, notice={:?}",edit.delivery_message(true)));
            assert_eq!(saved.identity.version, 1);
            assert_eq!(saved.markup.as_deref(), Some(mask_bytes()));
            let pin = OPEN.take();
            assert_eq!(pin.is_some(), mode != "copy");
            if let Some(id) = &pin {
                assert!(pins::awaiting_frame(id));
                assert_eq!(pins::view(id).unwrap().frame, selection);
                assert_eq!(probe.releases.get(), 0);
                if fail_pin {
                    pins::failed(id)
                } else {
                    pins::mounted(id);
                }
            }
            let recovery = match (fail_copy, fail_pin) {
                (true, true) => Some(Recovery::RetryBoth),
                (true, false) => Some(Recovery::RetryCopy),
                (false, true) => Some(Recovery::RetryPin),
                _ => None,
            };
            assert_eq!(edit.recovery(5), recovery);
            if recovery.is_some() {
                issue(true);
                let retry = OPEN.take();
                assert_eq!(retry.is_some(), fail_pin);
                if let Some(id) = retry {
                    assert_eq!(pins::view(&id).unwrap().frame, selection);
                    pins::mounted(&id);
                    assert!(pins::remove(&id));
                }
            }
            if mode == "pinAndCopy" && !copied && !fail_copy && !fail_pin {
                reopen_transformed_copy(pin.as_deref().unwrap(), edit.publication.id, &queue);
            } else if !fail_pin && let Some(id) = pin {
                assert!(pins::remove(&id));
            }
            assert_eq!(
                WRITES.get(),
                usize::from(!copied && mode != "pin") + usize::from(fail_copy)
            );
            assert_eq!(ATTEMPTS.get(), WRITES.get());
            assert!(Arc::ptr_eq(
                &saved,
                edit.publication.revision.borrow().as_ref().unwrap()
            ));
            let log = events();
            assert_eq!(log.iter().filter(|v| **v == Save as i32).count(), 1);
            assert!(matches!(log.last(),Some(v) if *v==Close as i32 || *v==PinClose as i32));
        }
        assert!(pins::checkpoint_workspace());
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}
