//! A catalog is a lifetime boundary. Platform objects can disappear while a
//! controller still has a draft, queued work, or a pending confirmation.
//! Replacing this owner replaces the entire set, including the command targets.
use crate::{
    ai::directory::Conversations, editor, follow_up::Dispatcher, images::catalog::Catalog,
    input::monitor::Monitor, management::Manager, pages::Library, pins::registry::Registry,
    removal::Removals,
};
use andthen_storage::live::Live;
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    sync::Arc,
};

#[derive(Default)]
pub struct Application {
    pub(super) workspace: super::Workspace,
    pub(crate) trial: Cell<bool>,
    pub(crate) recovery_pending: Cell<bool>,
    pub(super) events: super::events::Routing,
    store: OnceCell<Arc<Live>>,
    pub preferences: OnceCell<Rc<crate::preferences::Profile>>,
    pub library: Rc<Library>,
    pub permissions: crate::permissions::Guide,
    pub management: Rc<Manager>,
    pub conversations: Rc<Conversations>,
    pub pins: Rc<RefCell<Registry>>,
    pub removals: Rc<Removals>,
    pub editors: Rc<crate::capture::scene::Editors>,
    pub recorder: crate::recording::control::Recorder,
    pub outputs: crate::recording::output::Outputs,
    pub batch: crate::commands::BatchSession,
    pub presets: crate::markup::presets::Presets,
    pub follow_up: Rc<Dispatcher>,
    pub qr_target: Rc<crate::qr::Target>,
    pub(crate) imports: crate::input::incoming::Sources,
    pub tasks: Rc<crate::workspace::tasks::Tasks>,
    pub(super) editor: OnceCell<Rc<editor::Session>>,
    clipboard: OnceCell<Rc<Monitor>>,
    pub(crate) paste: RefCell<std::rc::Weak<crate::input::paste::Session>>,
    images: OnceCell<Rc<RefCell<Catalog>>>,
}

impl Application {
    /// Read only after native probes and shortcut registration have settled.
    pub fn startup_issues(&self, blocked: bool, en: bool) -> Vec<String> {
        let Some(profile) = self.preferences.get() else {
            return vec![];
        };
        let mut issues = vec![];
        let l = |zh, en_text| if en { en_text } else { zh };
        if blocked {
            issues.push(
                l(
                    "剪贴板访问受限，已暂停记录。可从菜单栏打开「权限与访问」。",
                    "Clipboard history paused. Open Permissions & Access in the menu bar.",
                )
                .into(),
            );
        }
        if profile.invalid() {
            issues.push(l("无法读写隐私设置。已暂停剪贴板记录和划词，请检查设置文件。","Privacy preferences are unavailable. Clipboard history and selection tools are paused.").into());
        }
        let vision = profile.recognition();
        if !vision.startup.available && vision.startup.id != 0 {
            let name = |fast| {
                if fast {
                    l("Vision 快速", "Vision Fast")
                } else {
                    l("Vision 精确", "Vision Accurate")
                }
            };
            let fallback = if vision.current.available {
                if en {
                    format!("Using {}.", name(vision.current.fast))
                } else {
                    format!("已沿用「{}」。", name(vision.current.fast))
                }
            } else {
                l("本次 OCR 不可用。", "OCR is unavailable.").to_owned()
            };
            issues.push(if en {
                format!(
                    "{} failed to start. {fallback} See Settings → Advanced.",
                    name(vision.startup.fast)
                )
            } else {
                format!(
                    "「{}」启动失败。{fallback}请查看「设置 → 高级」。",
                    name(vision.startup.fast)
                )
            });
        }
        if profile.hotkey_issues() {
            issues.push(
                l(
                    "部分快捷键注册失败，请在设置中检查。",
                    "Some shortcuts couldn’t be registered. Check Settings.",
                )
                .into(),
            );
        }
        if self.recovery_pending.get() {
            issues.push(
                l(
                    "部分项目仍需处理，请查看核对结果。",
                    "Some items still require attention. Review the verification results.",
                )
                .into(),
            );
        }
        if self.store().is_some_and(|store| store.invalid_target()) {
            issues.push(
                l(
                    "新卷目标容量无效，暂用默认值。请在存储管理中重新选择容量。",
                    "Using the default volume size. Choose a valid target in Storage.",
                )
                .into(),
            );
        }
        issues
    }
    pub fn new(store: Arc<Live>) -> Self {
        let session = Self::default();
        session.attach(store);
        session
    }

    pub(super) fn attach(&self, store: Arc<Live>) {
        self.tasks.attach(store.clone());
        self.removals.attach(&store, &self.tasks);
        self.presets.reload(&store);
        self.management.bind(store.clone(), &self.tasks);
        let _ = self.store.set(store);
    }

    /// Run once when a new workspace becomes active, before any new turns
    /// can be submitted. Interrupted jobs must not be mistaken for live ones.
    pub(crate) fn prepare_conversations(&self, english: bool) {
        let Some(store) = self.store() else {
            return;
        };
        let report = crate::ai::archive::recover_workspace(&store, english);
        if let Some(book) = self.editor().services() {
            book.install_recovery(report);
        } else if report.is_err() || report.is_ok_and(|items| !items.is_empty()) {
            self.recovery_pending.set(true);
        }
    }

    pub fn store(&self) -> Option<Arc<Live>> {
        self.store.get().cloned()
    }

    pub fn editor(&self) -> Rc<editor::Session> {
        self.editor
            .get_or_init(|| {
                self.store()
                    .map(|store| {
                        Rc::new(editor::Session::open_with_tasks(store, self.tasks.clone()))
                    })
                    .unwrap_or_default()
            })
            .clone()
    }

    /// The initial sequence is an OS fact. Reopening a window must not
    /// reset clipboard attribution or the queue behind it.
    pub fn clipboard(&self, count: i64) -> Rc<Monitor> {
        self.clipboard
            .get_or_init(|| Rc::new(Monitor::with_orders(count, self.tasks.history.clone())))
            .clone()
    }

    pub(super) fn drain_clipboard(&self) -> Result<(), super::ClipboardDrain> {
        use std::sync::mpsc::RecvTimeoutError;
        self.clipboard.get().map_or(Ok(()), |monitor| {
            monitor.flush().map_err(|reason| match reason {
                RecvTimeoutError::Timeout => super::ClipboardDrain::Pending,
                RecvTimeoutError::Disconnected => super::ClipboardDrain::Interrupted,
            })
        })
    }

    pub(crate) fn images(&self, unavailable: bool) -> Rc<RefCell<Catalog>> {
        self.images
            .get_or_init(|| Rc::new(RefCell::new(Catalog::new(unavailable))))
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reattaching_a_window_preserves_state_but_switching_library_drops_the_group() {
        let root = std::env::temp_dir().join(format!("andthen-runtime-{}", uuid::Uuid::new_v4()));
        let store = Live::open(&root, false, 1 << 30).unwrap();
        let active = Application::new(store.clone());
        let monitor = Rc::downgrade(&active.clipboard(1));
        let image = Rc::downgrade(&active.images(false));
        let pins = Rc::downgrade(&active.pins);
        assert!(Arc::ptr_eq(&active.store().unwrap(), &store));
        assert!(monitor.ptr_eq(&Rc::downgrade(&active.clipboard(9))));
        assert!(image.ptr_eq(&Rc::downgrade(&active.images(true))));
        drop(active);
        assert!(
            monitor.upgrade().is_none() && image.upgrade().is_none() && pins.upgrade().is_none()
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
