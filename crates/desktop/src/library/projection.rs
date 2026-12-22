//! Shared library delivery. Tasks never retain a native window. A receipt
//! must belong to the same workspace, page request and GPUI window.
use super::{Snapshot, label, probe};
use andthen_application::workspace::DesktopWorkspace;
use andthen_core::browse::navigation::Mode;
use gpui::AsyncApp;
use std::rc::Rc;

pub(crate) fn request(
    mode: Mode,
    backwards: bool,
    cx: &AsyncApp,
    project: fn(&mut AsyncApp, bool),
) {
    let Some(library) = DesktopWorkspace::library() else {
        return;
    };
    let Some(store) = DesktopWorkspace::store() else {
        return project(&mut cx.clone(), true);
    };
    let window = crate::shell::library_window();
    let ticket = library.request_page(store, mode, backwards);
    project(&mut cx.clone(), ticket.is_err());
    let Ok(Some(ticket)) = ticket else { return };
    cx.spawn(async move |cx| {
        let Ok(generation) = ticket.recv().await else {
            return;
        };
        if !DesktopWorkspace::library().is_some_and(|current| Rc::ptr_eq(&current, &library)) {
            return;
        }
        let Some(receipt) = library.accept_page(generation) else {
            return;
        };
        if window.is_some() && window != crate::shell::library_window() {
            return;
        }
        if library.take_reload() {
            request(Mode::Refresh, false, cx, project);
        } else {
            project(cx, !receipt.accepted && mode != Mode::Preview);
        }
    })
    .detach()
}

pub(crate) fn deliver(
    cx: &mut AsyncApp,
    denied: bool,
    failed: bool,
    refresh_storage: fn(&mut AsyncApp),
    refresh: fn(&mut AsyncApp),
) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let library = &app.library;
    if app
        .management
        .visibility(library.section() == "storage", crate::english())
    {
        refresh_storage(cx);
    }
    if library.section() == "followUps" {
        app.editor().prepare_local(crate::english());
    }
    let mut snapshot = Snapshot::current(library, denied, app.recorder.has_warning());
    if failed {
        snapshot.error = label(
            "资料库读取失败，请检查目录和权限后重试。",
            "Could not read the library. Check its location and permissions, then try again.",
        )
        .into();
    }
    crate::playback::sample(library, &mut snapshot.player, cx);
    if snapshot.section != library.section() {
        return;
    }
    snapshot.project_batch();
    probe::update(library, &mut snapshot, cx, refresh);
    let reconcile = snapshot.attach(library);
    match snapshot.section.as_str() {
        "storage" => snapshot.attach_storage(app.management.snapshot()),
        "followUps" => snapshot.attach_editor(DesktopWorkspace::editor().as_deref()),
        _ => {}
    }
    // Resolve the draft last. A delayed row refresh must not rewind edits.
    snapshot.refresh_detail(library);
    cx.update(|cx| crate::shell::apply_library(snapshot, cx));
    if reconcile && library.section() == "conversations" {
        cx.update(crate::library::refresh)
    }
}
