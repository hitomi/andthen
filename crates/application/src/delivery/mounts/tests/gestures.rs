use super::*;
use crate::{
    images::publication::Render,
    input::archive::{Content, Details},
    pages::delivery::{ActiveSource, pin},
    recording::media::playback::{Decode, Job, Lease, Player, Sample},
};
use andthen_core::browse::navigation::{Mode, Section};
use std::time::Duration;

fn show(db: &Arc<Live>, section: Section, id: Uuid) {
    let library = DesktopWorkspace::library().unwrap();
    library.media_dates(
        |_| Default::default(),
        |_, _| 20261221.,
        |path| path.ends_with(".mp4"),
    );
    library.visit(section, Some(id));
    let page = library
        .request_page(db.clone(), Mode::Refresh, false)
        .unwrap()
        .unwrap();
    assert!(
        library
            .accept_page(page.recv_blocking().unwrap())
            .unwrap()
            .accepted
    );
}

#[test]
fn library_retry_keeps_note_binding_editable_layers_and_the_sampler_gesture() {
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
    let note = crate::library::new_record_id();
    db.publish::<_, i32>(|repo| {
        crate::notes::create_note(
            &repo.catalog(),
            &note,
            crate::input::archive::now(),
            "- [ ] task",
        )
    })
    .unwrap();
    let image = crate::library::new_record_id();
    let png = |text| crate::qr::Artwork::encode(text, 256).unwrap().into_png();
    let base = png("original");
    let composite = png("rendered");
    let layers = crate::input::archive::encode_seal(&[Rect::new(0.1, 0.1, 0.25, 0.25)]).unwrap();
    let mut render = Render::import(
        image.clone(),
        "image".into(),
        "256 × 256".into(),
        &composite,
        &composite,
    );
    render.original = &base;
    render.markup = Some(&layers);
    render.publish(&db).unwrap();
    {
        let _desktop = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        attach();
        show(&db, Section::Library, note.parse().unwrap());
        let reject = |id: &str, sample| {
            REJECT.set(true);
            pin(id.parse().unwrap(), sample, false);
            let gesture = queue.try_recv().unwrap();
            tokio::task::LocalSet::new().block_on(jobs::runtime().unwrap(), async {
                let task = tokio::task::spawn_local(gesture);
                let mount = tokio::time::timeout(Duration::from_secs(3), queue.recv())
                    .await
                    .unwrap()
                    .unwrap();
                mount.await.unwrap();
                assert!(task.await.unwrap().is_err());
            });
            assert!(!REJECT.get());
            let [pending] = app.tasks.pending()[..] else {
                panic!("expected one refused pin")
            };
            assert!(pending.retries_delivery(Delivery::Pin));
            pending
        };
        for (id, sampling) in [(&note, false), (&image, false), (&image, true)] {
            let pending = reject(id, sampling);
            app.tasks.retry(pending).unwrap();
            pump(&queue);
            let [failed, mounted] = OPENED.take().try_into().unwrap();
            assert!(pins::view(&failed).is_none());
            assert_eq!(SAMPLING.take(), sampling);
            assert!(!pins::mounted(&mounted));
            if id == &note {
                assert_eq!(pins::view(&mounted).unwrap().note.as_ref(), Some(&note));
            } else {
                let edit = pins::ImageSession::begin(&mounted).unwrap();
                assert_eq!(&*edit.original(), base.as_ref());
                assert_eq!(edit.markup().as_deref(), Some(layers.as_slice()));
            }
            assert!(pins::remove(&mounted));
            pump(&queue);
        }
        reject(&image, true);
        assert!(pins::checkpoint_workspace());
    }
    drop(db);
    let app = Application::new(Live::open(&directory.library(), true, 1 << 20).unwrap());
    app.tasks.restore_deliveries(true);
    pump(&queue);
    let [pending] = app.tasks.pending()[..] else {
        panic!("missing failed pin")
    };
    assert!(!pending.can_retry());
    assert!(app.tasks.retry(pending).is_err());
}

#[test]
fn selected_history_video_inherits_only_its_own_player_after_a_successful_frame() {
    thread_local! {
        static ACTIVE: RefCell<Option<Player>> = const { RefCell::new(None) };
        static PAUSES: Cell<usize> = const { Cell::new(0) };
    }
    let directory = Sandbox::new();
    let queue = jobs::bind();
    let db = Live::open(&directory.library(), false, 1 << 20).unwrap();
    let location = directory.0.join("movie.mp4");
    fs::write(&location, b"synthetic").unwrap();
    let path = location.to_str().unwrap();
    let files = Content {
        text: path,
        details: Details {
            files: vec![path.into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let older = Uuid::new_v4();
    let current = Uuid::new_v4();
    let id = files.save(&db, older.to_string(), 1.).unwrap();
    assert_eq!(files.save(&db, current.to_string(), 2.).unwrap(), id);
    let id = id.parse().unwrap();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    attach();
    show(&db, Section::Clipboard, id);
    let input = ActiveSource::freeze()
        .unwrap()
        .selection_job(None, None)
        .unwrap()()
    .unwrap();
    assert_eq!(input.single().unwrap().event(), Some(current));
    let view = app.tasks.open(&[input]).unwrap();
    let mut picks = view.picks();
    picks[0].representation = Some(Representation::Video);
    assert!(matches!(
        app.tasks.review_video(&picks, 0),
        Err(Error::Rejected(Status::Unavailable(Reason::Video)))
    ));
    app.tasks.connect(Devices {
        video: Some(|path, seconds, _| {
            assert_eq!(fs::read(path).unwrap(), b"synthetic");
            let mut png = std::io::Cursor::new(vec![]);
            image::RgbaImage::new(32, 16)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            Some((
                Decode {
                    width: 32.,
                    height: 16.,
                    cover: png.into_inner(),
                },
                seconds,
            ))
        }),
        clipboard_layout: crate::input::output::Layout::Mac,
        codes: None,
        copy_intent: || panic!("unexpected write"),
        write: |_, _, _| panic!("unexpected write"),
        recognize: |_, _, _| panic!("unexpected recognition"),
    });
    let review = || app.tasks.review_video(&picks, 0).unwrap();
    let selected = std::thread::spawn(review()).join().unwrap().unwrap();
    let lease = Lease::acquire(id).unwrap();
    let file = Job::preview(lease.clone(), true)
        .inspect(|_, _, _| {
            Some(Decode {
                width: 32.,
                height: 16.,
                cover: vec![],
            })
        })
        .unwrap()
        .file()
        .unwrap();
    let mut player = Player::new(lease);
    player.loaded(Ok(file)).unwrap();
    let item = selected.single().unwrap();
    assert_eq!(item.member(), Some(0));
    let other = app
        .tasks
        .reader()
        .unwrap()
        .select_member(item.reference(), Some(older), Some(0), None)
        .unwrap();
    assert!(
        player
            .handoff(
                other.single().unwrap(),
                Sample::default(),
                Rc::new(|| panic!())
            )
            .is_none()
    );
    ACTIVE.set(Some(player));
    app.tasks.install_player(|item| {
        ACTIVE.with_borrow(|player| {
            player.as_ref().unwrap().handoff(
                item,
                Sample {
                    seconds: 3.25,
                    muted: true,
                    looping: true,
                    playing: true,
                    ..Default::default()
                },
                Rc::new(|| PAUSES.set(PAUSES.get() + 1)),
            )
        })
    });
    REJECT.set(true);
    let subscription = action(&app, &selected, Builtin::Pin);
    pump(&queue);
    assert_eq!(
        subscription.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Failed
    );
    assert_eq!(PAUSES.get(), 0);
    app.tasks
        .install_player(|_| panic!("retry consulted a different player"));
    app.tasks.retry(app.tasks.pending()[0]).unwrap();
    pump(&queue);
    assert_eq!(
        subscription.snapshot().unwrap().deliveries[0].outcome,
        Outcome::Confirmed
    );
    assert_eq!(PAUSES.get(), 1);
    let [_, mounted] = OPENED.take().try_into().unwrap();
    let head = pins::movie(&mounted).unwrap().head();
    assert_eq!(head.seconds, 3.25);
    assert!(head.muted && head.looping);
    assert!(pins::remove(&mounted));
    let choice = app
        .tasks
        .menu(&selected)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::ExtractFrame))
        .unwrap();
    let frame = app
        .tasks
        .invoke(
            Uuid::new_v4(),
            &choice,
            [("seconds".into(), "1.25".into())].into(),
        )
        .unwrap();
    pump(&queue);
    let output = frame.snapshot().unwrap().ready.unwrap();
    let reference = output.single().unwrap().reference();
    db.read(|db, _| {
        assert_eq!(db.frame_seconds(reference)?, Some(1.25));
        assert_eq!(db.inputs(reference)?, [item.reference()]);
        Ok(())
    })
    .unwrap();
    let delayed = review();
    fs::rename(&location, directory.0.join("old.mp4")).unwrap();
    fs::write(&location, b"replacement").unwrap();
    assert!(delayed().is_err());
    ACTIVE.take();
}
