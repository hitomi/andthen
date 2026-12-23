use super::*;
use crate::{
    content::Kind, content::Origin, content::Representation, content::Role, content::Selection,
    local::Library, operations::Builtin, operations::Definition, operations::OperationId,
    workspace::Application, workspace::jobs, workspace::tasks::State,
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
    let choice = app.tasks.action(id, &input).unwrap();
    let queue = jobs::bind();
    let run = app
        .tasks
        .invoke(Uuid::new_v4(), &choice, Default::default())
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

#[test]
fn legacy_source_import_can_only_be_discarded_after_reopen_and_confirmation() {
    interrupted_save(SourceSave::Import, true);
}

#[test]
fn interrupted_import_and_computed_images_survive_disconnection() {
    for case in [
        SourceSave::Selected,
        SourceSave::Transformed,
        SourceSave::Import,
    ] {
        interrupted_save(case, false);
        if case != SourceSave::Import {
            interrupted_save(case, true);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SourceSave {
    Import,
    Selected,
    Transformed,
}

fn interrupted_save(case: SourceSave, legacy: bool) {
    use crate::{input::incoming::Imported, workspace::tasks::Error};
    let root = std::env::temp_dir().join(format!("andthen-interrupted-import-{}", Uuid::new_v4()));
    let (_, mock) = Mock::setup();
    let (key, generation) = {
        let db = Live::open(&root, false, 4096).unwrap();
        let app = Application::new(db.clone());
        let source = app.authorize_import(Uuid::new_v4()).unwrap();
        let save = OperationId::Builtin(Builtin::SaveSelected);
        let image = picture(&app, 19);
        let pixels = image
            .single()
            .unwrap()
            .session_image()
            .unwrap()
            .pixels
            .clone();
        let protection =
            crate::input::archive::encode_seal(&[andthen_core::Rect::new(0.25, 0.125, 0.25, 0.25)])
                .unwrap();
        let incoming = if case == SourceSave::Selected {
            app.begin_import(&source, Uuid::new_v4())
        } else {
            app.begin_persistent_import(&source, Uuid::new_v4())
        }
        .unwrap();
        let cancel = incoming.cancellation();
        let read = || {
            Ok(Imported::Image {
                pixels,
                protection: Some(protection.into()),
            })
        };
        // Leave room for one original. The failed write is either the
        // import itself, an explicit save or a newly computed composite.
        let occupied = root.join("Images-0002.sqlite");
        if case != SourceSave::Transformed {
            assert!(matches!(
                dispatch(&app, picture(&app, 7), save),
                State::Complete(_)
            ));
        }
        fs::create_dir(&occupied).unwrap();
        let key = if case == SourceSave::Import {
            let Err(Error::ImportPending(key)) = incoming.read(read) else {
                panic!("expected the second volume to be blocked")
            };
            key
        } else {
            let input = incoming.read(read).unwrap().selection(&app).unwrap();
            assert!(app.tasks.owns(&input));
            let action = if case == SourceSave::Selected {
                save
            } else {
                OperationId::Native("grayscale")
            };
            assert!(matches!(
                dispatch(&app, input, action),
                State::PendingSave(_)
            ));
            let [key] = db.pending_publications().unwrap()[..] else {
                panic!("expected one staged image batch")
            };
            key
        };
        fs::remove_dir(occupied).unwrap();
        if case == SourceSave::Transformed {
            cancel.cancel();
        } else {
            source.revoke();
        }
        assert_eq!(db.pending_publications().unwrap(), [key]);
        assert_eq!(db.pending_batches().unwrap()[0].source_generation, None);
        if !legacy {
            let queue = jobs::bind();
            let ticket = app.tasks.pending()[0];
            let retry = app.tasks.retry(ticket).unwrap();
            jobs::drive(queue.try_recv().unwrap()).unwrap();
            jobs::shutdown();
            if let Some(retry) = retry {
                assert!(matches!(
                    retry.snapshot().unwrap().state,
                    State::Complete(_)
                ));
            }
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Committed));
            assert!(db.pending_publications().unwrap().is_empty());
            drop(app);
            drop(db);
            assert_eq!(counts(&open(&root).store()), [1, 1]);
            fs::remove_dir_all(root).unwrap();
            return;
        }
        db.simulate_legacy_batch(key).unwrap();
        assert_eq!(
            db.pending_batches().unwrap()[0].source_generation,
            Some(db.generation())
        );
        let manager = &app.management;
        manager.visibility(true, true);
        run(manager.refresh(&mock, false));
        run(manager.dispatch(&mock, "storage.recover", "", ""));
        assert!(manager.snapshot().saves.is_empty());
        assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
        assert_eq!(app.tasks.pending().len(), 1);
        (key, db.generation())
    };
    for attempt in 0..2 {
        let library = open(&root);
        let db = library.store();
        let app = Application::new(db.clone());
        let manager = &app.management;
        manager.visibility(true, true);
        run(manager.refresh(&mock, false));
        let id = key.to_string();
        let now = db.generation().to_string();
        let view = manager.snapshot();
        assert_eq!(view.saves.len(), 1);
        assert!(view.saves[0].expired_source && view.saves[0].key == key);
        assert!(app.tasks.pending().is_empty());
        assert_eq!(counts(&db), [1]);
        mock.take();
        run(manager.dispatch(&mock, "storage.authorize", &id, &now));
        run(manager.dispatch(&mock, "storage.discardSave", &id, &generation.to_string()));
        assert!(mock.take().is_empty());
        mock.approved.set(attempt == 1);
        run(manager.dispatch(&mock, "storage.discardSave", &id, &now));
        assert!(mock.take().iter().any(|request| matches!(request,
            Request::Confirm { detail, destructive: true, .. } if detail.contains(&id))));
        if attempt == 0 {
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Uncommitted));
            assert_eq!(db.pending_publications().unwrap(), [key]);
        } else {
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Retired));
            assert!(manager.snapshot().saves.is_empty());
            assert!(db.pending_publications().unwrap().is_empty());
        }
    }
    assert_eq!(counts(&open(&root).store()), [1]);
    fs::remove_dir_all(root).unwrap();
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
                    |items, cx| {
                        let image = items[0].image()?;
                        COMPUTED.fetch_add(1, Ordering::SeqCst);
                        Ok(vec![
                            image.crop(0, 0, 64, 64)?,
                            cx.text("cross-volume-label")?,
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
        fs::remove_dir(&third).unwrap();
        if matches!(stop, All | RevokeAll | Receipt) {
            // Cancel at the final catalog boundary after both media writes.
            let result = db.resume_publication(key, || stop != Receipt && third.is_file());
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
            let [save] = app.tasks.pending()[..] else {
                panic!("expected one pending save")
            };
            assert!(save.execution().is_some());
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
            assert_eq!(app.tasks.pending(), [save]);
            app.tasks.set_library_writable(true).unwrap();
            grant();
            assert_eq!(db.commit_fact(key), Ok(CommitFact::Committed));
            assert!(app.tasks.pending().is_empty());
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
            assert!(app.tasks.pending().is_empty());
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
