//! The workspace owns the documents. A GPUI window is a temporary owner of
//! one document. Replacing a tip never replaces a worker ticket or the draft.
use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
pub struct Window {
    pub token: u64,
    pub owner: u64,
    pub expanded: bool,
    pub expansion_failed: bool,
    pub height: f64,
}

#[derive(Clone, Copy)]
pub struct Host {
    pub reserve: fn() -> u64,
    pub english: fn() -> bool,
    pub invalidate: Option<fn()>,
    pub present: fn(Window) -> bool,
    pub refresh: fn(Window),
    pub close: fn(u64),
}
thread_local! {
    static HOST: Cell<Option<Host>> = const { Cell::new(None) };
    static QUITTING: Cell<bool> = const { Cell::new(false) };
}

pub fn attach(host: Host) {
    HOST.set(Some(host));
}
pub(super) fn host() -> Option<Host> {
    HOST.get()
}

fn window(token: u64) -> Option<Window> {
    WINDOWS.with_borrow_mut(|all| {
        let p = all.get_mut(&token)?;
        p.refresh(false)?;
        Some(Window {
            token,
            owner: p.opening.unwrap_or(p.owner),
            expanded: p.expanded,
            expansion_failed: false,
            height: p.status(),
        })
    })
}
fn active(owner: u64) -> Option<(u64, String)> {
    WINDOWS.with_borrow(|all| {
        all.values()
            .find(|p| p.owner == owner)
            .map(|p| (p.token, p.document()))
    })
}

pub fn anchor(owner: u64) -> Option<[f64; 4]> {
    WINDOWS.with_borrow(|all| {
        all.values()
            .find(|p| p.owner == owner && !p.expanded)
            .and_then(|p| p.anchor)
    })
}

pub fn present(token: u64) -> bool {
    let Some(host) = HOST.get() else {
        return false;
    };
    let Some(panel) = window(token) else {
        return false;
    };
    (host.present)(panel)
}

pub fn refresh(token: u64) {
    if let Some(host) = HOST.get()
        && let Some(panel) = window(token)
    {
        (host.refresh)(panel);
    }
}

pub(super) fn transfer(token: u64, previous: u64, next: u64) -> bool {
    WINDOWS.with_borrow_mut(|all| {
        let Some(pad) = all.get_mut(&token) else {
            return false;
        };
        if pad.owner != previous || !pad.expanded || pad.opening.is_some() {
            return false;
        }
        if next == 0 || next == previous {
            pad.expanded = false;
            return false;
        }
        pad.opening = Some(next);
        true
    })
}

pub fn expand(token: u64, previous: u64) {
    let Some(host) = HOST.get() else {
        return;
    };
    let next = (host.reserve)();
    if !transfer(token, previous, next) {
        return;
    }
    if !present(token) {
        closed(next);
    }
}

/// GPUI displayed an expanded frame. Only this pending window may retire
/// its source. The host may call back synchronously while closing the tip.
pub fn presented(owner: u64) {
    // A rejected, replaced or never drawn window must not consume a script intent.
    let current =
        WINDOWS.with_borrow_mut(|all| all.values_mut().find(|p| p.owner == owner)?.current.take());
    if current.is_some_and(|check| !check()) {
        closed(owner);
        if let Some(host) = HOST.get() {
            (host.close)(owner);
        }
        return;
    }
    let initial = WINDOWS.with_borrow_mut(|all| {
        let pad = all.values_mut().find(|p| p.owner == owner)?;
        if pad.mounted.is_none() && pad.initial_run.is_none() {
            return None;
        }
        let valid = pad.refresh(false).is_some()
            && pad
                .editor
                .draft
                .as_ref()
                .is_some_and(|d| !d.stale(&pad.editor.catalog))
            && pad
                .input
                .as_ref()
                .is_some_and(|s| s.valid() && s.allows(andthen_core::content::Permission::Process));
        if !valid
            || pad
                .mounted
                .take()
                .is_some_and(|sender| sender.try_send(()).is_err())
        {
            return Some((pad.token, false));
        }
        if let Some(args) = pad.initial_run.take() {
            pad.run(args);
        }
        Some((pad.token, true))
    });
    if let Some((token, accepted)) = initial {
        if accepted {
            refresh(token);
        } else {
            close(token);
        }
        return;
    }
    let previous = WINDOWS.with_borrow_mut(|all| {
        let pad = all.values_mut().find(|p| p.opening == Some(owner))?;
        pad.opening = None;
        pad.choosing = false;
        Some(std::mem::replace(&mut pad.owner, owner))
    });
    if let (Some(previous), Some(host)) = (previous, HOST.get()) {
        (host.close)(previous);
    }
}

/// Platform close notifications may arrive after expansion or cancellation.
pub fn closed(owner: u64) {
    let (restore, cancel) = WINDOWS.with_borrow_mut(|all| {
        if let Some(pad) = all.values_mut().find(|p| p.opening == Some(owner)) {
            pad.opening = None;
            pad.expanded = false;
            return (Some(pad.token), None);
        }
        let token = all.values().find(|p| p.owner == owner).map(|p| p.token);
        (None, token.and_then(|id| all.remove(&id)?.opening))
    });
    if let Some(token) = restore
        && let Some(host) = HOST.get()
        && let Some(mut panel) = window(token)
    {
        panel.expansion_failed = true;
        (host.refresh)(panel);
    }
    if let (Some(next), Some(host)) = (cancel, HOST.get()) {
        (host.close)(next);
    }
}

pub fn close(token: u64) {
    let old = WINDOWS.with_borrow_mut(|all| all.remove(&token));
    if let Some(old) = old
        && let Some(host) = HOST.get()
    {
        if let Some(next) = old.opening {
            (host.close)(next);
        }
        (host.close)(old.owner);
    }
}

pub(super) fn dismiss_tips(keep: Option<u64>) {
    let ids = WINDOWS.with_borrow(|all| {
        all.values()
            .filter(|p| !p.expanded && !p.pending_save() && Some(p.token) != keep)
            .map(|p| p.token)
            .collect::<Vec<_>>()
    });
    for token in ids {
        close(token);
    }
}

pub(crate) fn cancel_all() {
    let ids = WINDOWS.with_borrow(|all| all.keys().copied().collect::<Vec<_>>());
    for token in ids {
        close(token);
    }
}

pub fn confirm_close(owner: u64) -> bool {
    // Activating the new editor can itself generate an outside-click
    // dismissal. Keep the original tip available for a rejected mount.
    if WINDOWS.with_borrow(|all| {
        all.values()
            .any(|p| p.owner == owner && p.opening.is_some())
    }) {
        return false;
    }
    let Some((token, id)) = active(owner) else {
        return true;
    };
    match dispatch(owner, &id, "close", "") {
        Some((_, Effect::Close)) => true,
        Some((_, Effect::Confirm)) => {
            refresh(token);
            false
        }
        _ => false,
    }
}

pub(crate) fn invalidate() {
    if let Some(refresh) = HOST.get().and_then(|h| h.invalidate) {
        refresh();
    } else {
        crate::editor::menu::Projection::refresh_local();
    }
}
pub fn changed() {
    let ids = WINDOWS.with_borrow(|all| all.keys().copied().collect::<Vec<_>>());
    for token in ids {
        refresh(token);
    }
}

pub(super) fn save(token: u64, revision: u64) -> bool {
    WINDOWS.with_borrow_mut(|all| {
        all.get_mut(&token)
            .is_some_and(|pad| !pad.composing && pad.change == revision && pad.commit(false))
    })
}

/// A system termination request is synchronous. Release every document borrow
/// before the native save alert or the main editor's exit check can reenter us.
pub fn confirm_exit(mut ask: impl FnMut(&str) -> u8, remaining: impl FnOnce() -> bool) -> bool {
    if QUITTING.replace(true) {
        return false;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            QUITTING.set(false);
        }
    }
    let _guard = Guard;
    let mut tickets = HashMap::new();
    let ids = WINDOWS.with_borrow(|all| {
        all.values()
            .filter(|p| p.expanded)
            .map(|p| p.token)
            .collect::<Vec<_>>()
    });
    for id in ids {
        let Some((rev, composing, name)) = WINDOWS.with_borrow(|all| {
            let pad = all.get(&id)?;
            let draft = pad.editor.draft.as_ref()?;
            let name = draft
                .dirty()
                .then(|| draft.entry.name.trim().chars().take(48).collect::<String>());
            Some((pad.change, pad.composing, name))
        }) else {
            continue;
        };
        if composing {
            return false;
        }
        if let Some(name) = name {
            match ask(&name) {
                1 => {
                    let saved = save(id, rev);
                    if saved {
                        invalidate();
                    }
                    refresh(id);
                    if !saved {
                        return false;
                    }
                }
                2 => {}
                _ => return false,
            }
        }
        tickets.insert(id, rev);
    }
    remaining()
        && WINDOWS.with_borrow(|all| {
            all.values().filter(|p| p.expanded).all(|p| {
                !p.composing
                    && (tickets.get(&p.token) == Some(&p.change)
                        || p.editor.draft.as_ref().is_some_and(|d| !d.dirty()))
            })
        })
}
