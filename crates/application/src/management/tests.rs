//! Drive the actual manager, including its async grant lifetime. No system
//! panels, timers, live catalog or external executor participate in these tests.
use super::*;
use andthen_storage::media::overview::{Availability, Overview, Volume as Entry};
use std::{
    future::{Future, poll_fn},
    pin::pin,
    task::{Context, Poll, Waker},
};

const SOURCE: &str = "11B2574A-161E-4A31-98BE-F04E234BB686";
const FILE: &str = "Images-0001.sqlite";

fn poll<T>(future: std::pin::Pin<&mut impl Future<Output = T>>) -> Poll<T> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

fn run(future: impl Future<Output = ()>) {
    assert_eq!(poll(pin!(future)), Poll::Ready(()));
}

struct EmptyArchive;
impl andthen_storage::archive::Adapter for EmptyArchive {
    fn available(&mut self, _: &str) -> bool {
        unreachable!()
    }
    fn seal(&mut self, _: &str) -> Result<(), i32> {
        unreachable!()
    }
    fn verify(&mut self, _: &str, _: &std::path::Path) -> Option<Result<(), i32>> {
        unreachable!()
    }
    fn report(&mut self, _: &str, _: andthen_storage::archive::Outcome) {
        unreachable!()
    }
}

struct Mock {
    calls: RefCell<Vec<Request>>,
    volume: RefCell<Entry>,
    approved: Cell<bool>,
    cancelled: Cell<bool>,
    folder: RefCell<String>,
    source: RefCell<String>,
    changed: Cell<(bool, bool)>,
    inspected: Cell<i64>,
    flush_error: Cell<bool>,
    pause: Cell<Option<&'static str>>,
    views: RefCell<Vec<Arc<View>>>,
}

impl Mock {
    fn setup() -> (Manager, Self) {
        let manager = Manager::default();
        let mock = Self {
            calls: RefCell::default(),
            volume: RefCell::new(Entry {
                id: SOURCE.into(),
                number: 1,
                path: format!("/live/{FILE}").into(),
                version: 2,
                checksum: "a".repeat(64),
                images: 3,
                bytes: 8192,
                reusable: 0,
                pending: 2,
                dates: String::new(),
                sealed: true,
                external: false,
                availability: Availability::Online,
            }),
            approved: Cell::new(true),
            cancelled: Cell::new(false),
            folder: RefCell::new("/drive".into()),
            source: RefCell::default(),
            changed: Cell::default(),
            inspected: Cell::new(2),
            flush_error: Cell::default(),
            pause: Cell::default(),
            views: RefCell::default(),
        };
        assert!(manager.visibility(true, true));
        run(manager.refresh(&mock, false));
        assert!(manager.snapshot().loaded);
        mock.take();
        (manager, mock)
    }
    fn take(&self) -> Vec<Request> {
        self.calls.take()
    }
    fn stage(&self, manager: &Manager) -> String {
        run(manager.dispatch(self, "storage.migrate", SOURCE, ""));
        let view = manager.snapshot();
        assert!(uuid::Uuid::parse_str(&view.transfer).is_ok());
        assert_eq!(view.moving, SOURCE);
        assert!(view.transfer_ready);
        assert!(!view.busy);
        view.transfer.clone()
    }
}

impl Services for Mock {
    async fn background<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> T {
        job()
    }
    fn publish(&self, view: Arc<View>) {
        self.views.borrow_mut().push(view);
    }
    async fn request(&self, request: Request) -> Reply {
        let mut reply = Reply::default();
        let step = match &request {
            Request::Simulate(StorageCommand::Inventory) => {
                reply.path = "/live".into();
                reply.bytes = 1 << 30;
                (reply.source_changed, reply.copy_changed) = self.changed.get();
                reply.reading = Some(Reading::Overview(Overview {
                    catalog: 1024,
                    records: 4,
                    pending: 0,
                    volumes: vec![self.volume.borrow().clone()],
                }));
                "inventory"
            }
            Request::Choose { folder, .. } | Request::Grant { folder, .. } => {
                reply.path = if *folder {
                    self.folder.borrow().clone()
                } else {
                    self.source.borrow().clone()
                };
                "choose"
            }
            Request::Confirm { .. } => {
                reply.approved = self.approved.get();
                reply.cancelled = self.cancelled.get();
                "confirm"
            }
            Request::Simulate(StorageCommand::StageCopy { .. }) => "stage",
            Request::Simulate(StorageCommand::InspectPurge { .. }) => {
                reply.reading = Some(Reading::Purge {
                    count: self.inspected.get(),
                    proof: "approved-ids".into(),
                });
                "inspect"
            }
            Request::Flush if self.flush_error.get() => {
                reply.error = "pin unavailable".into();
                "flush"
            }
            Request::Simulate(StorageCommand::Backup { name, full }) => {
                use andthen_storage::connection::{Connection, File, Mode};
                let root = std::path::PathBuf::from(&*self.folder.borrow());
                let dir = root.join(name);
                std::fs::create_dir(&dir).unwrap();
                Connection::open(&root.join("AndThen.sqlite"), File::Catalog, Mode::Read)
                    .unwrap()
                    .backup(&dir, *full, &mut EmptyArchive)
                    .unwrap();
                "backup"
            }
            Request::Simulate(StorageCommand::OpenRestored { .. })
            | Request::Simulate(StorageCommand::ReadRestored) => {
                let root = match &request {
                    Request::Simulate(StorageCommand::OpenRestored { name }) => {
                        std::path::PathBuf::from(&*self.folder.borrow()).join(name)
                    }
                    _ => std::path::PathBuf::from(&self.views.borrow().last().unwrap().restored),
                };
                let repo = andthen_storage::repository::Repository::open(&root).unwrap();
                reply.path = root.to_string_lossy().into_owned();
                reply.reading = Some(Reading::Restoration(
                    repo.catalog().restoration(&Default::default()).unwrap(),
                ));
                "opened"
            }
            _ => "other",
        };
        self.calls.borrow_mut().push(request);
        if self.pause.get() == Some(step) {
            self.pause.set(None);
            let mut first = true;
            poll_fn(|cx| {
                if std::mem::take(&mut first) {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        reply
    }
}

#[test]
fn migration_stages_first_and_removes_only_after_a_second_approval() {
    let (manager, mock) = Mock::setup();
    let token = mock.stage(&manager);
    assert!(matches!(&mock.take()[..],[
        Request::Choose{folder:true,..},Request::Confirm{destructive:false,..},
        Request::Simulate(StorageCommand::StageCopy{id,volume}),Request::Release,Request::Simulate(StorageCommand::Inventory)
    ] if id==&token && volume.id==SOURCE && volume.version==2));
    run(manager.dispatch(&mock, "storage.finish", SOURCE, ""));
    assert!(
        mock.take().is_empty(),
        "a volume id cannot replace the staged grant"
    );
    run(manager.dispatch(&mock, "storage.finish", &token, ""));
    assert!(matches!(&mock.take()[..],[
        Request::Confirm{destructive:true,detail,..},Request::Simulate(StorageCommand::Finish{id,volume}),Request::Release,
        Request::Changed,Request::Simulate(StorageCommand::Inventory)
    ] if id==&token && volume.id==SOURCE && detail.contains(FILE)));
    assert!(manager.snapshot().transfer.is_empty());
    assert!(manager.transfer.borrow().is_none());
}

#[test]
fn cancelling_removal_preserves_the_copy_and_keep_never_finishes() {
    let (manager, mock) = Mock::setup();
    let token = mock.stage(&manager);
    mock.take();
    mock.cancelled.set(true);
    run(manager.dispatch(&mock, "storage.finish", &token, ""));
    assert!(matches!(
        &mock.take()[..],
        [Request::Confirm { .. }, Request::Release]
    ));
    assert!(manager.snapshot().transfer_ready);
    run(manager.dispatch(&mock, "storage.keep", &token, ""));
    assert!(
        matches!(&mock.take()[..],[Request::Simulate(StorageCommand::Keep{id}),Request::Release,Request::Simulate(StorageCommand::Inventory)] if id==&token)
    );
    assert!(manager.snapshot().moving.is_empty());
}

#[test]
fn changed_source_or_copy_invalidates_finish_but_not_keep() {
    let (manager, mock) = Mock::setup();
    let token = mock.stage(&manager);
    let original = mock.volume.borrow().clone();
    for change in 0..8 {
        let mut entry = original.clone();
        mock.changed.set((false, false));
        match change {
            0 => entry.path = "/elsewhere/changed.sqlite".into(),
            1 => entry.version += 1,
            2 => entry.checksum = "b".repeat(64),
            3 => entry.availability = Availability::Missing,
            4 => mock.changed.set((true, false)),
            5 => entry.number += 1,
            6 => entry.pending += 1,
            _ => mock.changed.set((false, true)),
        }
        mock.volume.replace(entry);
        run(manager.refresh(&mock, false));
        assert!(!manager.snapshot().transfer_ready);
        mock.take();
        run(manager.dispatch(&mock, "storage.finish", &token, ""));
        assert!(mock.take().is_empty());
    }
    run(manager.dispatch(&mock, "storage.keep", &token, ""));
    assert!(matches!(
        mock.take().first(),
        Some(Request::Simulate(StorageCommand::Keep { .. }))
    ));
}

#[test]
fn stale_epoch_cannot_use_an_old_picker_or_confirmation() {
    for step in ["choose", "confirm"] {
        let (manager, mock) = Mock::setup();
        mock.pause.set(Some(step));
        let mut pending = pin!(manager.dispatch(&mock, "storage.migrate", SOURCE, ""));
        assert!(poll(pending.as_mut()).is_pending());
        assert!(manager.busy());
        manager.visibility(false, true);
        manager.visibility(true, true);
        assert!(poll(pending.as_mut()).is_ready());
        let calls = mock.take();
        assert!(matches!(calls.last(), Some(Request::Release)));
        assert!(
            !calls
                .iter()
                .any(|r| matches!(r, Request::Simulate(StorageCommand::StageCopy { .. })))
        );
        assert!(!manager.busy());
        assert!(manager.snapshot().transfer.is_empty());
    }
}

#[test]
fn capacity_uses_menu_values_only_and_converts_gibibytes() {
    let (manager, mock) = Mock::setup();
    for invalid in ["", "0", "3", "-1", "128", "01", " 8", "4294967296"] {
        run(manager.dispatch(&mock, "storage.capacity", "", invalid));
    }
    assert!(mock.take().is_empty());
    run(manager.dispatch(&mock, "storage.capacity", "", "64"));
    assert!(
        matches!(&mock.take()[..],[Request::Simulate(StorageCommand::Capacity{bytes}),Request::Release,Request::Simulate(StorageCommand::Inventory)]
        if *bytes==64_i64<<30)
    );
}

#[test]
fn empty_picker_missing_approval_and_stale_purge_counts_fail_closed() {
    let (manager, mock) = Mock::setup();
    mock.folder.borrow_mut().clear();
    run(manager.dispatch(&mock, "storage.migrate", SOURCE, ""));
    assert!(matches!(
        &mock.take()[..],
        [Request::Choose { .. }, Request::Release]
    ));
    for count in [0, 1, 3] {
        mock.inspected.set(count);
        run(manager.dispatch(&mock, "storage.purge", SOURCE, ""));
        assert!(matches!(
            &mock.take()[..],
            [
                Request::Simulate(StorageCommand::InspectPurge { .. }),
                Request::Release,
                Request::Simulate(StorageCommand::Inventory)
            ]
        ));
        assert!(!manager.snapshot().error.is_empty());
    }
    mock.inspected.set(2);
    mock.approved.set(false);
    run(manager.dispatch(&mock, "storage.purge", SOURCE, ""));
    assert!(matches!(
        &mock.take()[..],
        [
            Request::Simulate(StorageCommand::InspectPurge { .. }),
            Request::Confirm {
                destructive: true,
                ..
            },
            Request::Release
        ]
    ));
    mock.approved.set(true);
    run(manager.dispatch(&mock, "storage.purge", SOURCE, ""));
    assert!(
        matches!(&mock.take()[..],[Request::Simulate(StorageCommand::InspectPurge{..}),Request::Confirm{destructive:true,..},Request::Simulate(StorageCommand::Purge{volume,proof}),Request::Release,Request::Changed,Request::Simulate(StorageCommand::Inventory)] if volume.id==SOURCE && proof=="approved-ids")
    );
}

#[test]
fn full_backup_requires_online_images_and_a_successful_pin_flush() {
    let (manager, mock) = Mock::setup();
    mock.volume.borrow_mut().availability = Availability::Missing;
    run(manager.refresh(&mock, false));
    mock.take();
    run(manager.dispatch(&mock, "storage.full", "", ""));
    assert!(mock.take().is_empty());
    mock.volume.borrow_mut().availability = Availability::Online;
    run(manager.refresh(&mock, false));
    mock.take();
    mock.flush_error.set(true);
    run(manager.dispatch(&mock, "storage.full", "", ""));
    assert!(matches!(
        &mock.take()[..],
        [
            Request::Choose { .. },
            Request::Confirm { .. },
            Request::Flush,
            Request::Release,
            Request::Simulate(StorageCommand::Inventory)
        ]
    ));
    assert!(manager.snapshot().latest.is_empty());
    let root = std::env::temp_dir().join(format!("andthen-restore-{}", uuid::Uuid::new_v4()));
    let repo = andthen_storage::repository::Repository::open(&root).unwrap();
    *mock.folder.borrow_mut() = root.to_string_lossy().into_owned();
    mock.flush_error.set(false);
    run(manager.dispatch(&mock, "storage.full", "", ""));
    assert!(
        matches!(&mock.take()[..],[Request::Choose{..},Request::Confirm{detail,..},Request::Flush,
        Request::Simulate(StorageCommand::Backup{name,full:true}),Request::Release,Request::Changed,Request::Simulate(StorageCommand::Inventory)]
        if !name.is_empty() && detail.contains(name.as_str()) && manager.snapshot().latest.ends_with(name.as_str()))
    );
    assert!(manager.snapshot().error.is_empty());
    *mock.source.borrow_mut() = std::path::Path::new(&manager.snapshot().latest)
        .join("AndThen.sqlite")
        .to_string_lossy()
        .into_owned();
    mock.approved.set(false);
    run(manager.dispatch(&mock, "storage.restore", "", ""));
    assert!(
        !mock
            .take()
            .iter()
            .any(|r| matches!(r, Request::Simulate(StorageCommand::OpenRestored { .. })))
    );
    assert!(manager.snapshot().restored.is_empty());
    mock.approved.set(true);
    run(manager.dispatch(&mock, "storage.restore", "", ""));
    let calls = mock.take();
    assert_eq!(
        calls
            .iter()
            .filter(|r| matches!(r, Request::CheckRestoreGrants))
            .count(),
        2
    );
    assert!(
        calls
            .iter()
            .any(|r| matches!(r, Request::Simulate(StorageCommand::OpenRestored { .. })))
    );
    let view = manager.snapshot();
    assert!(view.error.is_empty(), "{}", view.error);
    assert!(
        std::path::Path::new(&view.restored)
            .join("AndThen.sqlite")
            .is_file()
    );
    drop(repo);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn busy_mutation_drains_previous_inventory_and_coalesces_refresh() {
    let (manager, mock) = Mock::setup();
    mock.pause.set(Some("inventory"));
    let mut read = pin!(manager.refresh(&mock, false));
    assert!(poll(read.as_mut()).is_pending());
    let mut write = pin!(manager.dispatch(&mock, "storage.capacity", "", "2"));
    assert!(poll(write.as_mut()).is_pending());
    assert!(manager.busy());
    run(manager.dispatch(&mock, "storage.rebuild", "", ""));
    assert!(!manager.include_restore.get());
    run(manager.refresh(&mock, true));
    assert!(manager.include_restore.get());
    assert_eq!(mock.calls.borrow().len(), 1);
    assert!(poll(read.as_mut()).is_ready());
    assert!(poll(write.as_mut()).is_ready());
    assert!(matches!(
        &mock.take()[..],
        [
            Request::Simulate(StorageCommand::Inventory),
            Request::Simulate(StorageCommand::Capacity { .. }),
            Request::Release,
            Request::Simulate(StorageCommand::Inventory)
        ]
    ));
    assert!(!manager.busy());
    assert!(!manager.include_restore.get());
    assert!(!mock.views.borrow().last().unwrap().refreshing);
}

#[test]
fn restored_view_rechecks_availability_without_rewriting_history_or_retargeting() {
    use andthen_storage::media::overview::Restoration;
    let (manager, adapter) = Mock::setup();
    let backup = "/restored";
    let read = |availability, version| {
        let mut volume = adapter.volume.borrow().clone();
        volume.version = version;
        volume.path = std::path::Path::new(backup).join(FILE);
        volume.availability = availability;
        volume.external = availability == Availability::Awaiting;
        Reply {
            reading: Some(Reading::Restoration(Restoration {
                volumes: vec![volume],
                offline: if availability == Availability::Online {
                    0
                } else {
                    2
                },
                unlocated: 1,
            })),
            path: backup.into(),
            ..Default::default()
        }
    };
    let original = manager
        .report(read(Availability::Awaiting, 1), backup, Some(false))
        .unwrap();
    assert_eq!(original.missing, 2);
    assert!(!original.warning.is_empty());
    let source = original.rows[0].source.clone();
    let result = original.rows[0].result.clone();
    manager.edit(|v| v.restore(original));
    let online = manager
        .report(read(Availability::Online, 2), backup, None)
        .unwrap();
    assert_eq!(online.missing, 0);
    assert_eq!(online.rows[0].source, source);
    assert_eq!(online.rows[0].result, result);
    assert_eq!(online.rows[0].volume.version, 2);
    assert!(online.rows[0].online);
    assert!(
        manager
            .report(read(Availability::Online, 2), "/another", None)
            .is_err()
    );
    adapter.volume.borrow_mut().id = "57833351-6893-4952-8A14-EDD53D53535F".to_owned();
    assert!(
        manager
            .report(read(Availability::Online, 2), backup, None)
            .is_err()
    );
}

#[test]
fn switch_requires_matching_restoration_and_explicit_consent_before_activation() {
    let (manager, adapter) = Mock::setup();
    manager.edit(|view| view.restored = "/new".into());
    run(manager.dispatch(&adapter, "storage.switch", "", "/old"));
    assert!(adapter.take().is_empty());
    adapter.approved.set(false);
    run(manager.dispatch(&adapter, "storage.switch", "", "/new"));
    assert!(
        !adapter
            .take()
            .iter()
            .any(|r| matches!(r, Request::Switch { .. }))
    );
    adapter.approved.set(true);
    run(manager.dispatch(&adapter, "storage.switch", "", "/new"));
    assert!(
        matches!(&adapter.take()[..], [Request::Confirm{..},Request::Release,Request::Switch{path}] if path=="/new")
    );
    assert!(!manager.busy());
}

#[test]
fn live_workspace_owns_mutations_and_restore_without_platform_database_access() {
    use andthen_storage::live::Live;
    let folder = std::env::temp_dir().join(format!("andthen-local-{}", uuid::Uuid::new_v4()));
    let root = folder.join("catalog");
    let live = Live::open(&root, false, 4 << 30).unwrap();
    let original = b"image fixture";
    let digest = live.put_image(original, 1000.).unwrap();
    let (_, mock) = Mock::setup();
    let app = crate::workspace::Application::new(live.clone());
    let manager = &app.management;
    manager.visibility(true, true);
    *mock.folder.borrow_mut() = folder.to_string_lossy().into_owned();
    run(manager.refresh(&mock, false));
    assert!(manager.snapshot().loaded, "{}", manager.snapshot().error);
    let id = manager.snapshot().volumes[0].id.clone();
    let dispatch = |op: &str, id: &str, value: &str| {
        run(manager.dispatch(&mock, op, id, value));
        let view = manager.snapshot();
        assert!(!view.busy && view.error.is_empty(), "{op}: {}", view.error);
        assert!(mock.take().iter().all(|r| matches!(
            r,
            Request::Choose { .. }
                | Request::Confirm { .. }
                | Request::Grant { .. }
                | Request::Flush
                | Request::Release
                | Request::CheckRestoreGrants
                | Request::Changed
                | Request::Show { .. }
        )));
    };
    dispatch("storage.recover", "", "");
    dispatch("storage.rebuild", "", "");
    dispatch("storage.capacity", "", "2");
    assert_eq!(live.target(), 2 << 30);
    dispatch("storage.full", "", "");
    let view = manager.snapshot();
    assert!(view.volumes[0].sealed);
    assert!(!view.latest.is_empty());
    *mock.source.borrow_mut() = std::path::Path::new(&view.latest)
        .join("AndThen.sqlite")
        .to_string_lossy()
        .into_owned();
    dispatch("storage.restore", "", "");
    let path = manager.snapshot().restored.clone();
    assert!(!path.is_empty());
    assert!(manager.restored_store(&path).is_some());
    assert!(manager.restored_store(&view.path).is_none());
    dispatch("storage.verify", &id, "");
    let archive = folder.join("external");
    std::fs::create_dir(&archive).unwrap();
    *mock.folder.borrow_mut() = archive.to_string_lossy().into_owned();
    dispatch("storage.migrate", &id, "");
    let ticket = manager.snapshot().transfer.clone();
    assert!(!ticket.is_empty());
    dispatch("storage.finish", &ticket, "");
    assert!(manager.snapshot().transfer.is_empty());
    assert!(!root.join(FILE).exists());
    assert_eq!(
        live.image(&digest).unwrap().as_deref(),
        Some(original.as_slice())
    );
    drop(app);
    drop(live);
    let restored = Live::open(std::path::Path::new(&path), true, 4 << 30).unwrap();
    assert_eq!(
        restored.image(&digest).unwrap().as_deref(),
        Some(original.as_slice())
    );
    drop(restored);
    std::fs::remove_dir_all(folder).unwrap();
}

pub(crate) fn restore_bound(manager: &Manager, folder: &std::path::Path) -> String {
    let (_, mock) = Mock::setup();
    manager.visibility(true, true);
    *mock.folder.borrow_mut() = folder.to_string_lossy().into_owned();
    run(manager.refresh(&mock, false));
    run(manager.dispatch(&mock, "storage.backup", "", ""));
    let backup = manager.snapshot();
    assert!(!backup.latest.is_empty(), "{}", backup.error);
    *mock.source.borrow_mut() = std::path::Path::new(&backup.latest)
        .join("AndThen.sqlite")
        .to_string_lossy()
        .into_owned();
    run(manager.dispatch(&mock, "storage.restore", "", ""));
    let view = manager.snapshot();
    assert!(!view.restored.is_empty(), "{}", view.error);
    view.restored.clone()
}

#[test]
fn storage_picker_decisions_do_not_supply_catalog_or_restore_authority() {
    for reply in [
        Reply::selected("/chosen".into()),
        Reply::decision(true),
        Reply::cancelled(),
        Reply::failure("failure"),
    ] {
        assert!(reply.reading.is_none() && reply.id.is_empty() && reply.issues.is_empty());
        assert_eq!((reply.bytes, reply.count), (0, 0));
    }
    let (_, port) = Mock::setup();
    let grants = Selections::new(true);
    let folder = std::env::temp_dir().join(format!("andthen-grant-{}", uuid::Uuid::new_v4()));
    let dest = folder.join("destination");
    let file = folder.join(FILE);
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(&file, b"original").unwrap();
    run(async {
        assert!(!grants.restore(&port).await.error.is_empty());
        assert!(
            grants
                .choose(&port, dest.clone(), true)
                .await
                .error
                .is_empty()
        );
        let selected = grants.choose(&port, file.clone(), false).await;
        assert!(selected.error.is_empty());
        assert!(
            grants
                .check(&port, false, selected.path)
                .await
                .error
                .is_empty()
        );
        assert!(
            !grants
                .check(&port, false, "unrelated".into())
                .await
                .error
                .is_empty()
        );
        assert!(grants.restore(&port).await.error.is_empty());
        std::fs::write(&file, b"new content").unwrap();
        assert!(!grants.restore(&port).await.error.is_empty());
        assert!(
            grants
                .choose(&port, file.clone(), false)
                .await
                .error
                .is_empty()
        );
        #[cfg(unix)]
        {
            std::fs::rename(&dest, folder.join("moved")).unwrap();
            std::fs::create_dir(&dest).unwrap();
            assert!(!grants.restore(&port).await.error.is_empty());
            let redirected = folder.join("redirect");
            std::os::unix::fs::symlink(&file, &redirected).unwrap();
            assert!(
                !grants
                    .choose(&port, redirected, false)
                    .await
                    .error
                    .is_empty()
            );
        }
        grants.clear();
        assert!(
            !grants
                .check(&port, true, String::new())
                .await
                .error
                .is_empty()
        );
    });
    std::fs::remove_dir_all(folder).unwrap();
}

mod recovery;
