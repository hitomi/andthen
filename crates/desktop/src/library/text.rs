//! A note write outlives the originating view. Device delivery requires the
//! same focus and gesture when the verified selection reaches the foreground.
use andthen_application::input::output::{CopyIntent, Write};
use andthen_application::pages::delivery::{TextEffect, TextJob};
use gpui::App;
use gpui_component::{WindowExt, notification::Notification};

pub(crate) fn submit(request: Result<TextJob, i32>, ticket: Option<CopyIntent>, cx: &mut App) {
    let Some(owner) = super::routes::Binding::active() else {
        return;
    };
    let ticket = ticket.or_else(|| {
        request
            .as_ref()
            .is_ok_and(TextJob::is_copy)
            .then(crate::platform::copy_intent)
    });
    cx.spawn(async move |cx| {
        let result = cx.background_executor()
            .spawn(async move { request.and_then(TextJob::load) })
            .await;
        if result.as_ref().is_ok_and(|text| text.saving()) {
            // Finish validates the original store. Only the notification
            // depends on the originating window still being present.
            let success = match result.and_then(|text| text.finish( |_| unreachable!())) {
                Ok(TextEffect::Saving(ack)) => ack.results().await.is_ok(),
                _ => false,
            };
            if owner.current() {
                cx.update(|cx| crate::shell::with_library(cx, |_, w, cx| {
                    super::note_result(if success { 0 } else { -1 }, w, cx)
                }));
            }
            return;
        }
        if !owner.current() {
            return;
        }
        let result = match result {
            Ok(prepared) => prepared.arm().await,
            Err(e) => Err(e),
        };
        if !owner.current() {
            return;
        }
        cx.update(|cx| {
            crate::shell::with_library(cx, |_, w, cx| {
                let effect = result.and_then(|text| text.finish( |value| {
                    ticket.map_or(Write::Failed, |intent| {
                        crate::platform::publish_output_checked(w, value, intent)
                    })
                }));
                match effect {
                    Ok(TextEffect::Copied(receipt)) => crate::platform::show_copy(Some(receipt), w, cx),
                    Ok(TextEffect::Qr(input)) if crate::qr::open_selection(input.clone(), cx) => (),
                    Ok(TextEffect::Opened) => (),
                    _ => {
                        let issue = super::label(
                            "无法处理所选内容，请检查记录和未保存的修改。",
                            "Could not use the selection. Check the record and any unsaved changes.",
                        );
                        w.push_notification(Notification::error(issue), cx);
                    }
                }
            });
        });
    })
    .detach();
}
