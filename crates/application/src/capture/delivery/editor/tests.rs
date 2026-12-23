use super::*;
use crate::{
    content::ContentRef,
    input::output::{ClipboardWrite, Write},
    library::new_record_id,
    markup::portable::{Picture, Restored},
    workspace::jobs,
};
use andthen_core::Point;
use andthen_storage::content::OutputState;

thread_local! { static EVENTS: RefCell<Vec<Operation>> = const { RefCell::new(Vec::new()) }; }
struct Viewer;
impl crate::capture::edit::ReceiptView for Viewer {
    fn update(&self, edit: &Edit, revision: Option<i64>) {
        if revision.is_some() {
            assert!(edit.delivery_message(false).is_some());
            record(Operation::Report);
        }
    }
}
fn events() -> Vec<Operation> {
    EVENTS.take()
}
fn record(op: Operation) {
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
            record(op);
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
fn annotated(tool: &str) -> crate::markup::Artwork {
    use crate::markup::{Action, PointerLayout, gestures::Input};
    let art = Restored::decode(22, 27, None)
        .unwrap()
        .artwork(|_, _, _, _| panic!("no text"));
    let tools = PointerLayout::new(art.clone(), Default::default());
    tools.command("tool", tool, "", 0.);
    tools.command("style", "color", "000000", 0.);
    for (action, point) in [
        (Action::Press, Point::new(0., 0.)),
        (Action::End, Point::new(22., 27.)),
    ] {
        art.change().pointer_event(
            action,
            Input {
                point,
                clicks: 1,
                scale: 1.,
                ..Default::default()
            },
            &[],
        );
    }
    art
}
static SAMPLE: std::sync::LazyLock<Picture> = std::sync::LazyLock::new(|| {
    let art = annotated("实色遮挡");
    let raw = image::RgbaImage::from_pixel(22, 27, image::Rgba([180, 180, 180, 255]));
    let picture = art
        .snapshot(false, false)
        .unwrap()
        .export(raw, |_, _| false)
        .unwrap();
    assert_eq!(picture.original.as_deref().unwrap(), pixels(180));
    assert_eq!(picture.png.as_ref(), pixels(0));
    assert_eq!(
        crate::markup::recognition_masks(picture.markup.as_deref(), 22, 27).unwrap(),
        [andthen_core::Rect::new(0., 0., 22., 27.)]
    );
    picture
});
fn original() -> &'static [u8] {
    SAMPLE.original.as_deref().unwrap()
}
fn masked() -> &'static [u8] {
    &SAMPLE.png
}
fn mask_bytes() -> &'static [u8] {
    SAMPLE.markup.as_deref().unwrap()
}
fn sample() -> Picture {
    SAMPLE.clone()
}
fn record_copy(items: ClipboardWrite<'_>) {
    let [crate::input::monitor::NativeSnapshot::Image { data, .. }] = items.items else {
        panic!("expected one image")
    };
    assert_eq!(data.as_slice(), masked());
    assert_ne!(data.as_slice(), original());
    record(Operation::Copy);
}

fn assert_redacted(first: ContentRef) {
    let app = DesktopWorkspace::application().unwrap();
    let reader = app.tasks.reader().unwrap();
    let image = reader
        .rendered(&reader.select(first, None, None).unwrap())
        .unwrap();
    assert_eq!(image.pixels.as_ref(), masked());
    assert_eq!(image.markup.as_deref(), Some(mask_bytes()));
}

fn published() -> Write {
    Write::Published {
        generation: 1,
        application: None,
    }
}

fn services() -> Services {
    Services {
        intent: CopyIntent::fixture,
        stamp: |_, _| panic!("no text"),
        choose: || panic!("no export requested"),
        saved: || record(Operation::Notice),
        recognize: |_, _, _, masks| {
            assert_eq!(masks, Some(mask_bytes()));
            record(Operation::Save);
        },
        copy: |_, intent, items| {
            assert!(intent.accepts(Some(crate::platform::Sequence(14))));
            record_copy(items);
            Write::Failed
        },
        read: |_, _, _| panic!("copy should not send an image to AI"),
    }
}

fn rendered(
    commit: Commit,
    english: bool,
    title: String,
    picture: Option<Picture>,
    ports: Services,
) {
    commit.submit(english, title, ports, std::future::ready(picture));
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
            scene.sync_editor(5, false, false, false, false);
            let commit = Commit::begin(&scene, destination, probe.mount(), || panic!()).unwrap();
            let (id, key) = commit.capture_identity();
            scene.sync_editor(revision, false, false, false, false);
            jobs::runtime().unwrap().block_on(commit.rendered(
                false,
                "capture".into(),
                Some(sample()),
                services(),
            ));
            if revision == 5 {
                assert_eq!(events(), [Suspend, Release, Recover]);
            } else {
                // A superseded render is discarded before the editor is suspended.
                assert_eq!(events(), [Release, Recover]);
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
        let free = submit(Action::Ai.into(), 5).unwrap();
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
        let payload = Restored::decode(150, 180, None)
            .unwrap()
            .artwork(|_, _, _, _| panic!("no text"))
            .snapshot(false, false)
            .unwrap()
            .export(image::RgbaImage::new(150, 180), |_, _| false)
            .unwrap();
        scene.sync_editor(5, false, false, false, false);
        let submit = |action: Action, retry: bool| {
            let next = Commit::begin(&scene, action, probe.mount(), CopyIntent::fixture).unwrap();
            assert_eq!(next.reuses_frame(), retry);
            // A later change to scene geometry cannot move this submission.
            scene.change().select_region(
                Rect::new(25., 50., 75., 90.),
                Point::new(30., 60.),
                false,
            );
            let mut ports = services();
            ports.recognize = |_, _, _, _| record(Save);
            rendered(
                next,
                false,
                "capture".into(),
                (!retry).then(|| payload.clone()),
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
        assert_eq!(events(), [Save]);
        assert_eq!(probe.releases.get(), 0);
        let saved = edit.publication.revision.borrow().clone().unwrap();
        saved
            .identity
            .verify(&live, &edit.publication.id.to_string().to_uppercase(), None)
            .unwrap();
        pins::failed(&first);
        assert_eq!(events(), [Release, Recover, Report]);
        assert_eq!(edit.recovery(5), Some(Recovery::RetryPin));
        assert_eq!(edit.recovery(6), None);
        assert_eq!(
            edit.delivery_message(true),
            Some(super::super::Notice::Pin.message(true))
        );
        assert!(pins::view(&first).is_none());

        ACCEPT.set(false);
        let rejected = submit(Action::RetryPin, true);
        assert_eq!(events(), [Release, Recover, Report]);
        assert!(pins::view(&rejected).is_none());
        ACCEPT.set(true);
        let retry = submit(Action::Pin, true);
        assert!(pins::awaiting_frame(&retry));
        assert_eq!(pins::view(&retry).unwrap().frame, selection);
        pins::mounted(&first);
        pins::failed(&rejected);
        assert!(events().is_empty());
        pins::mounted(&retry);
        assert_eq!(events(), [Release, RetainFocus, PinClose]);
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
            scene.sync_editor(5, false, false, false, false);
            Commit::begin(&scene, command, probe.mount(), CopyIntent::fixture).unwrap()
        };
        let submit = |next: Commit, revision| {
            scene.sync_editor(revision, false, false, false, false);
            // A retry must use Rust's saved frame even with no supplied image.
            let payload = (!next.reuses_frame()).then(sample);
            rendered(next, false, "capture".into(), payload, services());
        };
        let finish = || {
            jobs::runtime()
                .unwrap()
                .block_on(queue.try_recv().unwrap())
                .unwrap()
        };
        use Operation::*;
        let first = render(Destination::Confirm);
        let next = render(Destination::Confirm);
        submit(first, 5);
        finish();
        assert!(events().is_empty());
        submit(next, 6);
        finish();
        assert_eq!(events(), [Release, Recover]);
        submit(render(Destination::Confirm), 5);
        finish();
        assert_eq!(events(), [Copy, Save, Release, Recover, Report]);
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
        let alternate = render(Destination::Alternate);
        assert!(alternate.reuses_frame());
        submit(alternate, 5);
        finish();
        assert_eq!(events(), [Copy, Release, Recover, Report]);
        let saved = edit.publication.revision.borrow().clone().unwrap();
        let normal = render(Destination::Confirm);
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
        assert_eq!(events(), [Notice, Release, Close]);
        assert_eq!(probe.releases.get(), 5);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn processing_a_capture_hands_off_only_the_composite_without_saving_or_copying() {
    use Operation::*;
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        let scene = Lease::default();
        let edit = Edit::default();
        scene.change().edit = Some(edit.clone());
        let probe = Rc::new(Probe::default());
        let process = Destination::Process(|selection, ticket| {
            let item = selection.single().unwrap();
            assert!(item.reference().version().is_none());
            let frame = item.session_image().unwrap();
            assert!(Arc::ptr_eq(&frame.pixels, &SAMPLE.png));
            assert_eq!(
                frame.markup.as_deref(),
                crate::markup::flattened(mask_bytes(), 22, 27).as_deref()
            );
            assert_ne!(frame.markup.as_deref(), Some(mask_bytes()));
            ticket.accept();
        });
        let commit =
            Commit::begin(&scene, process, probe.mount(), || panic!("unexpected copy")).unwrap();
        rendered(commit, false, "process".into(), Some(sample()), services());
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        assert_eq!(events(), [Release, RetainFocus, Close]);
        assert!(
            live.read(|db, _| db.current(edit.publication.id))
                .unwrap()
                .is_none()
        );
        assert!(edit.publication.initial.borrow().is_none());
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn confirm_an_arrow_copies_and_saves_the_same_composite_once() {
    use crate::capture::scene::{EditorPort, EditorSession};
    use Operation::*;
    thread_local! { static BOARD: Cell<Option<Arc<Vec<u8>>>> = const { Cell::new(None) }; }
    struct Canvas(Rc<EditorSession>);
    impl EditorPort for Canvas {
        fn visible(&self) -> bool {
            false
        }
        fn dismiss(&self) {}
        fn open(
            self: Rc<Self>,
            _: andthen_core::Rect,
            _: bool,
            _: crate::capture::edit::ReadIntent,
        ) -> bool {
            panic!("unexpected recognition panel")
        }
        fn deliver(self: Rc<Self>, command: Destination) -> bool {
            let mut ports = services();
            ports.copy = |_, _, items| {
                let [crate::input::monitor::NativeSnapshot::Image { data, preview }] = items.items
                else {
                    panic!()
                };
                // Small pictures reuse their encoded PNG even for history.
                assert_eq!(preview(&[]).unwrap().1, data.as_slice());
                assert!(BOARD.replace(Some(data.clone())).is_none());
                record(Copy);
                published()
            };
            ports.recognize = |_, _, _, marks| {
                assert!(marks.is_some());
                record(Save);
            };
            self.0
                .deliver(command, |_, op| record(op), "Arrow".into(), true, ports)
        }
    }

    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        let scene = Lease::default();
        let edit = Edit::default();
        assert!(scene.activate_editor());
        assert!(scene.install_editor(edit.clone()));
        let base = image::RgbaImage::from_pixel(22, 27, image::Rgba([180, 180, 180, 255]));
        let doc = scene.install_document(annotated("箭头"), Arc::new(base));
        scene.bind_editor(Rc::new(Canvas(doc)));
        assert!(scene.submit(Destination::Confirm));
        assert!(!scene.submit(Destination::Confirm));
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        assert_eq!(events(), [Prepare, Copy, Save, Release, Close]);
        let reference = ContentRef::new(edit.publication.id, 1).unwrap();
        let reader = DesktopWorkspace::application()
            .unwrap()
            .tasks
            .reader()
            .unwrap();
        let saved = reader
            .rendered(&reader.select(reference, None, None).unwrap())
            .unwrap();
        assert_ne!(saved.pixels.as_ref(), original());
        assert_eq!(saved.pixels.as_ref(), BOARD.take().unwrap().as_slice());
        assert_eq!(
            live.read(|db, _| db.revisions(reference.id())).unwrap(),
            [reference]
        );
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn closing_the_last_scene_during_copy_does_not_cancel_publication() {
    thread_local! {
        static WINDOW: Cell<Option<Lease>> = const { Cell::new(None) };
    }
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let queue = jobs::bind();
        let scene = Lease::default();
        scene.sync_editor(5, false, true, true, false);
        let commit = Commit::begin(
            &scene,
            Destination::Confirm,
            Box::new(|_| {}),
            CopyIntent::fixture,
        )
        .unwrap();
        let (id, key) = commit.capture_identity();
        WINDOW.set(Some(scene));
        let mut ports = services();
        ports.copy = |_, _, items| {
            record_copy(items);
            let window = WINDOW.take().unwrap();
            let weak = window.downgrade();
            drop(window);
            assert!(weak.upgrade().is_none());
            published()
        };
        rendered(commit, true, "Shot".into(), Some(sample()), ports);
        while let Ok(job) = queue.try_recv() {
            jobs::drive(job).unwrap();
        }
        assert_eq!(events(), [Operation::Copy, Operation::Save]);
        let first = ContentRef::new(id, 1).unwrap();
        assert_eq!(
            live.output_state(key, 0).unwrap(),
            OutputState::Available(first)
        );
        assert_eq!(live.read(|db, _| db.revisions(id)).unwrap(), [first]);
        assert_redacted(first);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn confirm_copies_despite_a_blocked_image_volume_and_retries_only_the_save() {
    retry_blocked_capture(CopyOutcome::Confirmed, false);
}

#[test]
fn confirming_a_new_draft_recovers_the_first_version_without_recopying() {
    for outcome in [CopyOutcome::Confirmed, CopyOutcome::Unknown] {
        retry_blocked_capture(outcome, true);
    }
}

fn retry_blocked_capture(outcome: CopyOutcome, edited: bool) {
    use Operation::*;
    let root = std::env::temp_dir().join(new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _owner = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let queue = jobs::bind();
        let drain = || {
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
        };
        // The catalog can still journal the copy, but neither layer can be appended.
        live.capacity(1).unwrap();
        live.put_image(&pixels(111), 1.).unwrap();
        let blocker = root.join("Images-0002.sqlite");
        std::fs::write(&blocker, b"occupied").unwrap();
        let scene = Lease::default();
        scene.sync_editor(5, false, true, true, false);
        let edit = scene.read().edit().unwrap().clone();
        let view: Rc<dyn crate::capture::edit::ReceiptView> = Rc::new(Viewer);
        edit.observe(&view);
        let probe = Rc::new(Probe::default());
        let first = Commit::begin(
            &scene,
            Destination::Confirm,
            probe.mount(),
            CopyIntent::fixture,
        )
        .unwrap();
        let (id, key) = first.capture_identity();
        assert!(!first.reuses_frame());
        let mut ports = services();
        ports.copy = if outcome == CopyOutcome::Unknown {
            |_, _, items| {
                record_copy(items);
                Write::Unknown(77)
            }
        } else {
            |_, _, items| {
                record_copy(items);
                published()
            }
        };
        rendered(first, true, "Shot".into(), Some(sample()), ports);
        drain();
        assert_eq!(events(), [Copy, Release, Recover, Report]);
        assert_eq!(
            edit.delivery_message(true),
            Some(super::super::Notice::Unsaved(outcome).message(true))
        );
        assert!(live.read(|db, _| db.current(id)).unwrap().is_none());
        assert_eq!(live.output_state(key, 0).unwrap(), OutputState::Pending);
        assert_eq!(std::fs::read(&blocker).unwrap(), b"occupied");
        std::fs::remove_file(blocker).unwrap();

        // Remove the redaction on the new draft. The original key must still
        // publish the redacted version, and the new pixels must stay off the board.
        let payload = edited.then(|| {
            scene.sync_editor(6, false, false, false, false);
            let raw = crate::local::decode(original()).unwrap().into_rgba8();
            Restored::decode(22, 27, None)
                .unwrap()
                .artwork(|_, _, _, _| panic!("no text"))
                .snapshot(false, false)
                .unwrap()
                .export(raw, |_, _| false)
                .unwrap()
        });
        let next = Commit::begin(&scene, Destination::Confirm, probe.mount(), || {
            panic!("save retry issued a second clipboard intent")
        })
        .unwrap();
        assert_eq!(next.reuses_frame(), !edited);
        if !edited {
            assert_eq!(next.capture_identity(), (id, key));
        }
        ports.copy = |_, _, _| panic!("recovery wrote the clipboard again");
        ports.recognize = |_, version, _, marks| {
            assert_eq!(marks, (version == 1).then(mask_bytes));
            record(Save);
        };
        rendered(next, true, "Shot".into(), payload, ports);
        drain();
        let log = events();
        assert_eq!(
            log.iter().filter(|&&op| op == Save).count(),
            1 + usize::from(edited)
        );
        assert!(!log.contains(&Copy));
        assert!(log.ends_with(&[Release, Close]));
        assert!(edit.delivery_message(true).is_none());
        let first = ContentRef::new(id, 1).unwrap();
        assert_eq!(
            live.output_state(key, 0).unwrap(),
            OutputState::Available(first)
        );
        assert_redacted(first);
        let versions = live.read(|db, _| db.revisions(id)).unwrap();
        if edited {
            let second = ContentRef::new(id, 2).unwrap();
            assert_eq!(versions, [second, first]);
            let reader = app.tasks.reader().unwrap();
            let changed = reader
                .rendered(&reader.select(second, None, None).unwrap())
                .unwrap();
            assert_eq!(changed.pixels.as_ref(), original());
            assert!(changed.markup.is_none());
        } else {
            assert_eq!(versions, [first]);
        }
        let pending = app.tasks.pending();
        if outcome == CopyOutcome::Unknown {
            assert_eq!(pending.len(), 1);
            assert!(pending[0].is_unknown() && !pending[0].can_retry());
            let receipts = live.read(|db, _| db.pending_deliveries()).unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].materials[0].source, first);
        } else {
            assert!(pending.is_empty());
        }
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
        scene.sync_editor(2, false, false, false, false);
        let run = |command, services| {
            let next = Commit::begin(&scene, command, probe.mount(), CopyIntent::fixture).unwrap();

            rendered(next, false, "capture".into(), Some(sample()), services);
            while let Ok(task) = queue.try_recv() {
                jobs::runtime().unwrap().block_on(task).unwrap();
            }
            events()
        };
        use Operation::*;
        assert!(edit.requested(&Action::ExportOnly.into(), 2).is_none());
        assert_eq!(
            run(Destination::Confirm, services()),
            [Copy, Save, Release, Recover, Report]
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
            run(Destination::Confirm, services()),
            [Release, Recover, Report]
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
            run(Action::ExportOnly.into(), rescue),
            [Suspend, Release, Recover, Report]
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
            let next =
                Commit::begin(&scene, Action::Export, probe.mount(), CopyIntent::fixture).unwrap();
            let ports = Services {
                choose,
                ..services()
            };
            rendered(next, false, "capture".into(), Some(sample()), ports);
            while let Ok(job) = queue.try_recv() {
                assert!(library.transferring());
                jobs::runtime().unwrap().block_on(job).unwrap();
            }
            assert!(!library.transferring());
            assert!(probe.suspended.take());
            let mut log = events();
            assert_eq!(log.remove(0), Suspend);
            log
        };
        assert_eq!(run(|| Box::pin(async { None })), [Release, Recover]);
        assert!(edit.publication.revision.borrow().is_none());
        assert_eq!(
            run(|| Box::pin(async {
                let write: PngWriter = Box::new(|_| false);
                Some(write)
            })),
            [Release, Recover, Report]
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
            [Save, Notice, Release, Close]
        );
        assert!(edit.publication.revision.borrow().is_some());
        assert_eq!(probe.releases.get(), 3);
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn live_capture_recovery_serializes_first_publication_and_edited_revision() {
    use crate::capture::{delivery::window::Window, scene::Review};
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
                    published()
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
            let mut job = Commit::begin(
                &scene,
                Destination::Confirm,
                probe.mount(),
                CopyIntent::fixture,
            );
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
                            false,
                            "Edit".into(),
                            Some(sample()),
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
                    false,
                    "Edit".into(),
                    Some(sample()),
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
            assert_eq!(
                seal.unwrap(),
                crate::markup::flattened(mask_bytes(), 22, 27).unwrap()
            );
            Some(pins::RasterInfo {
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
    let seal = picture.markup().unwrap();
    assert_ne!(seal.as_ref(), mask_bytes());
    for (id, pixels, layers) in [
        (source, masked(), mask_bytes()),
        (copy.id, picture.pixels().as_ref(), seal.as_ref()),
    ] {
        let selected = reader
            .select(ContentRef::new(id, 1).unwrap(), None, None)
            .unwrap();
        let rendered = reader.rendered(&selected).unwrap();
        assert_eq!(rendered.pixels.as_ref(), pixels);
        assert_eq!(rendered.markup.as_deref(), Some(layers));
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
            assert!(matches!(outcome, Ok(None)));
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
            scene.sync_editor(5, false, false, false, false);
            let issue = |retry: bool| {
                let job = Commit::begin(&scene, Destination::DoubleClick, probe.mount(), || {
                    ATTEMPTS.set(ATTEMPTS.get() + 1);
                    CopyIntent::fixture()
                })
                .unwrap();
                assert_eq!(job.reuses_frame(), retry);
                let mut ports = services();
                ports.copy = |_, _, items| {
                    let [crate::input::monitor::NativeSnapshot::Image { data, .. }] = items.items
                    else {
                        panic!()
                    };
                    assert_eq!(data.as_slice(), masked());
                    assert_ne!(data.as_slice(), original());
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
                // Retry must use the original position even if the scene moved.
                scene.change().select_region(
                    Rect::new(220., 200., 22., 27.),
                    Point::new(220., 200.),
                    false,
                );
                let payload = (!retry).then(sample);
                rendered(job, true, "Saved".into(), payload, ports);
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
            assert_eq!(log.iter().filter(|v| **v == Save).count(), 1);
            assert!(matches!(log.last(), Some(Close | PinClose)));
        }
        assert!(pins::checkpoint_workspace());
        jobs::shutdown();
    }
    std::fs::remove_dir_all(root).unwrap();
}
