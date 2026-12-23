//! Shortcut routing has exactly one source probe. The AX adapter lends
//! selections, caret geometry and paste targets, never hotkey policy.
use super::*;
use crate::preferences::tools::Shortcut;
use andthen_core::input::clipboard::transfer::{Menu, andthen_open_quick};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub(super) enum Action {
    Quick = 1,
    Cycle,
    Step,
    Focus,
    History,
    Peek,
    Observe,
    CaptureHistoryTarget,
    KeepHistoryTarget,
    CheckTarget,
    ScreenLayout,
    SubmitCycle,
}

/// Returns false only if this workspace cannot handle the requested action.
/// A failed native action has already shown its error and must not be retried.
pub fn shortcut(action: &str, binding: Option<Shortcut>) -> bool {
    let Some(d) = driver() else {
        return false;
    };
    if bind(&d).is_none() {
        return false;
    }
    match action {
        "closeInput" => d.close(),
        "special" => d.special(),
        "pin" => d.pin(),
        "history" => return history(&d, false, None, None),
        "peek" => {
            if let Some(ui) = UI.get() {
                (ui.cancel_hint)();
            }
            peek::open(&d, true);
        }
        "paste" | "cycle" => {
            let cycle = action == "cycle";
            if cycle && binding.is_none() {
                return false;
            }
            let same = cycle && d.state.cycle.get() == binding;
            match andthen_open_quick(d.surface.mode.get(), cycle, same) {
                Menu::Ignore => (),
                Menu::Step => d.palette(Action::Step),
                Menu::Focus => d.palette(Action::Focus),
                Menu::Open => {
                    let key = if cycle { binding } else { None };
                    d.palette(if cycle { Action::Cycle } else { Action::Quick });
                    if bind(&d).is_some() && d.surface.mode.get() == 3 {
                        d.state.cycle.set(key);
                    }
                }
            }
        }
        _ => return false,
    }
    true
}

/// Resolve library references entirely in the active Rust workspace. The
/// platform keeps focus/AX capabilities only, never receives record IDs.
pub fn open_history(id: uuid::Uuid, event: Option<uuid::Uuid>) -> bool {
    driver().is_some_and(|d| {
        history(
            &d,
            false,
            Some(id.into_bytes()),
            event.map(uuid::Uuid::into_bytes),
        )
    })
}

pub fn expand_history() -> bool {
    let focus = crate::input::history::browser::focused();
    driver().is_some_and(|d| history(&d, true, focus, None))
}

pub(super) fn history(
    d: &Rc<Driver>,
    keep: bool,
    focus: Option<[u8; 16]>,
    event: Option<[u8; 16]>,
) -> bool {
    use crate::input::history::browser;
    use andthen_core::input::clipboard::transfer::{Target, andthen_open_history};
    let Some(monitor) = bind(d) else { return false };
    let Some(session) = DesktopWorkspace::worker_token() else {
        return false;
    };
    let special = d.state.copy_event.get();
    let route = andthen_open_history(
        d.surface.mode.get(),
        keep,
        focus.is_some(),
        event.is_some(),
        special.is_some(),
    );
    let event = if route.from_special { special } else { event };
    match route.target {
        Target::Keep => d.reset(),
        Target::Capture => d.palette(Action::CaptureHistoryTarget),
        Target::None => d.close(),
    }
    if bind(d).is_none() || DesktopWorkspace::worker_token() != Some(session) {
        return false;
    }
    let pending = browser::history(
        session,
        focus,
        event,
        route.wait_for_copy,
        route.preserve_selection,
    );
    d.palette(if keep {
        Action::KeepHistoryTarget
    } else {
        Action::History
    });
    if let Some((owner, ticket)) = pending {
        // Order this behind the original copy, not an arbitrary UI timer.
        let (done, receipt) = async_channel::bounded(1);
        monitor.journal.submit(move || {
            let _ = done.try_send(());
        });
        crate::workspace::jobs::task(async move {
            if receipt.recv().await.is_ok()
                && DesktopWorkspace::worker_token() == Some(session)
                && browser::settle(owner, ticket)
                && let Some(ui) = UI.get()
            {
                (ui.history_changed)();
            }
            Ok(())
        });
    }
    true
}

pub fn shortcut_input() -> Option<(String, String, String, Rect)> {
    let active = driver()?;
    active.close();
    let ticket = active.state.ticket();
    let input = (|| {
        let source = active.observation(Op::Shortcut, ticket)?;
        let current = active.native.read(
            if source.text.is_some() {
                Op::Check
            } else {
                Op::Position
            },
            ticket,
        )?;
        if !current.facts.current
            || !active.live(ticket)
            || (source.text.is_some() && current.text != source.text)
        {
            return None;
        }
        Some((
            source.text.unwrap_or_default(),
            source.app.unwrap_or_default(),
            source.url.unwrap_or_default(),
            source.facts.anchor,
        ))
    })();
    active.native.release(ticket);
    input
}

impl Driver {
    fn pin(self: &Rc<Self>) {
        self.close();
        let ticket = self.state.ticket();
        let Some((source, mut material)) = self.read_board(ticket) else {
            return;
        };
        if !self.live(ticket) {
            self.native.release(ticket);
            return;
        }
        let video = source.items.len() == 1 && UI.get().is_some_and(|ui| (ui.movie)(&source.items));
        if !video && !source.image && source.text.is_none() {
            self.native.release(ticket);
            self.alert(6);
            return;
        }
        let Some((_, grant)) = self.state.grants.borrow().clone().filter(|v| v.0 == ticket) else {
            self.native.release(ticket);
            self.alert(6);
            return;
        };
        let d = self.clone();
        if !crate::workspace::jobs::task(async move {
            let open = async {
                if !d.live(ticket) {
                    return None;
                }
                let app = DesktopWorkspace::application()?;
                if source.image {
                    d.protect(ticket, &mut material).await?;
                }
                let input = app.preview_verified(material, grant).await.ok()?;
                // The file gets the same frozen identity, per-use rights and
                // final sequence check as a picture or a text selection.
                let input = if video {
                    input
                        .single()?
                        .clone()
                        .restrict(crate::content::Representation::Video)
                        .ok()?
                        .into()
                } else {
                    input
                };
                if d.board.generation() != Some(source.generation) || !d.live(ticket) {
                    return None;
                }
                app.pin_selection(input).ok()?.mounted().await.ok()
            };
            if open.await.is_none() && d.live(ticket) {
                d.alert(6);
            }
            d.native.release(ticket);
            Ok(())
        }) {
            self.native.release(ticket);
            self.alert(6);
        }
    }
}
