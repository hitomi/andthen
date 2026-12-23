//! Execute the same frozen selection in every library. Only choosing the
//! destination and scheduling the host's page refresh vary by platform.
use super::super::{label, routes};
use andthen_application::{BrowserBatch, input::output::CopyIntent, workspace::DesktopWorkspace};
use andthen_core::browse::{
    batch::Submission,
    navigation::{Mode, Section},
};
use gpui::AsyncApp;
pub(crate) struct Request {
    pub op: String,
    pub id: String,
    pub submission: Option<Submission>,
    pub fragment: Option<(gpui::SharedString, std::ops::Range<usize>)>,
    pub copy: Option<CopyIntent>,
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

pub(crate) fn route<P: routes::Presentation>(request: Request, cx: &mut AsyncApp) -> Option<()> {
    let Request {
        op,
        id,
        submission,
        fragment,
        copy,
    } = request;
    let app = DesktopWorkspace::application()?;
    let binding = routes::Binding::active()?;
    let fragment = fragment
        .as_ref()
        .map(|(text, range)| (text.as_ref(), range.clone()));
    let effect = app.batch.submit(&op, &id, submission, fragment)?;
    if let Some(decision) = effect.review {
        routes::review::<P>(app.removals.decide(decision), cx);
        return Some(());
    }
    if let Some(input) = effect.copy {
        let ticket = copy?;
        cx.update(|cx| {
            crate::shell::with_library(cx, |_, w, cx| {
                crate::platform::copy_selected_text_then(&input, ticket, w, cx, |_, _| {});
            })
        });
    }
    if let Some(path) = effect.directory {
        cx.update(|cx| cx.open_with_system(&path));
    }
    if effect.manage {
        routes::visit::<P>(Section::FollowUps, None, cx);
    } else if effect.closed {
        P::publish(cx, false);
    } else if effect.reload {
        routes::read::<P>(Mode::Refresh, false, cx);
    } else {
        refresh(&id, cx);
    }
    if let Some(ticket) = effect.choose {
        cx.spawn(async move |cx| {
            if !binding.current() {
                return;
            }
            let folder = P::export_location(cx).await;
            if binding.current() && app.batch.choose(&id, ticket, folder).is_some() {
                refresh(&id, cx);
            }
        })
        .detach();
    }
    Some(())
}
