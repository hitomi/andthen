//! Invalidate mounted quick panels immediately after a committed deletion.
//! No clipboard list, note text or source identity is returned to the host.
use super::*;
use andthen_application::removal::Removed;
use std::cell::RefCell;

thread_local! {
    static LIVE: RefCell<HashMap<u64,WeakEntity<Quick>>> = RefCell::default();
}

pub(super) fn observe(token: u64, cx: &mut Context<Quick>) {
    LIVE.with_borrow_mut(|views| views.insert(token, cx.weak_entity()));
    cx.on_release(move |_, _| {
        LIVE.with_borrow_mut(|views| views.remove(&token));
    })
    .detach();
}

pub(crate) fn removed(items: &Removed, cx: &mut App) {
    let affected = |frame| items.includes_frame(frame);
    let views = LIVE.with_borrow(|views| {
        views
            .values()
            .filter_map(WeakEntity::upgrade)
            .collect::<Vec<_>>()
    });
    for view in views {
        view.update(cx, |panel, cx| {
            let state = &mut panel.data;
            if state.mode == "progress" {
                if state.caption.is_some_and(affected) {
                    state.caption = None;
                    state.next = "skip".into();
                    state.text = tr(
                        "此项已删除或变更，已暂停",
                        "This item changed or was deleted. Queue paused.",
                    )
                    .into();
                    state.status.clear();
                    state.access = false;
                    cx.notify();
                }
                return;
            }
            let stale = state
                .preview
                .as_ref()
                .and_then(|p| p.frame)
                .is_some_and(affected)
                || state.rows.iter().any(|r| r.frame.is_some_and(affected))
                || state
                    .queue
                    .iter()
                    .flatten()
                    .any(|r| r.frame.is_some_and(affected));
            if stale {
                // Invalidate keyboard and pointer delivery together. A native
                // confirmation, if any, must be cancelled before dismissing.
                if let Some(removal) = &state.deletion {
                    send(panel.token, "cancel", &removal.id, "");
                }
                send(panel.token, "close", "", "");
            }
        });
    }
}
