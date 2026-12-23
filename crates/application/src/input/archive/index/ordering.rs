//! Exercise the real workspace command, device receipt, journal, and removal
//! ticket against an isolated library. No system clipboard is consulted.
use super::*;
use crate::{
    content::Material, content::Origin, content::Selection, content::access::Intent,
    content::access::Policy, input::archive::tests::setup, input::monitor::NativeSnapshot,
    input::output::ClipboardDevice, input::output::CopyIntent, input::output::Layout,
    input::output::NativeWrite, operations::Builtin, operations::Devices, operations::OperationId,
    platform::Sequence, preferences::Profile, removal::Applied, removal::Issue,
    workspace::Application, workspace::DesktopWorkspace, workspace::jobs,
};
use std::{cell::Cell, rc::Rc, sync::mpsc, time::Duration};

thread_local! {
    static WRITES:Cell<u64>=const{Cell::new(0)};
    static CONFIRM:Cell<Option<u64>>=const{Cell::new(None)};
    static REVOKE:Cell<Option<crate::input::incoming::SourceGrant>>=const{Cell::new(None)};
}

struct Device;
impl ClipboardDevice for Device {
    fn sequence(&self) -> Option<Sequence> {
        if let Some(grant) = REVOKE.take() {
            grant.revoke_use(crate::content::Permission::Clipboard);
        }
        Some(Sequence(50 + WRITES.get()))
    }
    fn layout(&self) -> Layout {
        Layout::Mac
    }
    fn write(&self, items: &[NativeSnapshot], _: CopyIntent) -> NativeWrite {
        if let Some(ticket) = CONFIRM.take() {
            assert_eq!(delete(ticket).err(), Some(CONFLICT));
        }
        WRITES.set(WRITES.get() + 1);
        NativeWrite::Written {
            generation: self.sequence().unwrap().0 as i64,
            application: Some("org.andthen.test".into()),
            positions: self.layout().positions(items).unwrap(),
        }
    }
}
fn request(operation: i32, ticket: u64, needle: &str) -> Result<Reply> {
    Query {
        session: DesktopWorkspace::worker_token().unwrap(),
        orders: DesktopWorkspace::application()
            .unwrap()
            .tasks
            .history
            .clone(),
        query: needle,
        category: "all",
        operation,
        ticket,
        all: needle.is_empty(),
        ..Default::default()
    }
    .run()
}
fn review() -> u64 {
    request(4, 0, "").unwrap().ticket
}
fn delete(ticket: u64) -> Result<Reply> {
    request(5, ticket, "")
}
fn attach(app: &Application) {
    WRITES.set(0);
    let store = app.store().unwrap();
    app.preferences
        .get_or_init(|| Rc::new(Profile::open(&store.root().join("options"))))
        .remember(true);
    app.clipboard(50);
    app.tasks.connect(Devices {
        video: None,
        clipboard_layout: crate::input::output::Layout::Mac,
        codes: None,
        recognize: |_, _, _| panic!("unexpected OCR"),
        copy_intent: || CopyIntent::issue(Device.sequence()),
        write: |app, intent, items| app.write_clipboard(intent, &Device, items),
    });
}
fn stored(app: &Application, material: Material<'_>) -> Selection {
    let policy = Policy {
        same_library: true,
        authorized: true,
        current: true,
        ..Default::default()
    };
    app.tasks
        .reader()
        .unwrap()
        .begin(Origin::Import, Intent::Confirm, policy)
        .unwrap()
        .accept(policy, material, None, None, 0)
        .unwrap()
}
fn copy(app: &Application, input: &Selection) {
    let choice = app
        .tasks
        .menu(input)
        .into_iter()
        .find(|v| v.offer.id == OperationId::Builtin(Builtin::Copy))
        .unwrap();
    let task = app
        .tasks
        .invoke(Uuid::new_v4(), &choice, HashMap::new())
        .unwrap();
    drop(task);
}
fn block_fifo(app: &Application) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel();
    app.clipboard(0).journal.submit(move || {
        let _ = rx.recv_timeout(Duration::from_secs(10));
    });
    tx
}
fn drain(queue: &async_channel::Receiver<jobs::Job>) {
    while let Ok(job) = queue.try_recv() {
        jobs::drive(job).unwrap();
    }
}

#[test]
fn delayed_history_write_rechecks_the_original_grant_under_the_writer_lease() {
    use andthen_storage::content::{HistoryInfo, HistoryMember, Material};
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    let access = app.tasks.history_access();
    let grant = crate::input::archive::history_grant(Intent::Copy, access.valid()).unwrap();
    // The adapter has admitted the read, but a revoke and regrant complete
    // before the prepared image gets the writer. Only new reads may commit.
    app.tasks.set_library_writable(false).unwrap();
    app.tasks.set_library_writable(true).unwrap();
    assert!(app.tasks.history_access().valid());
    let event = Uuid::new_v4();
    let saved = db.save_history(
        event,
        123.,
        HistoryInfo::default(),
        &[HistoryMember {
            material: Material::Image(b"delayed clipboard image"),
            rich: None,
            markup: None,
        }],
        grant,
        || {
            assert_eq!(db.try_movie_commit(|_| Ok(false)), Ok(None));
            !access.valid()
        },
    );
    assert_eq!(saved, Err(andthen_storage::CANCELLED));
    assert!(db.pending_publications().unwrap().is_empty());
    assert!(
        db.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
            .is_empty()
    );
}

#[test]
fn generic_copy_rechecks_permission_after_the_native_sequence_callback() {
    use crate::input::incoming::Imported;
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    let queue = jobs::bind();
    for revoke in [true, false] {
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        let input = app
            .begin_import(&grant, Uuid::new_v4())
            .unwrap()
            .read(|| Ok(Imported::Text("limited".into())))
            .unwrap()
            .selection(&app)
            .unwrap();
        copy(&app, &input);
        REVOKE.set(revoke.then_some(grant));
        drain(&queue);
        assert!(REVOKE.take().is_none());
        assert_eq!(WRITES.get(), u64::from(!revoke));
    }
}

#[test]
fn restricted_source_can_copy_without_adding_an_observation() {
    use crate::{content::Permission, input::incoming::Imported, input::output::Write};
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    let queue = jobs::bind();
    for revoke_early in [true, false] {
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        let input = app
            .begin_persistent_import(&grant, Uuid::new_v4())
            .unwrap()
            .read(|| Ok(Imported::Text("limited".into())))
            .unwrap()
            .selection(&app)
            .unwrap();
        if revoke_early {
            grant.revoke_use(Permission::Save);
        }
        let intent = CopyIntent::issue(Device.sequence());
        let result = app.copy_materials(
            true,
            app.tasks.history_access(),
            input.items(),
            vec![NativeSnapshot::plain("limited".into())],
            |items| {
                grant.revoke_use(Permission::Save);
                app.write_clipboard(intent, &Device, items)
            },
        );
        assert!(matches!(result, Write::Published { .. }));
    }
    drain(&queue);
    assert_eq!(WRITES.get(), 2);
    assert!(
        db.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
            .is_empty()
    );
    jobs::shutdown();
}

#[test]
fn pending_same_group_stales_clear_and_reconciliation_cannot_resend_or_revive() {
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    let first = stored(&app, Material::Text("alpha"))
        .single()
        .unwrap()
        .clone();
    let other = stored(&app, Material::Text("beta"))
        .single()
        .unwrap()
        .clone();
    let input = Selection::new(vec![first.clone(), other, first]).unwrap();
    let queue = jobs::bind();
    let rows = || {
        db.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
    };
    copy(&app, &input);
    drain(&queue);
    assert_eq!(WRITES.get(), 1);
    let row = rows().pop().unwrap();
    assert_eq!(row.observations.len(), 1);
    let members = &row.observations[0].members;
    assert_eq!(members.len(), 3);
    for (reference, expected) in members.iter().zip(["alpha", "beta", "alpha"]) {
        let value = db
            .read(|db, _| db.read_revision(*reference))
            .unwrap()
            .unwrap();
        assert_eq!(value.text.as_deref(), Some(expected));
    }
    let sheet = app.present_removal(Some("clipboard"));
    CONFIRM.set(Some(review()));
    let queued = review();
    let lost = review();
    let release = block_fifo(&app);
    app.tasks.history.lose_next_reply();
    copy(&app, &input);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert!(CONFIRM.get().is_none());
    assert_eq!(WRITES.get(), 2);
    assert_eq!(rows()[0].observations.len(), 1);
    assert!(matches!(
        app.confirm_removal(&sheet),
        Applied::Failed(Issue::Changed)
    ));
    assert_eq!(rows(), vec![row]);
    assert_eq!(delete(queued).err(), Some(CONFLICT));
    assert_eq!(request(4, 0, "").err(), Some(CONFLICT));
    release.send(()).unwrap();
    drain(&queue);
    let entries = rows();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].observations.len(), 2);
    assert_eq!(delete(lost).err(), Some(CONFLICT));
    let pending = app.tasks.pending();
    assert_eq!(pending.len(), 1);
    let repair = pending[0];
    assert!(repair.handled_by(&crate::input::archive::order::REPAIR));
    assert!(app.tasks.blocks_close());
    assert!(app.tasks.retry(repair).unwrap().is_none());
    assert!(app.tasks.retry(repair).is_err());
    drain(&queue);
    assert_eq!(WRITES.get(), 2);
    assert!(app.tasks.pending().is_empty());
    assert_eq!(rows(), entries);
    let sheet = app.present_removal(Some("clipboard"));
    let summary = |en| app.removals.summary(sheet.parse().unwrap(), en).unwrap();
    assert_eq!(summary(false).count, 1);
    assert!(
        summary(false)
            .warning
            .contains("2 次复制事件中的全部 6 个成员位置")
    );
    assert!(
        summary(true)
            .warning
            .contains("2 copy events containing 6 positions")
    );
    assert!(matches!(app.confirm_removal(&sheet), Applied::Changed(_)));
    assert!(rows().is_empty());
    assert!(app.tasks.retry(repair).is_err());
    assert_eq!(WRITES.get(), 2);
    copy(&app, &input);
    drain(&queue);
    assert_eq!(WRITES.get(), 3);
    let after = rows();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].observations.len(), 1);
    assert!(!entries[0].observations.contains(&after[0].observations[0]));
    delete(review()).unwrap();
    assert!(rows().is_empty());
    jobs::shutdown();
}

#[test]
fn staged_image_history_stays_pending_until_the_original_volume_returns() {
    let (root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    let png = crate::qr::Artwork::encode("image", 256).unwrap().into_png();
    db.put_image(&png, 1.).unwrap();
    let input = stored(&app, Material::Image(&png));
    let queue = jobs::bind();
    copy(&app, &input);
    drain(&queue);
    let rows = || {
        db.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
    };
    assert_eq!(rows()[0].observations.len(), 1);
    let ticket = review();
    let sheet = app.present_removal(Some("clipboard"));
    let release = block_fifo(&app);
    copy(&app, &input);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let path = db
        .snapshot(|db, reserved| Ok(db.overview(reserved)?.volumes[0].path.clone()))
        .unwrap();
    let offline = root.0.join("disconnected");
    std::fs::rename(&path, &offline).unwrap();
    release.send(()).unwrap();
    drain(&queue);
    let pending = db.pending_publications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(delete(ticket).err(), Some(CONFLICT));
    assert!(matches!(
        app.confirm_removal(&sheet),
        Applied::Failed(Issue::Changed)
    ));
    let id = key(rows()[0].id);
    assert!(db.publish_record(false, |repo| repo.remove(&[id])).is_err());
    assert_eq!(rows()[0].observations.len(), 1);
    let repair = app
        .tasks
        .pending()
        .into_iter()
        .find(|item| item.handled_by(&crate::input::archive::order::REPAIR))
        .unwrap();
    std::fs::rename(offline, path).unwrap();
    assert!(app.tasks.retry(repair).unwrap().is_none());
    drain(&queue);
    assert!(db.pending_publications().unwrap().is_empty());
    assert!(app.tasks.pending().is_empty());
    assert_eq!(rows()[0].observations.len(), 2);
    assert_eq!(WRITES.get(), 2);
    jobs::shutdown();
}

#[test]
fn replay_reopened_history_by_occurrence_then_clear_only_the_matching_group() {
    replay_and_remove(false);
}

#[test]
fn deleting_the_latest_copy_preserves_transfers_from_the_earlier_event() {
    replay_and_remove(true);
}

fn select_group(app: &Application, owner: [u8; 16]) {
    use andthen_core::browse::navigation::{Mode, Section};
    let library = &app.library;
    library.local_dates(|_| Default::default(), |_, _| 20261221.);
    library.visit(Section::Clipboard, Some(Uuid::from_bytes(owner)));
    let page = library
        .request_page(app.store().unwrap(), Mode::Refresh, false)
        .unwrap()
        .unwrap();
    assert!(
        library
            .accept_page(page.recv_blocking().unwrap())
            .unwrap()
            .accepted
    );
    assert_eq!(library.chosen_ids(), Some(vec![owner]));
}

fn shared_frames(
    app: &Application,
    mut content: crate::input::archive::Content<'_>,
) -> (Uuid, [u64; 2]) {
    use andthen_core::input::clipboard::control::Entry as Pick;
    let live = app.store().unwrap();
    let [old, recent] = [(1., "Alpha"), (2., "Gamma")].map(|(stamp, name)| {
        let event = Uuid::new_v4();
        content.details.source = Some(name.into());
        let owner = content
            .save(&live, key(event.into_bytes()), 1_000_000_000. + stamp)
            .unwrap();
        (Uuid::parse_str(&owner).unwrap(), event)
    });
    assert_eq!(old.0, recent.0);
    let tokens = [old.1, recent.1].map(|event| {
        let pick = Pick {
            id: old.0.into_bytes(),
            event: event.into_bytes(),
            has_event: true,
            version: 1,
            plain: false,
            original: false,
        };
        let (_, frame) = crate::input::archive::load::display(
            DesktopWorkspace::worker_token().unwrap(),
            &[pick],
            true,
        )
        .unwrap()
        .pop()
        .unwrap();
        frame.retain()
    });
    let inputs =
        tokens.map(|token| crate::input::ClipboardFrame::selection_job(token).unwrap()().unwrap());
    let [first, second] = inputs.each_ref().map(|input| input.single().unwrap());
    assert_eq!(first.reference(), second.reference());
    assert_eq!(first.event(), Some(old.1));
    assert_eq!(second.event(), Some(recent.1));
    (old.0, tokens)
}

#[test]
fn history_path_copy_stays_bound_to_the_selected_event_through_delete_and_rollback() {
    use crate::input::{
        ClipboardFrame, QuickEffect,
        archive::{Content, Details},
        output::{Receipt, Write},
    };
    let (root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    let file = root.0.join("shared.txt");
    std::fs::write(&file, b"file").unwrap();
    let path = file.to_str().unwrap();
    let (owner, tokens) = shared_frames(
        &app,
        Content {
            text: path,
            details: Details {
                files: vec![path.into()],
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let commands = tokens.map(|t| ClipboardFrame::get(t).unwrap().toolbar(t, false));
    let reveal = |n: usize| match commands[n].execute("reveal", "0", true, |_| panic!("write")) {
        QuickEffect::Reveal(target) => {
            assert_eq!(target, path);
            true
        }
        QuickEffect::Stale => false,
        _ => panic!("unexpected reveal command"),
    };
    let read = |n: usize| {
        let QuickEffect::CopyPaths(read) =
            commands[n].execute("literal", "", true, |_| panic!("raw path write"))
        else {
            panic!("expected an event-bound path selection")
        };
        read()
    };
    let writes = Cell::new(0);
    let send = |input: &Selection| {
        jobs::runtime()
            .unwrap()
            .block_on(app.copy_selected_text(input, |value| {
                assert_eq!(value, path);
                writes.set(writes.get() + 1);
                Write::Published {
                    generation: writes.get(),
                    application: None,
                }
            }))
    };
    let inputs = [read(0).unwrap(), read(1).unwrap()];
    {
        let _rollback = app.tasks.before_delete(&[owner]).unwrap();
        for (n, input) in inputs.iter().enumerate() {
            assert!(!reveal(n));
            assert!(read(n).is_err());
            assert!(matches!(send(input), Receipt::Failed));
        }
        assert_eq!(writes.get(), 0);
    }
    for (n, input) in inputs.iter().enumerate() {
        assert!(reveal(n));
        assert!(matches!(send(input), Receipt::Copied));
    }
    assert_eq!(writes.get(), 2);
    let one = request(4, 0, "Alpha").unwrap().ticket;
    let hold = app.tasks.before_delete(&[owner]).unwrap();
    delete(one).unwrap();
    drop(hold);
    assert!(!reveal(0));
    assert!(reveal(1));
    assert!(read(0).is_err());
    assert!(matches!(send(&inputs[0]), Receipt::Failed));
    assert_eq!(writes.get(), 2);
    assert!(matches!(send(&read(1).unwrap()), Receipt::Copied));
    assert_eq!(writes.get(), 3);
    tokens.into_iter().for_each(ClipboardFrame::retire);
}

#[test]
fn history_text_shortcuts_require_the_displayed_event_through_delete_and_rollback() {
    use crate::input::{
        ClipboardFrame, QuickEffect,
        archive::Content,
        output::{Receipt, Write},
    };
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    let (owner, tokens) = shared_frames(
        &app,
        Content {
            text: "#123456",
            ..Default::default()
        },
    );
    let url = "https://example.org/selected";
    let (link, links) = shared_frames(
        &app,
        Content {
            text: url,
            ..Default::default()
        },
    );
    let open = links.map(|t| ClipboardFrame::get(t).unwrap().toolbar(t, false));
    let commands = tokens.map(|t| ClipboardFrame::get(t).unwrap().toolbar(t, false));
    let writes = Cell::new(0);
    let check = |n: usize, allowed: bool| {
        let effect = open[n].execute("open", "", true, |_| panic!("unexpected write"));
        if allowed {
            assert!(matches!(effect, QuickEffect::Open(target) if target == url));
        } else {
            assert!(matches!(effect, QuickEffect::Stale));
        }
        for (op, expected) in [
            ("copy", "#123456"),
            ("literal", "#123456"),
            ("rgb", "rgb(18, 52, 86)"),
        ] {
            let before = writes.get();
            let effect = commands[n].execute(op, "", true, |text| {
                assert_eq!(text, expected);
                writes.set(writes.get() + 1);
                Write::Published {
                    generation: writes.get(),
                    application: None,
                }
            });
            assert_eq!(writes.get() - before, i64::from(allowed), "{op}");
            if allowed {
                assert!(matches!(effect, QuickEffect::Copied(Receipt::Copied)));
            } else {
                assert!(matches!(effect, QuickEffect::Stale));
            }
        }
    };
    {
        let _rollback = app.tasks.before_delete(&[owner, link]).unwrap();
        check(0, false);
        check(1, false);
    }
    check(0, true);
    check(1, true);
    let one = request(4, 0, "Alpha").unwrap().ticket;
    let hold = app.tasks.before_delete(&[owner, link]).unwrap();
    delete(one).unwrap();
    drop(hold);
    check(0, false);
    check(1, true);
    tokens
        .into_iter()
        .chain(links)
        .for_each(ClipboardFrame::retire);
}

#[test]
fn history_code_retry_keeps_the_image_event_after_the_preview_retires() {
    use crate::{
        capture::recognition,
        input::{ClipboardFrame, archive::Content},
    };
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db);
    let app = DesktopWorkspace::application().unwrap();
    let (owner, tokens) = shared_frames(
        &app,
        Content {
            image: Some(b"pixels"),
            ..Default::default()
        },
    );
    let shots = tokens.map(|token| ClipboardFrame::picture_job(token).unwrap()().unwrap());
    tokens.into_iter().for_each(ClipboardFrame::retire);
    let calls = Cell::new(0);
    let retry = |image: &recognition::Still| {
        image
            .recognize(|pixels, masks| {
                assert_eq!(pixels.as_ref(), b"pixels");
                assert!(masks.is_none());
                calls.set(calls.get() + 1);
            })
            .is_some()
    };
    assert!(shots.iter().all(&retry));
    {
        let _rollback = app.tasks.before_delete(&[owner]).unwrap();
        assert!(!shots.iter().any(&retry));
    }
    assert_eq!(calls.get(), 2);
    assert!(shots.iter().all(&retry));
    let one = request(4, 0, "Alpha").unwrap().ticket;
    let hold = app.tasks.before_delete(&[owner]).unwrap();
    delete(one).unwrap();
    drop(hold);
    assert!(!retry(&shots[0]));
    assert!(retry(&shots[1]));
    assert_eq!(calls.get(), 5);
    app.tasks.set_recognition_allowed(false).unwrap();
    app.tasks.set_recognition_allowed(true).unwrap();
    assert!(shots[1].pixels_current() && !retry(&shots[1]));
}

#[test]
fn library_vision_rechecks_the_exact_event_after_loading_before_native_dispatch() {
    use crate::{
        capture::recognition::LibraryImage,
        input::{
            ClipboardFrame,
            archive::{Content, pending_recognition},
        },
    };
    use std::task::{Context, Wake, Waker};
    // Hold the read lease through the first poll so even a hot-cache read
    // cannot finish inline. The wake occurs after the worker releases it.
    struct Ready(mpsc::Sender<()>);
    impl Wake for Ready {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }
    thread_local! { static READS: Cell<usize> = const {Cell::new(0)}; }
    READS.set(0);
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    let (owner, tokens) = shared_frames(
        &app,
        Content {
            image: Some(b"pixels"),
            ..Default::default()
        },
    );
    let [first, second] = tokens.map(|token| {
        let frame = ClipboardFrame::get(token).unwrap();
        let event = frame.choice().unwrap().id.parse().unwrap();
        ClipboardFrame::retire(token);
        pending_recognition(&db, &key(owner.into_bytes()), event, Arc::default())
            .unwrap()
            .unwrap()
    });
    select_group(&app, owner.into_bytes());
    let queue = jobs::bind();
    let before_dispatch = || {
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        let mut read = queue.try_recv().unwrap();
        let (tx, rx) = mpsc::channel();
        let waker = Waker::from(Arc::new(Ready(tx)));
        db.read(|_, _| {
            assert!(
                read.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            Ok(())
        })
        .unwrap();
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        read
    };
    let read: crate::images::vision::Reader = |bytes, _, done| {
        assert_eq!(bytes, b"pixels");
        READS.set(READS.get() + 1);
        done(Ok("recognized".into()));
        Box::new(|| {})
    };
    let failed = Rc::new(Cell::new(0));
    let launch = || {
        let failed = failed.clone();
        let selected = Rc::new(LibraryImage::selected(owner).unwrap());
        selected.recognize(true, read, true, move |result| {
            assert!(result.is_err());
            failed.set(failed.get() + 1);
        });
        before_dispatch()
    };
    let first_try = launch();
    {
        let _pending = app.tasks.before_delete(&[owner]).unwrap();
        jobs::drive(first_try).unwrap();
    }
    assert_eq!(failed.get(), 1);
    assert_eq!(READS.get(), 0);
    let second_try = launch();
    // The earlier occurrence requests the same pixels while the scan of
    // Gamma is still waiting. Only Gamma should be cancelled on deletion.
    first.index(read, true);
    let one = request(4, 0, "Gamma").unwrap().ticket;
    let hold = app.tasks.before_delete(&[owner]).unwrap();
    delete(one).unwrap();
    drop(hold);
    jobs::drive(second_try).unwrap();
    assert_eq!(failed.get(), 2);
    assert_eq!(READS.get(), 0);
    second.index(|_, _, _| panic!("deleted event dispatched again"), true);
    drain(&queue);
    assert_eq!(READS.get(), 1);
    jobs::shutdown();
}

fn replay_and_remove(newest: bool) {
    use crate::delivery::Outcome;
    use crate::input::{
        ClipboardFrame,
        output::{Format, NativeRead, Position},
        paste::{self, Host, Operation, native},
    };
    use NativeSnapshot as Item;
    use andthen_core::input::clipboard::{control::Entry as Pick, history::Cursor};
    use andthen_storage::live::Live;
    use std::sync::Arc;
    // The clipboard journal and delivery receipts run on different queues.
    // Close the last connection here so its WAL checkpoint cannot race the
    // next open's file identity check. A leaked owner must fail the test.
    fn close_library(live: Arc<Live>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&live) != 1 {
            assert!(std::time::Instant::now() < deadline, "library still in use");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    thread_local! {
        static SENT:std::cell::RefCell<Vec<Vec<Item>>>=const{std::cell::RefCell::new(Vec::new())};
    }
    struct Sink(Cell<usize>);
    impl Host for Sink {
        fn call(&self, _: Operation, _: Cursor) -> i32 {
            1
        }
    }
    impl native::Destination for Sink {
        fn name(&self) -> &str {
            "Editor"
        }
        fn bundle(&self) -> Option<&str> {
            Some("synthetic.editor")
        }
        fn local(&self) -> bool {
            false
        }
        fn reject(&self, code: i32) {
            panic!("replay unexpectedly rejected: {code}")
        }
        fn insert(
            &self,
            text: Option<&crate::content::Selection>,
            check: &dyn Fn() -> bool,
        ) -> Outcome {
            assert!(text.is_none(), "never send the presentation summary");
            assert!(check() && check());
            self.0.set(self.0.get() + 1);
            Outcome::Sent
        }
    }
    let pixels = crate::qr::Artwork::encode("B", 256).unwrap().into_png();
    let (root, db) = setup();
    let flush = |app: &Application| {
        let (tx, rx) = mpsc::channel();
        app.clipboard(0)
            .journal
            .submit(move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(4)).unwrap();
    };
    let (first, other, last) = {
        let _owner = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach(&app);
        // Observed native positions come from the provider, before the
        // application has assigned any event, version or member identity.
        let observe = |generation, name: &str, url: Option<&str>, rich: Option<usize>| {
            let mut material = Vec::new();
            let mut positions = Vec::new();
            for item in 0..if rich.is_some() { 3 } else { 1 } {
                let mut add = |format| {
                    positions.push(Position {
                        material: item,
                        item,
                        format,
                        file: None,
                        offset: None,
                    })
                };
                if item == 1 {
                    add(Format::Png);
                    material.push(Item::Image {
                        data: Arc::new(pixels.to_vec()),
                        masks: None,
                        preview: |bytes| {
                            crate::local::preview(&crate::local::decode(bytes).ok()?).ok()
                        },
                    });
                } else {
                    add(Format::Plain);
                    if rich == Some(item) {
                        add(Format::Rtf)
                    }
                    material.push(Item::Text {
                        text: "A".into(),
                        rtf: (rich == Some(item)).then(|| br"{\rtf1 A}".to_vec()),
                        html: None,
                    });
                }
            }
            let mut read = NativeRead {
                material: if material.len() == 1 {
                    material.pop().unwrap()
                } else {
                    Item::Group(material)
                },
                positions,
            };
            let slice = match &mut read.material {
                Item::Group(group) => group.as_mut_slice(),
                v => std::slice::from_mut(v),
            };
            app.verify_clipboard_read(generation, &read.positions, slice)
                .unwrap();
            let record = read.material.enqueue(
                &app.clipboard(generation),
                (Some(name.into()), url.map(String::from)),
                None,
            );
            flush(&app);
            Uuid::from_bytes(record.id)
        };
        let first = observe(51, "Alpha", Some("https://example.test/first"), Some(0));
        let other = observe(52, "Beta", None, None);
        let last = observe(53, "Gamma", None, Some(2));
        (first, other, last)
    };
    close_library(db);
    let owner;
    let (deleted, retained, query, rich) = if newest {
        (last, first, "gamma", 2)
    } else {
        (first, last, "alpha", 0)
    };
    let previous = {
        let live = Live::open(&root.0, true, 4096).unwrap();
        let _workspace = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach(&app);
        let groups = live
            .read(|db, _| db.clipboard_snapshot("", "image", false))
            .unwrap()
            .0;
        assert_eq!(groups.len(), 1);
        let row = &groups[0];
        owner = row.id;
        // Open the same observation in the library, not just in quick view.
        {
            use crate::pages::delivery::ActiveSource;
            select_group(&app, owner);
            let source = ActiveSource::selected(&app.library).unwrap();
            let open = |range, version| {
                source
                    .selection_job(range, Some((version, "A\nA".into())))
                    .unwrap()()
            };
            assert!(open(Some(0..1), row.version).is_err());
            assert!(open(None, row.version - 1).is_err());
            let group = open(None, row.version).unwrap();
            assert_eq!(group.items().len(), 3);
            for (position, member) in group.items().iter().enumerate() {
                assert_eq!(member.event(), Some(last));
                assert_eq!(member.member(), Some(position));
            }
        }
        assert_eq!(row.observations.len(), 2);
        assert_eq!(
            row.observations
                .iter()
                .map(|o| o.members.len())
                .sum::<usize>(),
            6
        );
        let entry = |event: Uuid| Pick {
            id: row.id,
            version: row.version,
            has_event: true,
            event: event.into_bytes(),
            plain: false,
            original: false,
        };
        let session = DesktopWorkspace::worker_token().unwrap();
        for (event, origin, url, rich) in [
            (first, "Alpha", Some("https://example.test/first"), 0),
            (last, "Gamma", None, 2),
        ] {
            let (_, frame) = crate::input::archive::load::display(session, &[entry(event)], true)
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(frame.choice().unwrap().app.as_deref(), Some(origin));
            assert_eq!(frame.choice().unwrap().url.as_deref(), url);
            assert!(frame.current_text().is_none());
            let token = frame.retain();
            let selection = ClipboardFrame::selection_job(token).unwrap()().unwrap();
            ClipboardFrame::retire(token);
            assert_eq!(selection.items().len(), 3);
            for (i, item) in selection.items().iter().enumerate() {
                assert_eq!(item.member(), Some(i));
                assert_eq!(item.occurrence().unwrap().id, event);
                assert_eq!(
                    item.supports(crate::content::Representation::RichText),
                    i == rich
                );
            }
        }
        native::install(native::Board {
            bitmap: None,
            png: |_| panic!(),
            generation: || Device.sequence().unwrap().0 as i64,
            readable: |_| true,
            copied: || {},
            write: |_, _, _| panic!("a group must never fall through to the summary writer"),
            group: |app, intent, items| {
                SENT.with_borrow_mut(|writes| writes.push(items.items.to_vec()));
                app.write_clipboard(intent, &Device, items)
            },
        });
        let sink = Sink(Cell::new(0));
        let queue = paste::Session::freeze(&[entry(first), entry(last)]).unwrap();
        let rt = jobs::runtime().unwrap();
        for (count, event) in [first, last].into_iter().enumerate() {
            assert_eq!(queue.current(), Some(entry(event)));
            let prepared = rt.block_on(
                native::Request::selected(entry(event), false)
                    .prepare()
                    .reserve(),
            );
            queue.execute(prepared, false, false, &sink);
            assert_eq!(sink.0.get(), count + 1);
            assert_eq!(WRITES.get(), count as u64 + 1);
            flush(&app);
        }
        rt.block_on(native::copy_entry(
            native::Request::selected(entry(first), false),
            || true,
        ))
        .unwrap();
        assert_eq!(WRITES.get(), 3);
        let sent = SENT.take();
        assert_eq!(sent.len(), 3);
        for (items, rich) in sent.iter().zip([0, 2, 0]) {
            assert_eq!(items.len(), 3);
            for (i, item) in items.iter().enumerate() {
                match item {
                    Item::Image { data, .. } => {
                        assert_eq!(i, 1);
                        assert_eq!(data.as_slice(), pixels.as_ref())
                    }
                    Item::Text { text, rtf, .. } => {
                        assert_eq!(text, "A");
                        assert_eq!(
                            rtf.as_deref(),
                            (i == rich).then_some(br"{\rtf1 A}".as_slice())
                        )
                    }
                    _ => panic!(),
                }
            }
        }
        let preview = |query: &str| {
            Query {
                session,
                orders: app.tasks.history.clone(),
                operation: 4,
                query,
                category: "image",
                ..Default::default()
            }
            .run()
            .unwrap()
            .ticket
        };
        let both = preview("");
        let review = ClipboardFrame::deletion(both, true).unwrap();
        assert!(
            review
                .details
                .contains("2 copy events containing 6 positions")
        );
        discard_review(both);
        let one = preview(query);
        let review = ClipboardFrame::deletion(one, false).unwrap();
        assert!(review.details.contains("1 次复制事件中的全部 3 个成员位置"));
        assert!(
            ClipboardFrame::deletion(one, true)
                .unwrap()
                .details
                .contains("1 copy event containing 3 positions.")
        );
        let stage = |event, index: usize| {
            let (_, frame) = crate::input::archive::load::display(session, &[entry(event)], true)
                .unwrap()
                .pop()
                .unwrap();
            let token = frame.retain();
            let input = ClipboardFrame::selection_job(token).unwrap()().unwrap();
            ClipboardFrame::retire(token);
            let one = Selection::from(input.items()[index].clone());
            let batch = app
                .tasks
                .reserve_clipboard(Uuid::new_v4(), Builtin::Copy, one)
                .unwrap();
            let t = batch.prepare(0).unwrap();
            let items = app
                .tasks
                .reader()
                .unwrap()
                .native_items(t.materials())
                .unwrap();
            (t, items)
        };
        let (removed, original) = stage(deleted, rich);
        let (kept, later) = stage(retained, rich);
        assert_eq!(
            removed.materials().items()[0].reference(),
            kept.materials().items()[0].reference()
        );
        assert!(matches!(
            original.as_slice(),
            [Item::Text { rtf: Some(_), .. }]
        ));
        assert!(matches!(later.as_slice(), [Item::Text { rtf: None, .. }]));
        let (removed_image, _) = stage(deleted, 1);
        let (removed_duplicate, _) = stage(deleted, 2 - rich);
        let (kept_image, _) = stage(retained, 1);
        let sent = stage(deleted, rich)
            .0
            .dispatch_many(|_, _| ((), Outcome::Confirmed))
            .unwrap()
            .1;
        let ids = [Uuid::from_bytes(owner)];
        {
            let _rollback = app.tasks.before_delete(&ids).unwrap();
            assert!(!removed.materials().valid() && !kept.materials().valid());
        }
        assert!(removed.materials().valid() && kept.materials().valid());
        let reservation = app.tasks.before_delete(&ids).unwrap();
        delete(one).unwrap();
        drop(reservation);
        assert!(
            live.read(|db, _| db.history_event(deleted))
                .unwrap()
                .is_empty()
        );
        assert!(
            !live
                .read(|db, _| db.history_event(retained))
                .unwrap()
                .is_empty()
        );
        for old in [removed, removed_image, removed_duplicate] {
            assert!(
                old.dispatch_many::<()>(|_, _| panic!("deleted event reached the device"))
                    .is_err()
            );
        }
        for current in [kept, kept_image] {
            current
                .dispatch_many(|_, _| ((), Outcome::Confirmed))
                .unwrap()
                .1
                .settle()
                .unwrap();
        }
        sent.settle().unwrap();
        assert!(
            rt.block_on(native::copy_entry(
                native::Request::selected(entry(deleted), false),
                || true
            ))
            .is_err()
        );
        assert_eq!(WRITES.get(), 3);
        live.read(|db, _| db.rebuild_search(andthen_core::search::fields))
            .unwrap();
        live
    };
    close_library(previous);
    let live = Live::open(&root.0, true, 4096).unwrap();
    live.read(|db, _| {
        let all = db.clipboard_snapshot("", "all", true)?.0;
        assert_eq!(all.len(), 2);
        assert!(db.history_event(deleted)?.is_empty());
        assert_eq!(db.history_event(other)?.len(), 1);
        assert_eq!(db.history_event(retained)?.len(), 3);
        assert_eq!(db.history_latest(Uuid::from_bytes(owner))?, Some(retained));
        assert!(db.clipboard_snapshot(query, "image", false)?.0.is_empty());
        Ok(())
    })
    .unwrap();
    let _workspace = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    select_group(&app, owner);
    let sheet = app.present_removal(None);
    assert!(matches!(app.confirm_removal(&sheet), Applied::Changed(_)));
    live.read(|db, _| {
        let remaining = db.clipboard_snapshot("", "all", true)?.0;
        assert_eq!(remaining.len(), 1);
        assert_ne!(remaining[0].id, owner);
        assert_eq!(
            db.history_latest(Uuid::from_bytes(remaining[0].id))?,
            Some(other)
        );
        assert_eq!(db.history_event(other)?.len(), 1);
        assert!(db.history_event(deleted)?.is_empty());
        assert!(db.history_event(retained)?.is_empty());
        Ok(())
    })
    .unwrap();
    let ticket = review();
    let quick = ClipboardFrame::deletion(ticket, true).unwrap();
    assert!(
        quick
            .details
            .contains("1 copy event containing 1 position.")
    );
    discard_review(ticket);
    let sheet = app.present_removal(Some("clipboard"));
    let summary = app.removals.summary(sheet.parse().unwrap(), true).unwrap();
    assert!(
        summary
            .warning
            .contains("1 copy event containing 1 position.")
    );
    app.removals.close_review();
}

#[test]
fn direct_copy_uses_one_repairable_observation_and_never_replays_the_device_write() {
    use crate::input::output::{Receipt, Write};
    let (_root, db) = setup();
    let _workspace = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach(&app);
    let queue = jobs::bind();
    let writes = Cell::new(0);
    let write = |_: &str| {
        writes.set(writes.get() + 1);
        Write::Published {
            generation: 51,
            application: Some("org.andthen.test".into()),
        }
    };
    let rows = || {
        db.read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap()
            .0
    };
    let old = review();
    app.tasks.history.lose_next_reply();
    let Receipt::Recording(done) = app.copy_output("approved", write) else {
        panic!("missing observation")
    };
    assert_eq!(done.recv_blocking(), Ok(false));
    drain(&queue);
    assert_eq!(delete(old).err(), Some(CONFLICT));
    let pending = app.tasks.pending();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].handled_by(&crate::input::archive::order::REPAIR));
    let before = rows();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].observations.len(), 1);
    app.tasks.retry(pending[0]).unwrap();
    drain(&queue);
    assert!(app.tasks.pending().is_empty());
    assert_eq!(rows(), before);
    assert_eq!(writes.get(), 1);
    let receipt = app.copy_output("revoked", |text| {
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        write(text)
    });
    assert!(matches!(receipt, Receipt::Copied));
    assert_eq!(writes.get(), 2);
    assert_eq!(rows(), before);
    jobs::shutdown();
}
