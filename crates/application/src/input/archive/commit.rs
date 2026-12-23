//! Commit receipts stay on the Rust side. The FIFO owns the database write;
//! only the UI thread may resolve a workspace or update a visible menu.
use super::*;
pub use crate::images::vision::Subject as Recognition;
use crate::{input::history::browser, workspace::DesktopWorkspace};
use std::sync::Arc;
pub enum Commit {
    Failed(i32),
    Saved {
        history: bool,
        scan: Result<Option<Recognition>>,
    },
}

pub(in crate::input) fn saved(
    live: &Live,
    owner: &str,
    image: Option<uuid::Uuid>,
    uses: Arc<[andthen_core::content::UseGrant]>,
) -> Commit {
    // Failure to load a scan must never report a successfully committed copy
    // as missing, or prevent the library and its focused timeline refreshing.
    let scan = if let Some(event) = image {
        super::index::pending(live, owner, event, uses)
    } else {
        Ok(None)
    };
    Commit::Saved {
        history: false,
        scan,
    }
}

pub(super) fn submit(
    monitor: &crate::input::monitor::Monitor,
    live: Arc<Live>,
    work: impl FnOnce(&Live) -> Result<Commit> + Send + 'static,
) {
    let (tx, rx) = async_channel::bounded(1);
    let origin = Arc::downgrade(&live);
    monitor.journal.submit(move || {
        let _ = tx.try_send(work(&live).unwrap_or_else(Commit::Failed));
    });
    crate::workspace::jobs::task(async move {
        let Ok(mut notice) = rx.recv().await else {
            return Ok(());
        };
        let Some(app) = DesktopWorkspace::application() else {
            return Ok(());
        };
        let Some(db) = app
            .store()
            .filter(|db| std::ptr::eq(Arc::as_ptr(db), origin.as_ptr()))
        else {
            return Ok(());
        };
        if let Commit::Saved { history, .. } = &mut notice {
            *history = browser::committed(&db);
            app.library.notify_commit();
        } else if !app.tasks.history.pending().is_empty() {
            app.library.notify_commit();
        }
        if let Some(callback) = app.clipboard(0).committed.get() {
            callback(notice);
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::archive::tests::setup;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    thread_local! {
        static LAST:RefCell<Option<Commit>>=const{RefCell::new(None)};
        static REFRESH:Cell<u32>=const{Cell::new(0)};
    }

    #[test]
    fn only_committed_current_writes_refresh_the_library_and_offer_ocr() {
        let (_root, db) = setup();
        let workspace = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        app.library
            .observe_changes(|| REFRESH.set(REFRESH.get() + 1), || {});
        let monitor = app.clipboard(0);
        monitor.on_commit(Some(|commit| {
            LAST.replace(Some(commit));
        }));
        let jobs = crate::workspace::jobs::bind();
        let dispatch = || {
            crate::workspace::jobs::runtime()
                .unwrap()
                .block_on(jobs.try_recv().unwrap())
                .unwrap()
        };

        submit(&monitor, db.clone(), |_| Err(-50));
        dispatch();
        assert_eq!(REFRESH.get(), 0);
        assert!(matches!(LAST.take(), Some(Commit::Failed(-50))));

        let publish = |db: &Live| {
            let content = Content {
                image: Some(b"image"),
                ..Default::default()
            };
            let event = uuid::Uuid::new_v4();
            let owner = content.save(db, event.to_string().to_ascii_uppercase(), now())?;
            Ok(saved(db, &owner, Some(event), Arc::default()))
        };
        submit(&monitor, db.clone(), publish);
        dispatch();
        assert_eq!(REFRESH.get(), 1);
        let Some(Commit::Saved {
            history: false,
            scan: Ok(Some(job)),
        }) = LAST.take()
        else {
            panic!("image target missing")
        };
        assert!(!job.digest.is_empty());

        // A stale receipt cannot start recognition in a different workspace.
        submit(&monitor, db.clone(), publish);
        drop(workspace);
        let (_next_root, next) = setup();
        let _replacement = DesktopWorkspace::isolated(next);
        assert!(!Rc::ptr_eq(&app, &DesktopWorkspace::application().unwrap()));
        dispatch();

        assert_eq!(REFRESH.get(), 1);
        assert!(LAST.take().is_none());
        crate::workspace::jobs::shutdown();
    }
}
