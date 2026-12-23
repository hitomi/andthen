//! The platform adapter owns accessibility targets and needs to know whether a
//! key should pass through to the field editor. It only borrows descriptors
//! for an explicit native operation. All visual state stays on the UI thread.
use super::*;
use std::cell::RefCell;
thread_local! {
    static ACTIVE:RefCell<Option<Browser>>=const{RefCell::new(None)};
}

fn replace(next: Browser) {
    ACTIVE.replace(Some(next));
}
pub fn current() -> Option<Projection> {
    ACTIVE.with_borrow(|b| b.as_ref().map(Browser::project))
}
pub fn command(op: &str, id: &str, value: &str) -> Option<Effect> {
    ACTIVE.with_borrow_mut(|b| b.as_mut().map(|b| b.perform(op, id, value)))
}
pub(in crate::input) fn key(mut event: andthen_core::input::Event) -> andthen_core::input::Route {
    use andthen_core::input::{Route, andthen_input_route};
    ACTIVE.with_borrow_mut(|slot| {
        let Some(b) = slot.as_mut().filter(|b| b.mode == event.mode) else {
            return Route::Pass;
        };
        event.removing = b.removing;
        event.queued = b.book.selection().is_some();
        event.searching = b.searching;
        event.has_query = !b.query.is_empty();
        let route = andthen_input_route(event);
        let result = match route {
            Route::ClearQueue => {
                b.multiple(false);
                Ok(())
            }
            Route::EndSearch => {
                b.searching = false;
                b.query.clear();
                b.serial = b.serial.wrapping_add(1);
                b.reset_results()
            }
            Route::FocusSearch => {
                b.perform("focus", "", "");
                Ok(())
            }
            Route::Next | Route::Previous => b.step(if route == Route::Previous { -1 } else { 1 }),
            _ => return route,
        };
        b.issue = result.err().unwrap_or_default();
        route
    })
}

/// A new copy updates history in place. Quick-paste order and an open
/// deletion proof stay frozen until the user leaves that interaction.
pub(in crate::input) fn committed(live: &Arc<Live>) -> bool {
    ACTIVE.with_borrow_mut(|slot| {
        let Some(b) = slot.as_mut().filter(|b| b.mode == HISTORY && !b.removing) else {
            return false;
        };
        if !CatalogSession::resolve(b.session).is_some_and(|db| Arc::ptr_eq(&db, live)) {
            return false;
        }
        let _ = b.refresh(true); // refresh stores an error in the visible projection
        true
    })
}
pub(in crate::input) fn bind<T>(
    session: u64,
    f: impl FnOnce(&History, &str, &str) -> Result<T>,
) -> Result<T> {
    ACTIVE.with_borrow(|b| {
        let b = b
            .as_ref()
            .filter(|b| b.session == session && b.mode == HISTORY)
            .ok_or(MISSING)?;
        f(&b.book, &b.query, &b.category)
    })
}

pub(in crate::input) fn focused() -> Option<Id> {
    ACTIVE.with_borrow(|slot| slot.as_ref()?.active().map(|e| e.id))
}

/// Library links always start from a clean browser and never inherit a
/// quick menu's query, queued entries or paste target. Preserve the menu
/// projection only when explicitly expanding that same menu.
pub(in crate::input) fn history(
    session: u64,
    focus: Option<Id>,
    event: Option<Id>,
    pending: bool,
    preserve: bool,
) -> Option<(Uuid, u64)> {
    ACTIVE.with_borrow_mut(|slot| {
        let b = slot.get_or_insert_with(|| Browser::new(session));
        if b.session != session || !preserve {
            *b = Browser::new(session);
        }
        if let Err(e) = b.history(focus, event, pending, preserve) {
            b.issue = e;
            return None;
        }
        b.focus.waiting.then_some((b.owner, b.focus.ticket))
    })
}
pub(in crate::input) fn settle(owner: Uuid, ticket: u64) -> bool {
    ACTIVE.with_borrow_mut(|slot| {
        let Some(b) = slot.as_mut().filter(|b| {
            b.owner == owner && b.mode == HISTORY && b.focus.waiting && b.focus.ticket == ticket
        }) else {
            return false;
        };
        if b.refresh(true).is_ok() && b.focus.waiting && b.settle(SETTLED) == Action::Missing {
            b.issue = -605;
        }
        true
    })
}

pub(in crate::input) fn quick(cycle: bool) -> Result<usize> {
    let session = crate::workspace::DesktopWorkspace::worker_token().ok_or(MISSING)?;
    let mut browser = Browser::new(session);
    browser.menu(cycle)?;
    let count = browser.cards.len();
    replace(browser);
    Ok(count)
}
pub(in crate::input) fn active() -> Option<(u64, Entry)> {
    ACTIVE.with_borrow(|slot| {
        let b = slot.as_ref()?;
        Some((b.detail()?.token, b.active()?))
    })
}
pub(in crate::input) fn queued() -> bool {
    ACTIVE.with_borrow(|slot| slot.as_ref().is_some_and(|b| b.book.selection().is_some()))
}
pub(in crate::input) fn count() -> usize {
    ACTIVE.with_borrow(|slot| slot.as_ref().map_or(0, |b| b.cards.len()))
}
pub(in crate::input) fn close() {
    ACTIVE.take();
}
pub(in crate::input) fn step() -> Result<()> {
    ACTIVE.with_borrow_mut(|slot| slot.as_mut().ok_or(MISSING)?.step(1))
}
pub(in crate::input) fn reviewing(state: bool) {
    ACTIVE.with_borrow_mut(|slot| {
        if let Some(b) = slot.as_mut() {
            b.removing = state;
        }
    });
}
pub(in crate::input) fn reload(clear: bool) -> Result<bool> {
    ACTIVE.with_borrow_mut(|slot| {
        let b = slot.as_mut().ok_or(MISSING)?;
        if clear {
            b.multiple(false);
        }
        b.reload(&[])
    })
}

pub(in crate::input) fn image_token(key: &str) -> Option<u64> {
    ACTIVE.with_borrow(|slot| {
        let b = slot.as_ref()?;
        if b.removing || b.preview_key().as_deref() != Some(key) {
            return None;
        }
        Some(b.detail()?.token)
    })
}

pub(in crate::input) fn freeze(
    state: andthen_core::input::clipboard::control::Delivery,
    expected: Entry,
    retry: bool,
) -> Option<(Entry, Option<std::rc::Rc<crate::input::paste::Session>>)> {
    use andthen_core::input::clipboard::{control::authorize_paste, transfer::andthen_retry_plain};
    let session = crate::workspace::DesktopWorkspace::worker_token()?;
    ACTIVE.with_borrow(|slot| {
        let b = slot
            .as_ref()
            .filter(|b| b.session == session && b.mode == state.mode && !b.removing)?;
        if state.queued != b.book.selection().is_some() {
            return None;
        }
        let current = b.active()?;
        if retry {
            let frame = ClipboardFrame::get(b.detail()?.token)?;
            if !expected.plain
                || !andthen_retry_plain(
                    state,
                    Entry {
                        plain: false,
                        ..expected
                    },
                    current,
                    frame.image.is_none() && frame.files.is_empty(),
                )
            {
                return None;
            }
            return Some((expected, None));
        }
        let live = b.book.selection().unwrap_or(std::slice::from_ref(&current));
        let queued = state.queued;
        let requested = if queued {
            live
        } else {
            std::slice::from_ref(&expected)
        };
        if !authorize_paste(state, requested, live) {
            return None;
        }
        let first = *requested.first()?;
        let queue = if queued {
            Some(crate::input::paste::Session::freeze(requested)?)
        } else {
            None
        };
        Some((first, queue))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{input::archive::Content, workspace::DesktopWorkspace};
    use andthen_core::input::clipboard::control::Delivery;
    fn state(mode: i32, queued: bool) -> Delivery {
        Delivery {
            mode,
            queued,
            busy: false,
            deleting: false,
            has_target: true,
        }
    }

    #[test]
    fn background_history_refresh_keeps_the_current_page_but_retry_and_changed_events_replace_it() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let db = Live::open(&root, false, 4096).unwrap();
        let desktop = DesktopWorkspace::isolated(db.clone());
        let session = DesktopWorkspace::worker_token().unwrap();
        let item = Content {
            text: "same",
            ..Default::default()
        };
        let id = Uuid::parse_str(&item.publish(&db).unwrap())
            .unwrap()
            .into_bytes();
        let mut browser = Browser::new(session);
        browser.history(Some(id), None, false, false).unwrap();
        for _ in 0..load::EVENT_PAGE {
            item.publish(&db).unwrap();
        }
        browser.refresh(true).unwrap();
        let key = browser.preview_key().unwrap();
        browser.perform("olderEvents", &key, "");
        let frame = browser.detail().unwrap().token;
        assert_eq!(
            ClipboardFrame::get(frame).unwrap().event_offset,
            load::EVENT_PAGE
        );
        Content {
            text: "unrelated",
            ..Default::default()
        }
        .publish(&db)
        .unwrap();
        browser.refresh(true).unwrap();
        assert_eq!(browser.detail().unwrap().token, frame);
        assert!(ClipboardFrame::is_current(frame));
        assert_eq!(browser.perform("retryImage", &key, ""), Effect::Ignore);
        let key = browser.preview_key().unwrap();
        assert_eq!(browser.perform("retryImage", &key, ""), Effect::Refresh);
        assert!(!ClipboardFrame::is_current(frame));
        let frame = browser.detail().unwrap().token;
        item.publish(&db).unwrap();
        browser.refresh(true).unwrap();
        assert_ne!(browser.detail().unwrap().token, frame);
        assert!(!ClipboardFrame::is_current(frame));
        drop((browser, desktop, db));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn freeze_retains_actual_queue_and_rejects_stale_plain_retry_or_overlapping_delivery() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let db = Live::open(&root, false, 4096).unwrap();
        let desktop = DesktopWorkspace::isolated(db.clone());
        let session = DesktopWorkspace::worker_token().unwrap();
        let item = Content {
            text: "这条",
            rich: Some(b"original"),
            ..Default::default()
        };
        let owner = item.publish(&db).unwrap();
        let id = Uuid::parse_str(&owner).unwrap().into_bytes();
        let mut browser = Browser::new(session);
        browser.menu(false).unwrap();
        let selected = browser.active().unwrap();
        let plain = Entry {
            plain: true,
            ..selected
        };
        replace(browser);
        let wrong = Entry {
            event: [7; 16],
            ..plain
        };
        assert!(freeze(state(QUICK, false), wrong, true).is_none());
        assert!(freeze(state(QUICK, false), plain, false).is_none());
        let (pick, plan) = freeze(state(QUICK, false), plain, true).unwrap();
        assert_eq!(pick, plain);
        assert!(plan.is_none());
        assert!(
            DesktopWorkspace::application()
                .unwrap()
                .paste
                .borrow()
                .upgrade()
                .is_none()
        );
        let mut busy = state(QUICK, false);
        busy.busy = true;
        assert!(freeze(busy, selected, false).is_none());
        let mut browser = Browser::new(session);
        browser.history(Some(id), None, false, false).unwrap();
        let key = browser.project().active.unwrap().key;
        browser.perform("pick", &key, "toggle");
        browser.perform("pick", &key, "toggle");
        replace(browser);
        assert!(freeze(state(HISTORY, false), selected, false).is_none());
        let plan = freeze(state(HISTORY, true), Entry::default(), false);
        let (first, plan) = plan.unwrap();
        let plan = plan.unwrap();
        assert_eq!(plan.current(), Some(first));
        assert!(freeze(state(HISTORY, true), Entry::default(), false).is_none());
        close();
        assert!(plan.affected(&[id].into_iter().collect(), false));
        drop((plan, desktop, db));
        std::fs::remove_dir_all(root).unwrap();
    }
}
