//! A still belongs to its initiating workspace even when the toolbar closes.
//! Late frame callbacks never overwrite another toolbar's feedback.
use super::*;
use andthen_application::recording::snapshot::{Action, Frame, Input, Queue, Still};
use andthen_application::workspace::Application;
use std::{collections::HashMap, rc::Weak};
struct Owner {
    bar: u64,
    frame: Option<Frame>,
    workspace: Weak<Application>,
}
impl Owner {
    fn current(&self) -> Option<Rc<Application>> {
        let start = self.workspace.upgrade()?;
        DesktopWorkspace::application().filter(|app| Rc::ptr_eq(app, &start))
    }
}

thread_local! {
    static QUEUE:RefCell<Queue>=RefCell::default();
    static OWNERS:RefCell<HashMap<u64,Owner>>=RefCell::default();
}
impl Driver {
    pub(super) fn capture(&self, plan: Plan) {
        let Ok(frame) = self.take.request_snapshot() else {
            return toast(
                label(
                    "无法在当前工作区保存录屏截图。",
                    "This workspace cannot save a recording snapshot.",
                )
                .into(),
            );
        };
        let step = QUEUE.with_borrow_mut(|q| q.apply(0, Input::Request));
        let ticket = step.ticket;
        let token = self.token.get();
        OWNERS.with_borrow_mut(|jobs| {
            jobs.insert(
                ticket,
                Owner {
                    bar: token,
                    frame: Some(frame),
                    workspace: DesktopWorkspace::application()
                        .as_ref()
                        .map(Rc::downgrade)
                        .unwrap_or_default(),
                },
            )
        });
        self.feedback.set(ticket);
        later(step.timeout_ms.into(), move || {
            complete(ticket, Input::Expired, "")
        });
        self.acquire_still(plan, ticket)
    }
}
pub(crate) fn complete(ticket: u64, event: Input, message: &str) {
    let action = QUEUE.with_borrow_mut(|q| q.apply(ticket, event).action);
    if action == Action::Ignore && event != Input::Cancelled {
        return;
    }
    let Some(Owner { bar: token, .. }) = OWNERS.with_borrow_mut(|jobs| jobs.remove(&ticket)) else {
        return;
    };
    let saved = action == Action::Success;
    if !saved && event != Input::Cancelled {
        let error = if action == Action::TimedOut {
            label(
                "获取画面超时，请重试。",
                "Frame capture timed out. Try again.",
            )
        } else {
            message
        };
        toast(format!(
            "{}{error}",
            label("录屏截图未保存。", "Snapshot could not be saved. ")
        ))
    }
    let Some(d) = bar(token) else { return };
    let delay = d
        .panel
        .borrow_mut()
        .as_mut()
        .map_or(0, |p| p.snapshot_done(saved));
    d.refresh();
    if delay > 0 {
        later(delay.into(), move || {
            if let Some(d) = bar(token).filter(|d| d.feedback.get() == ticket) {
                if let Some(p) = d.panel.borrow_mut().as_mut() {
                    p.hide_feedback()
                }
                d.refresh()
            }
        })
    }
}
pub(crate) fn pending_snapshots() -> bool {
    QUEUE.with_borrow(Queue::pending) != 0
}
pub(crate) fn acquired(ticket: u64, encode: impl FnOnce() -> Option<Still> + Send + 'static) {
    if QUEUE.with_borrow_mut(|q| q.apply(ticket, Input::Acquired).action) != Action::Encode {
        return;
    }
    let encode_error = label(
        "无法编码录制画面。",
        "The captured frame could not be encoded.",
    );
    let failure = label(
        "无法写入资料库，请检查可用空间。",
        "Could not write to the library. Check available space.",
    );
    let (Some(app), Some(owner)) = (
        recording::app(),
        OWNERS.with_borrow(|jobs| jobs.get(&ticket)?.current()),
    ) else {
        return complete(ticket, Input::Cancelled, "");
    };
    let Some(frame) = OWNERS.with_borrow_mut(|jobs| jobs.get_mut(&ticket)?.frame.take()) else {
        return complete(ticket, Input::Error, failure);
    };
    let Ok(frame) = frame.acquired() else {
        return complete(ticket, Input::Cancelled, "");
    };
    let en = crate::english();
    app.spawn(async move |cx| {
        let ready = cx
            .background_executor()
            .spawn(async move { encode() })
            .await;
        let Some(still) = ready else {
            return complete(ticket, Input::Error, encode_error);
        };
        if QUEUE.with_borrow_mut(|q| q.apply(ticket, Input::Encoded).action) != Action::Commit {
            return;
        }
        if !OWNERS
            .with_borrow(|jobs| jobs.get(&ticket).and_then(Owner::current))
            .is_some_and(|app| Rc::ptr_eq(&app, &owner))
        {
            return complete(ticket, Input::Cancelled, "");
        }
        let result = frame.publish(still, en).await;
        if OWNERS
            .with_borrow(|jobs| jobs.get(&ticket).and_then(Owner::current))
            .is_none()
        {
            return complete(ticket, Input::Cancelled, "");
        }
        if let Ok(saved) = result
            && let Some(snapshot) = saved.selection.single()
            && let Some(version) = snapshot.reference().version()
        {
            let id = snapshot.reference();
            crate::platform::recognize_image(id.id(), version as i64, &saved.digest, None);
            cx.update(crate::library::refresh);
            complete(ticket, Input::Saved, "")
        } else {
            complete(ticket, Input::Error, failure)
        }
    })
    .detach()
}
