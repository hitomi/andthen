//! One operation owns all grants and one workspace/window/manager binding.
//! Native dialogs return paths or decisions, never page or session commands.
use super::{label, routes::Binding, runtime::Connection};
use crate::{platform::storage_dialog as dialog, shell};
use andthen_application::{
    management::{Reply, Request, Selections, Services, View},
    workspace::DesktopWorkspace,
};
use gpui::AsyncApp;
use std::{cell::RefCell, path::Path, sync::Arc};

struct Operation {
    owner: Binding,
    epoch: u64,
    cx: AsyncApp,
    grants: Selections,
    switch: RefCell<Option<String>>,
}
impl Operation {
    fn active(&self) -> bool {
        self.owner.current()
            && DesktopWorkspace::management()
                .is_some_and(|manager| manager.visible() && manager.epoch() == self.epoch)
    }
}
impl Services for Operation {
    async fn background<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> T {
        self.cx
            .background_executor()
            .spawn(async move { job() })
            .await
    }
    fn publish(&self, view: Arc<View>) {
        // An inventory request can absorb a refresh from a reopened window.
        // Only the current model may be projected across that binding change.
        if self.owner.attached()
            && DesktopWorkspace::management()
                .is_some_and(|manager| manager.visible() && Arc::ptr_eq(&manager.snapshot(), &view))
        {
            self.cx.update(|cx| {
                shell::with_library(cx, |lib, w, _| lib.storage_changed(view, w));
            });
        }
    }
    async fn request(&self, request: Request) -> Reply {
        use Request::*;
        let mut cx = self.cx.clone();
        match request {
            Release => self.grants.clear(),
            Changed => {
                if self.owner.attached() {
                    cx.update(super::refresh)
                }
            }
            _ if !self.active() => return Reply::cancelled(),
            Choose { title, folder } => {
                let Some(path) = dialog::choose(&mut cx, title, folder)
                    .await
                    .filter(|_| self.active())
                else {
                    return Reply::cancelled();
                };
                return self.grants.choose(self, path, folder).await;
            }
            Confirm {
                title,
                detail,
                button,
                destructive,
            } => {
                if !dialog::confirm(&mut cx, title, detail, button, destructive).await
                    || !self.active()
                {
                    return Reply::cancelled();
                }
                return Reply::decision(true);
            }
            Grant { folder, path } => return self.grants.check(self, folder, path).await,
            CheckRestoreGrants => return self.grants.restore(self).await,
            Show { path, select } => {
                if !Path::new(&path).is_absolute() {
                    return Reply::cancelled();
                }
                if !dialog::show(&mut cx, path, select).await && self.active() {
                    super::routes::notice(
                        label("无法打开目录。", "Could not open this folder."),
                        false,
                        &mut cx,
                    );
                }
            }
            Switch { path } => {
                self.switch.replace(Some(path));
            }
            Flush => {
                if DesktopWorkspace::library().is_none_or(|lib| !lib.flush_notes()) {
                    return Reply::failure(label(
                        "请先处理未保存的笔记。",
                        "Resolve unsaved notes first.",
                    ));
                }
                if !DesktopWorkspace::flush_pin_edits() {
                    return Reply::failure(label(
                        "无法保存贴窗，请重试。",
                        "Could not save pinned windows. Please retry.",
                    ));
                }
            }
        }
        Reply::default()
    }
}
pub(super) fn run(
    session: &Connection,
    command: Option<(String, String, String)>,
    report: bool,
    cx: &mut AsyncApp,
) {
    let Some(manager) = DesktopWorkspace::management().filter(|m| m.visible()) else {
        return;
    };
    let Some(owner) = Binding::active() else {
        return;
    };
    let op = Operation {
        owner,
        epoch: manager.epoch(),
        cx: cx.clone(),
        grants: Selections::new(crate::english()),
        switch: RefCell::default(),
    };
    let session = session.clone();
    cx.spawn(async move |cx| {
        if !op.active() {
            return;
        }
        let Some((name, id, value)) = command else {
            manager.refresh(&op, report).await;
            return;
        };
        if name == "storage.switch" && !crate::lifecycle::can_switch(cx) {
            return;
        }
        manager.dispatch(&op, &name, &id, &value).await;
        if let Some(path) = op.switch.take().filter(|_| op.active()) {
            session.switch(&path, || op.active(), cx).await;
        }
    })
    .detach()
}
