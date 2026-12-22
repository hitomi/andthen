//! Execute the same frozen selection in every library. Only choosing the
//! destination and scheduling the host's page refresh vary by platform.
use super::super::label;
use andthen_application::{BrowserBatch, removal::Applied, workspace::DesktopWorkspace};
use gpui::AsyncApp;
use std::path::PathBuf;

pub(crate) enum Next {
    Review(Applied),
    Project,
    Refresh,
    Manage,
}

pub(crate) fn begin(mode: BrowserBatch, unsaved: bool) -> Result<(), &'static str> {
    if unsaved {
        return Err(label(
            "所选笔记尚未保存，草稿已保留。请先保存再批量处理。",
            "Save the selected notes before running a batch action. Your drafts are preserved.",
        ));
    }
    DesktopWorkspace::application()
        .and_then(|app| app.batch.prepare(mode, crate::english()))
        .map(|_| ())
        .ok_or_else(|| {
            label(
                "所选记录已变化，请重新选择。",
                "The selected records changed. Select them again.",
            )
        })
}

fn refresh(id: &str, cx: &mut AsyncApp) {
    cx.update(|cx| {
        crate::shell::with_library(cx, |view, w, cx| view.refresh_batch(id, w, cx));
    });
}

pub(crate) fn route(
    op: &str,
    id: String,
    value: String,
    ticket: Option<andthen_application::input::output::CopyIntent>,
    cx: &mut AsyncApp,
    picker: impl AsyncFnOnce(&mut AsyncApp) -> Option<PathBuf> + 'static,
) -> Option<Next> {
    let app = DesktopWorkspace::application()?;
    let effect = app.batch.perform(op, &id, value)?;
    if let Some(decision) = effect.review {
        return Some(Next::Review(app.removals.decide(decision)));
    }
    if let Some(input) = effect.copy {
        let app = app.clone();
        let owner = cx.update(|cx| crate::shell::with_library(cx, |_, w, _| w.window_handle()))?;
        cx.spawn(async move |cx| {
            let receipt = if let Some(intent) = ticket {
                Some(
                    app.copy_selected_text(&input, |text| {
                        owner
                            .update(cx, |_, w, _| {
                                crate::platform::publish_output_checked(w, text, intent)
                            })
                            .unwrap_or(andthen_application::input::output::Write::Failed)
                    })
                    .await,
                )
            } else {
                None
            };
            let _ = owner.update(cx, |_, w, cx| crate::platform::show_copy(receipt, w, cx));
        })
        .detach();
    }
    if let Some(path) = effect.directory {
        cx.update(|cx| cx.open_with_system(&path));
    }
    if effect.manage {
        return Some(Next::Manage);
    }
    if effect.closed {
        return Some(Next::Project);
    }
    if effect.reload {
        return Some(Next::Refresh);
    }
    refresh(&id, cx);
    if let Some(ticket) = effect.choose {
        let owner = crate::shell::library_window()?;
        let app = std::rc::Rc::downgrade(&app);
        cx.spawn(async move |cx| {
            if Some(owner) != crate::shell::library_window() {
                return;
            }
            let folder = picker(cx).await;
            if Some(owner) == crate::shell::library_window()
                && let Some(current) = DesktopWorkspace::application()
                && std::ptr::eq(app.as_ptr(), current.as_ref())
                && current.batch.choose(&id, ticket, folder).is_some()
            {
                refresh(&id, cx);
            }
        })
        .detach();
    }
    None
}
