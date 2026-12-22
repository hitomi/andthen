use super::*;
use crate::{
    content::Kind, content::Origin, content::Representation, content::Role, content::Selection,
    local::Library, operations::Builtin, operations::Capabilities, operations::Definition,
    operations::Operand, operations::OperationId, operations::Product, workspace::Application,
    workspace::jobs, workspace::tasks::State,
};
use andthen_storage::{archive::Snapshot, content::CommitFact, live::Live};
use std::{
    fs,
    io::Cursor,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use uuid::Uuid;

static COMPUTED: AtomicUsize = AtomicUsize::new(0);

fn picture(app: &Application, seed: u32) -> Selection {
    let mut state = seed;
    let image = image::RgbaImage::from_fn(128, 64, |_, _| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let [_, r, g, b] = state.to_le_bytes();
        image::Rgba([r, g, b, 255])
    });
    let mut png = Cursor::new(vec![]);
    image.write_to(&mut png, image::ImageFormat::Png).unwrap();
    app.tasks
        .reader()
        .unwrap()
        .temporary_image(png.into_inner().into(), None, Origin::Import)
        .unwrap()
}

fn dispatch(app: &Application, input: Selection, id: OperationId) -> State {
    let caps = Capabilities {
        library: true,
        ..Default::default()
    };
    let tasks = &app.tasks;
    let choice = tasks
        .available(&input, &caps)
        .into_iter()
        .find(|c| c.offer.id == id)
        .unwrap();
    let queue = jobs::bind();
    let run = tasks
        .dispatch(Uuid::new_v4(), &choice, input, Default::default(), &caps)
        .unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    jobs::shutdown();
    run.snapshot().unwrap().state
}

fn counts(db: &Live) -> Vec<i64> {
    let view = db.snapshot(|c, r| c.overview(r)).unwrap();
    view.volumes.into_iter().map(|v| v.images).collect()
}

fn open(root: &Path) -> Library {
    Library::from_store(Live::open(root, true, 4096).unwrap()).unwrap()
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Stop {
    Partial,
    All,
    Receipt,
    RevokePartial,
    RevokeAll,
    MissingProof,
    FailedRevoke,
    Active,
}
use Stop::*;

fn scenario(stop: Stop) {
    let folder = std::env::temp_dir().join(format!("andthen-cross-volume-{}", Uuid::new_v4()));
    let root = folder.join("original");
    let backup = folder.join("snapshot");
    let replica = folder.join("copy");
    let blocked = matches!(
        stop,
        RevokePartial | RevokeAll | MissingProof | FailedRevoke
    );
    let old = COMPUTED.load(Ordering::SeqCst);
    let (key, sibling, source, generation) = {
        let db = Live::open(&root, false, 4096).unwrap();
        let app = Application::new(db.clone());
        let save = OperationId::Builtin(Builtin::SaveSelected);
        let State::Complete(result) = dispatch(&app, picture(&app, 7), save) else {
            panic!("source save failed")
        };
        let source = result.items()[0].reference();
        assert_eq!(counts(&db), [1]);
        app.tasks
            .register_transform(
                Definition::ordered(
                    "crop-pair",
                    1,
                    ("双裁剪", "Crop pair"),
                    &[(Role::Primary, Representation::RenderedImage)],
                    &[Kind::Image, Kind::Text, Kind::Image],
                    |items| {
                        let [Operand::RenderedImage(image)] = items else {
                            panic!()
                        };
                        COMPUTED.fetch_add(1, Ordering::SeqCst);
                        Ok(vec![
                            image.crop(0, 0, 64, 64)?,
                            Product::Text("cross-volume-label".into()),
                            image.crop(64, 0, 64, 64)?,
                        ])
                    },
                )
                .unwrap(),
            )
            .unwrap();
        // The first crop gets the second volume. No other writer may
        // overwrite the occupied path for the third.
        let third = root.join("Images-0003.sqlite");
        fs::create_dir(&third).unwrap();
        let state = dispatch(
            &app,
            result.select(&[0]).unwrap(),
            OperationId::Native("crop-pair"),
        );
        assert!(matches!(state, State::PendingSave(_)));
        let [key] = db.pending_publications().unwrap()[..] else {
            panic!("missing staged batch")
        };
        assert_eq!(counts(&db), [1, 1]);
        assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
        assert!(db.read(|c, _| c.outputs(source)).unwrap().is_empty());
        let sibling = if blocked {
            assert!(matches!(
                dispatch(&app, picture(&app, 11), save),
                State::PendingSave(_)
            ));
            Some(
                db.pending_publications()
                    .unwrap()
                    .into_iter()
                    .find(|id| *id != key)
                    .unwrap(),
            )
        } else {
            None
        };
        fs::remove_dir(third).unwrap();
        if matches!(stop, All | RevokeAll | Receipt) {
            // Cancel at the final catalog boundary after both media writes.
            let checks = Cell::new(0);
            let result = db.resume_publication(key, || {
                let step = checks.get();
                checks.set(step + 1);
                step == 3 && stop != Receipt
            });
            if stop == Receipt {
                // Drop the durable receipt without notifying the workspace.
                drop(result.unwrap());
                assert_eq!(db.commit_fact(key), Ok(CommitFact::Committed));
            } else {
                assert_eq!(result.err(), Some(andthen_storage::CANCELLED));
                assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
                assert!(db.read(|c, _| c.outputs(source)).unwrap().is_empty());
            }
            assert_eq!(counts(&db), [1, 1, 1]);
        }
        if stop == Active {
            assert_eq!(app.tasks.pending_saves().len(), 1);
            app.tasks.set_library_writable(false).unwrap();
            let (_, mock) = Mock::setup();
            let manager = &app.management;
            manager.visibility(true, true);
            run(manager.refresh(&mock, false));
            let grant = || {
                run(manager.dispatch(
                    &mock,
                    "storage.authorize",
                    &key.to_string(),
                    &db.generation().to_string(),
                ))
            };
            grant();
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
            assert_eq!(app.tasks.pending_saves().len(), 1);
            app.tasks.set_library_writable(true).unwrap();
            grant();
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Committed));
            assert!(app.tasks.pending_saves().is_empty());
        }
        if blocked {
            db.backup(&backup, false).unwrap();
            if stop == MissingProof {
                fs::remove_file(root.join(".andthen-write-authority")).unwrap()
            } else {
                if stop == FailedRevoke {
                    fs::create_dir(root.join(".andthen-write-authority-2")).unwrap();
                    assert!(app.tasks.set_library_writable(false).is_err());
                    assert!(!app.tasks.history_access().valid());
                } else {
                    app.tasks.set_library_writable(false).unwrap();
                }
                app.tasks.set_library_writable(true).unwrap();
            }
        }
        (key, sibling, source, db.generation())
    };
    let (_, mock) = Mock::setup();
    if blocked {
        let moved = folder.join("original-moved");
        fs::rename(&root, &moved).unwrap();
        Snapshot::inspect(&backup.join("AndThen.sqlite"))
            .unwrap()
            .restore(&root)
            .unwrap();
        for pass in 0..2 {
            let copy = open(&root);
            let db = copy.store();
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Retired));
            assert!(db.pending_publications().unwrap().is_empty());
            assert!(db.inherited_publications().unwrap().contains(&key));
            let app = Application::new(db.clone());
            let manager = &app.management;
            manager.visibility(true, true);
            run(manager.refresh(&mock, false));
            assert!(manager.snapshot().saves.is_empty());
            mock.take();
            run(manager.dispatch(
                &mock,
                "storage.authorize",
                &key.to_string(),
                &db.generation().to_string(),
            ));
            assert!(mock.take().is_empty());
            assert!(db.receipt(key).unwrap().is_none());
            assert!(app.tasks.pending_saves().is_empty());
            if pass == 0 {
                let note = app.tasks.temporary("replica-only", Origin::Selection);
                assert!(matches!(
                    dispatch(&app, note, OperationId::Builtin(Builtin::SaveNote)),
                    State::Complete(_)
                ));
            }
            let query = andthen_storage::content::Query {
                text: "replica-only",
                ..Default::default()
            };
            assert_eq!(
                app.tasks
                    .reader()
                    .unwrap()
                    .search(&query, 10, 0)
                    .unwrap()
                    .total,
                1
            );
        }
        fs::rename(&root, &replica).unwrap();
        fs::rename(&moved, &root).unwrap();
    }
    let second = root.join("Images-0002.sqlite");
    let offline = folder.join("detached");
    fs::rename(&second, &offline).unwrap();
    {
        let disconnected = open(&root);
        let db = disconnected.store();
        if !matches!(stop, Receipt | Active) {
            assert!(
                disconnected
                    .publication_issues()
                    .iter()
                    .any(|(id, _)| *id == key)
            );
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
            assert!(db.read(|c, _| c.outputs(source)).unwrap().is_empty());
        }
    }
    fs::rename(offline, second).unwrap();
    if let Some(sibling) = sibling {
        for _ in 0..2 {
            let library = open(&root);
            assert!(library.publication_issues().contains(&(key, -12)));
            let db = library.store();
            assert_eq!(counts(&db), vec![1; if stop == RevokeAll { 3 } else { 2 }]);
        }
        let library = open(&root);
        let db = library.store();
        let app = Application::new(db.clone());
        let manager = &app.management;
        manager.visibility(true, true);
        run(manager.refresh(&mock, false));
        let id = key.to_string();
        let generation_now = db.generation().to_string();
        assert_eq!(manager.snapshot().saves.len(), 2);
        run(manager.dispatch(&mock, "storage.recover", "", ""));
        assert!(manager.snapshot().issues.iter().any(|s| s.contains(&id)));
        mock.take();
        run(manager.dispatch(&mock, "storage.authorize", &id, &generation.to_string()));
        assert!(mock.take().is_empty());
        mock.approved.set(false);
        run(manager.dispatch(&mock, "storage.authorize", &id, &generation_now));
        assert!(
            mock.take()
                .iter()
                .any(|r| matches!(r,Request::Confirm{detail,..} if detail.contains(&id)))
        );
        assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
        mock.approved.set(true);
        mock.pause.set(Some("confirm"));
        let mut delayed = pin!(manager.dispatch(&mock, "storage.authorize", &id, &generation_now));
        assert_eq!(poll(delayed.as_mut()), Poll::Pending);
        if !matches!(stop, MissingProof | FailedRevoke) {
            app.tasks.set_library_writable(false).unwrap();
            app.tasks.set_library_writable(true).unwrap();
        } else {
            manager.visibility(false, true);
            manager.visibility(true, true);
        }
        assert_eq!(poll(delayed.as_mut()), Poll::Ready(()));
        assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
        run(manager.dispatch(&mock, "storage.authorize", &id, &generation_now));
        assert!(
            manager.snapshot().error.is_empty(),
            "{}",
            manager.snapshot().error
        );
        assert_eq!(db.pending_publications().unwrap(), [sibling]);
        assert_eq!(db.commit_fact(key), Ok(CommitFact::Committed));
        assert_eq!(db.commit_fact(sibling), Ok(CommitFact::Uncommitted));
    }
    let mut observed = None;
    for _ in 0..2 {
        let library = open(&root);
        let db = library.store();
        assert_eq!(counts(&db), [1, 1, 1]);
        assert_eq!(
            db.pending_publications().unwrap(),
            sibling.into_iter().collect::<Vec<_>>()
        );
        let receipt = db.receipt(key).unwrap().unwrap();
        assert_eq!(receipt.outputs().len(), 3);
        assert_eq!(
            db.read(|c, _| c.outputs(source)).unwrap(),
            receipt.outputs()
        );
        let app = Application::new(db.clone());
        let reader = app.tasks.reader().unwrap();
        let selected = |pos: usize| reader.select(receipt.outputs()[pos], None, None).unwrap();
        assert_eq!(
            selected(1).single().unwrap().text(),
            Some("cross-volume-label")
        );
        assert_ne!(
            reader.rendered(&selected(0)).unwrap().pixels,
            reader.rendered(&selected(2)).unwrap().pixels
        );
        assert_eq!(reader.search(&Default::default(), 10, 0).unwrap().total, 4);
        let query = andthen_storage::content::Query {
            text: "cross-volume-label",
            ..Default::default()
        };
        assert_eq!(reader.search(&query, 10, 0).unwrap().total, 1);
        let independent = andthen_storage::content::Query {
            text: "replica-only",
            ..Default::default()
        };
        assert_eq!(reader.search(&independent, 10, 0).unwrap().total, 0);
        assert_eq!(
            observed.get_or_insert_with(|| receipt.outputs().to_vec()),
            receipt.outputs()
        );
    }
    assert_eq!(COMPUTED.load(Ordering::SeqCst), old + 1);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn recovery_lists_blocked_batches_and_resumes_only_the_authorized_key() {
    for stop in [
        Partial,
        All,
        Receipt,
        RevokePartial,
        RevokeAll,
        MissingProof,
        FailedRevoke,
        Active,
    ] {
        scenario(stop);
    }
}
