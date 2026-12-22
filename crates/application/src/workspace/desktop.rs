//! The main loop owns the application. Native callbacks can only address the
//! workspace by generation.
use super::{Exit, ExitPort, Probe};
use andthen_storage::live::Live;
use std::sync::Arc;
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

thread_local! {
    // A weak rendezvous, never an owner. Upgrade outside any native callback
    // and release the TLS borrow before entering an AppKit modal loop.
    static CURRENT: RefCell<Weak<Desktop>> = const { RefCell::new(Weak::new()) };
}

#[derive(Default)]
struct Relaunch {
    resume_trial: bool,
    retry: Option<String>,
}

struct Desktop {
    relaunch: RefCell<Option<Relaunch>>,
    settings: OnceCell<std::path::PathBuf>,
    workers: RefCell<Option<super::CatalogSession>>,
    id: u64,
    application: Rc<super::Application>,
    attached: Cell<bool>,
    ended: Cell<bool>,
    service: fn(super::Service, bool) -> bool,
    exit: fn(i32) -> bool,
}

impl ExitPort for Desktop {
    fn probe(&self, probe: Probe) -> bool {
        if probe == Probe::Drafts {
            return !self.application.library.drafts().pending().is_empty();
        }
        (probe == Probe::Composing && self.application.pins.borrow().composing())
            || (matches!(probe, Probe::Busy)
                && (self.application.tasks.blocks_close()
                    || self.application.management.busy()
                    || !self.application.batch.can_close()
                    || self.application.library.transferring()
                    || self.application.editors.has_independent()
                    || self.application.recorder.display()
                        != crate::recording::control::Display::Idle))
            || (self.exit)(probe as i32)
    }
    fn perform(&self, action: Exit) -> bool {
        if action == Exit::FlushNotes {
            if let Err(reason) = self.application.drain_clipboard() {
                (self.exit)(reason as i32);
                return false;
            }
            self.application.library.flush_notes();
            // The exit reducer checks remaining drafts and offers recovery.
            return true;
        }
        if action == Exit::Recover {
            return self.application.library.recover_note();
        }
        if action == Exit::FlushHistory {
            if self.application.conversations.flush_for_exit() {
                return true;
            }
            (self.exit)(action as i32);
            return false;
        }
        if action == Exit::Restart
            && let Some(folder) = self.settings.get()
        {
            let Some(plan) = self.take_restart() else {
                return false;
            };
            let trial = if plan.resume_trial {
                let Some(store) = self.application.store() else {
                    return false;
                };
                Some(store.root().to_owned())
            } else {
                None
            };
            let handoff = crate::startup::Handoff {
                trial,
                retry: plan.retry,
            };
            if handoff.spawn(folder).is_err() {
                (self.exit)(action as i32);
                return false;
            }
            return true;
        }
        (self.exit)(action as i32)
    }
}

impl Desktop {
    fn current() -> Option<Rc<Self>> {
        CURRENT.with_borrow(Weak::upgrade)
    }

    // Only the termination vote triggered by this request can consume its
    // retry request. AppKit can reenter while asking editors to save changes.
    fn request_restart(&self, plan: Relaunch) {
        self.application.workspace.restart(|| {
            self.relaunch.replace(Some(plan));
            self.perform(Exit::Queued);
            self.relaunch.take();
        });
    }

    fn take_restart(&self) -> Option<Relaunch> {
        if !self.application.workspace.checking_exit.get()
            || !self.application.workspace.restart_pending.get()
        {
            return None;
        }
        self.relaunch.take()
    }

    fn services(&self, start: bool) {
        if self.attached.get() {
            self.application.workspace.services(start, |step, denied| {
                if step == super::Service::CloseResult {
                    crate::capture::recognition::dismiss_all();
                    return true;
                }
                if step == super::Service::CloseCatalog {
                    crate::images::vision::stop(&self.application);
                    return true;
                }
                if step == super::Service::SavePins {
                    return crate::pins::registry::managed::checkpoint(&self.application);
                }
                if step == super::Service::ReleaseKeys
                    && let Some(profile) = self.application.preferences.get()
                {
                    profile.on_shortcuts_changed(None);
                    profile.stop_hotkeys();
                }
                if step == super::Service::DrainLibrary {
                    return self.application.library.flush_notes();
                }
                if step == super::Service::CancelReload {
                    self.application.library.close_page();
                    return true;
                }
                if step == super::Service::CancelScripts {
                    crate::editor::pad::cancel_all();
                    return true;
                }
                if step == super::Service::CloseDrafts {
                    if let Some(editor) = self.application.editor.get() {
                        editor.shutdown();
                    }
                    return true;
                }
                if step == super::Service::CancelAI {
                    return self.application.conversations.flush_for_exit();
                }
                let result = (self.service)(step, denied);
                if step == super::Service::StopClipboard
                    && let Err(reason) = self.application.drain_clipboard()
                {
                    (self.exit)(reason as i32);
                    return false;
                }
                result
            });
        }
    }

    fn vote(&self) -> bool {
        if self.ended.get()
            || self.application.workspace.approved_exit.get()
            || !self.attached.get()
        {
            return true;
        }
        let Some(gate) = self.application.tasks.close_vote() else {
            return false;
        };
        // Do not allow a nested terminate request to tear down a binding
        // before the native registration call has returned.
        if self.application.workspace.servicing.get()
            || !self.application.workspace.can_terminate(self)
        {
            return false;
        }
        gate.approved();
        self.application.workspace.approved_exit.set(true);
        true
    }

    fn shutdown(&self) {
        if !self.ended.replace(true) {
            self.application.tasks.retire();
            self.services(false);
            self.workers.take();
        }
    }
}

/// Keep this guard on the thread running the desktop loop, including startup
/// prompts and shutdown notifications delivered outside GPUI's async task.
pub struct DesktopWorkspace(Rc<Desktop>);

impl DesktopWorkspace {
    #[cfg(test)]
    pub fn install(
        service: fn(super::Service, bool) -> bool,
        exit: fn(i32) -> bool,
    ) -> Option<Self> {
        Self::register(Rc::default(), service, exit)
    }

    fn register(
        application: Rc<super::Application>,
        service: fn(super::Service, bool) -> bool,
        exit: fn(i32) -> bool,
    ) -> Option<Self> {
        if Desktop::current().is_some() {
            return None;
        }
        let app = Self::allocate(application, service, exit)?;
        CURRENT.set(Rc::downgrade(&app));
        Some(Self(app))
    }

    fn allocate(
        application: Rc<super::Application>,
        service: fn(super::Service, bool) -> bool,
        exit: fn(i32) -> bool,
    ) -> Option<Rc<Desktop>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        let app = Rc::new(Desktop {
            id,
            application,
            relaunch: RefCell::default(),
            settings: OnceCell::new(),
            workers: RefCell::default(),
            attached: Cell::new(false),
            ended: Cell::new(false),
            service,
            exit,
        });
        Some(app)
    }

    #[cfg(test)]
    pub(crate) fn isolated(store: Arc<Live>) -> Self {
        fn service(_: super::Service, _: bool) -> bool {
            true
        }
        fn exit(_: i32) -> bool {
            true
        }
        let owner = Self::install(service, exit).unwrap();
        owner.0.application.attach(store.clone());
        owner.0.attached.set(true);
        owner
            .0
            .workers
            .replace(Some(super::CatalogSession::new(store)));
        owner
    }

    pub(crate) fn answer_done() {
        if let Some(owner) = Desktop::current()
            && !owner.ended.get()
        {
            owner
                .application
                .receive(super::events::Event::AnswerDone, |_, _| {
                    (owner.service)(super::Service::NotifyAnswer, false)
                });
        }
    }

    pub fn is_trial() -> bool {
        Self::application().is_some_and(|app| app.trial.get())
    }

    pub fn history_paused() -> bool {
        Self::application().is_some_and(|app| {
            app.preferences
                .get()
                .is_some_and(|profile| !profile.panel().0.record)
        })
    }

    /// Adopt a catalog opened by the serialized browser. Replacing it retires
    /// the previous generation before any new native observer is registered.
    /// The old browser may still be held by an in-flight window operation.
    pub fn generation() -> Option<u64> {
        Desktop::current()
            .filter(|d| d.attached.get() && !d.ended.get())
            .map(|d| d.id)
    }

    pub(crate) fn adopt(
        application: Rc<super::Application>,
        folder: std::path::PathBuf,
        english: bool,
        service: fn(super::Service, bool) -> bool,
        exit: fn(i32) -> bool,
    ) -> Option<Self> {
        let store = application.store()?;
        let owner = Self::register(application, service, exit)?;
        owner.0.settings.set(folder).ok()?;
        owner.0.attached.set(true);
        owner
            .0
            .workers
            .replace(Some(super::CatalogSession::new(store)));
        owner.initialize(english);
        Some(owner)
    }

    /// Publication is the only commit point. Nothing fallible or asynchronous
    /// may run between changing the durable choice and installing the new owner.
    pub(crate) fn replace(
        &mut self,
        application: Rc<super::Application>,
        english: bool,
        publish: impl FnOnce() -> bool,
    ) -> Option<()> {
        let old = &self.0;
        let old_pipeline = old.application.tasks.clone();
        let gate = old_pipeline.close_vote()?;
        let valid = || {
            Self::generation() == Some(old.id)
                && !old.application.trial.get()
                && !old.application.tasks.blocks_close()
                && !old.application.workspace.servicing.get()
                && !old.application.workspace.stopping()
        };
        // A nested save dialog may allow an AI request to begin after the
        // initial checks. Switching may checkpoint, but never stop a live job.
        struct SwitchVote<'a>(&'a Desktop);
        impl ExitPort for SwitchVote<'_> {
            fn probe(&self, probe: Probe) -> bool {
                self.0.probe(probe)
                    || (probe == Probe::Busy && self.0.application.conversations.blocks_switch())
            }
            fn perform(&self, action: Exit) -> bool {
                if action == Exit::FlushHistory {
                    return !self.0.application.conversations.blocks_switch();
                }
                self.0.perform(action)
            }
        }
        if !valid()
            || !old
                .application
                .workspace
                .can_terminate(&SwitchVote(old.as_ref()))
            || !valid()
            || old.application.conversations.blocks_switch()
        {
            return None;
        }
        let store = application.store()?;
        let next = Self::allocate(application, old.service, old.exit)?;
        next.settings.set(old.settings.get()?.clone()).ok()?;
        next.workers
            .replace(Some(super::CatalogSession::new(store)));
        if !publish() {
            return None;
        }
        gate.approved();
        old.shutdown();
        next.attached.set(true);
        CURRENT.set(Rc::downgrade(&next));
        self.0 = next;
        self.initialize(english);
        Some(())
    }

    fn initialize(&self, english: bool) {
        self.0.application.tasks.configure_worker(
            crate::script::worker().map(|path| crate::script::Runner::new(path, english)),
        );
        self.0.application.tasks.listen(english);
        self.0.application.editor();
        self.0.application.prepare_conversations(english);
        crate::editor::menu::Projection::refresh_local();
    }

    pub fn application() -> Option<Rc<super::Application>> {
        let app = Desktop::current()?;
        (app.attached.get() && !app.ended.get()).then(|| app.application.clone())
    }

    pub fn editor() -> Option<Rc<crate::editor::Session>> {
        Self::application()?.editor.get().cloned()
    }
    pub fn conversations() -> Option<Rc<crate::ai::directory::Conversations>> {
        Some(Self::application()?.conversations.clone())
    }
    pub(crate) fn worker_token() -> Option<u64> {
        let owner = Desktop::current()?;
        if !owner.attached.get() || owner.ended.get() {
            return None;
        }
        owner
            .workers
            .borrow()
            .as_ref()
            .map(super::CatalogSession::token)
    }
    pub fn store() -> Option<Arc<Live>> {
        Self::application()?.store()
    }
    pub fn library() -> Option<Rc<crate::pages::Library>> {
        Some(Self::application()?.library.clone())
    }
    pub fn management() -> Option<Rc<crate::management::Manager>> {
        Some(Self::application()?.management.clone())
    }

    /// Coordinate with the same outstanding native pin edits as a normal exit.
    pub fn flush_pin_edits() -> bool {
        Desktop::current()
            .filter(|app| app.attached.get() && !app.ended.get())
            .is_some_and(|app| app.perform(Exit::FlushPins))
    }

    pub fn restart_blocked() -> bool {
        Desktop::current()
            .is_none_or(|app| !app.attached.get() || app.ended.get() || app.probe(Probe::Busy))
    }

    pub fn restart_for_screen() {
        if let Some(app) = Desktop::current()
            && app.attached.get()
            && !app.ended.get()
            && app.application.permissions.restart()
        {
            app.request_restart(Relaunch {
                resume_trial: app.application.trial.get(),
                retry: Some(
                    app.application
                        .permissions
                        .pending()
                        .map(|a| a.id())
                        .unwrap_or_default()
                        .into(),
                ),
            });
        }
    }

    pub fn restart_vision(expected: u64) {
        if let Some(app) = Desktop::current()
            && !Self::restart_blocked()
            && let Some(profile) = app.application.preferences.get()
            && profile.restart_vision(expected)
            && !Self::restart_blocked()
        {
            app.request_restart(Relaunch {
                resume_trial: app.application.trial.get(),
                ..Default::default()
            });
        }
    }

    pub(crate) fn retry_shortcut_handler(profile: &crate::preferences::Profile) {
        if let Some(owner) = Desktop::current()
            && owner.attached.get()
            && !owner.ended.get()
            && !owner.application.workspace.approved_exit.get()
            && owner
                .application
                .preferences
                .get()
                .is_some_and(|p| std::ptr::eq(p.as_ref(), profile))
        {
            (owner.service)(super::Service::BindKeys, false);
        }
    }

    pub fn start_services() {
        if let Some(app) = Desktop::current()
            && !app.ended.get()
            && !app.application.workspace.approved_exit.get()
        {
            app.services(true);
        }
    }
}

impl Drop for DesktopWorkspace {
    fn drop(&mut self) {
        self.0.shutdown();
        if Desktop::current().is_some_and(|owner| Rc::ptr_eq(&owner, &self.0)) {
            CURRENT.set(Weak::new());
        }
    }
}

impl DesktopWorkspace {
    pub fn should_terminate() -> bool {
        Desktop::current().is_none_or(|app| app.vote())
    }
    pub fn will_terminate() {
        if let Some(app) = Desktop::current() {
            app.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Service;

    thread_local! {
        static STEPS: RefCell<Vec<i32>> = const {RefCell::new(Vec::new())};
        static VOTES: RefCell<Vec<i32>> = const {RefCell::new(Vec::new())};
        static NESTED: Cell<bool> = const {Cell::new(false)};
    }

    fn service(op: Service, _: bool) -> bool {
        STEPS.with_borrow_mut(|steps| steps.push(op as i32));
        if op == Service::ReleaseKeys {
            DesktopWorkspace::will_terminate();
        }
        false
    }

    fn exit(op: i32) -> bool {
        VOTES.with_borrow_mut(|votes| votes.push(op));
        if op == Exit::Confirm as i32 {
            NESTED.set(DesktopWorkspace::should_terminate());
        }
        op < Probe::Busy as i32
    }

    #[test]
    fn retrying_a_missing_shortcut_handler_rebinds_only_the_live_profile() {
        use crate::preferences::Profile;
        fn bind(step: Service, _: bool) -> bool {
            if step == Service::BindKeys {
                let app = DesktopWorkspace::application().unwrap();
                app.preferences
                    .get()
                    .unwrap()
                    .start_hotkeys(true, |_, _, _| true, 0);
            }
            true
        }
        let owner = DesktopWorkspace::install(bind, exit).unwrap();
        owner.0.attached.set(true);
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let active = Rc::new(Profile::open(&root));
        assert!(owner.0.application.preferences.set(active.clone()).is_ok());
        let stale = Profile::open(&root);
        for p in [&*active, &stale] {
            p.start_hotkeys(true, |_, _, _| false, -1);
            assert!(p.hotkeys(true).can_retry);
        }
        stale.panel_edit("retryKeys", "", "", true);
        assert!(active.binding("截图").is_none());
        active.panel_edit("retryKeys", "", "", true);
        assert!(active.binding("截图").is_some());
        assert!(!active.hotkeys(true).can_retry);
        stale.stop_hotkeys();
        assert!(!stale.hotkeys(true).can_retry);
    }

    #[test]
    fn closing_a_library_does_not_drop_the_draft_or_leak_it_into_the_next_workspace() {
        let draft = {
            let owner = DesktopWorkspace::install(service, exit).unwrap();
            owner.0.attached.set(true);
            let lease = owner.0.application.editor();
            let draft = Rc::downgrade(&lease);
            drop(lease);
            assert!(draft.ptr_eq(&Rc::downgrade(&DesktopWorkspace::editor().unwrap())));
            draft
        };
        assert!(draft.upgrade().is_none());
        assert!(DesktopWorkspace::editor().is_none());
    }

    #[test]
    fn main_loop_retires_generation_and_keeps_independent_workspaces_running() {
        let old = {
            let owner = DesktopWorkspace::install(service, exit).unwrap();
            assert!(DesktopWorkspace::install(service, exit).is_none());
            assert!(DesktopWorkspace::generation().is_none());
            owner.0.attached.set(true);
            DesktopWorkspace::generation().unwrap()
        };
        assert!(DesktopWorkspace::generation().is_none());
        let owner = DesktopWorkspace::install(service, exit).unwrap();
        owner.0.attached.set(true);
        assert_ne!(DesktopWorkspace::generation().unwrap(), old);
        let isolated = crate::workspace::Workspace::default();
        DesktopWorkspace::will_terminate();
        assert!(DesktopWorkspace::generation().is_none());
        assert!(owner.0.application.workspace.stopping());
        assert!(!isolated.stopping());
    }

    #[test]
    fn relaunch_requires_its_own_vote_and_is_consumed_exactly_once() {
        thread_local! {static PLANS: RefCell<Vec<Relaunch>> = const { RefCell::new(Vec::new()) };}
        fn vote(op: i32) -> bool {
            if op == Exit::Queued as i32 {
                return DesktopWorkspace::should_terminate();
            }
            if op == Exit::Restart as i32 {
                let app = Desktop::current().unwrap();
                if let Some(plan) = app.take_restart() {
                    PLANS.with_borrow_mut(|p| p.push(plan));
                    assert!(app.take_restart().is_none());
                }
                return false;
            }
            op < Probe::Busy as i32
        }
        let owner = DesktopWorkspace::install(service, vote).unwrap();
        owner.0.attached.set(true);
        owner.0.application.trial.set(true);
        owner.0.request_restart(Relaunch {
            resume_trial: true,
            retry: Some("capture".into()),
        });
        assert!(owner.0.relaunch.borrow().is_none());
        owner.0.request_restart(Relaunch::default());
        let plans = PLANS.take();
        assert_eq!(plans.len(), 2);
        assert!(plans[0].resume_trial && plans[0].retry.as_deref() == Some("capture"));
        assert!(!plans[1].resume_trial && plans[1].retry.is_none());
        assert!(DesktopWorkspace::should_terminate());
        assert!(PLANS.take().is_empty());
    }

    #[test]
    fn a_live_transfer_or_failed_checkpoint_vetoes_exit_without_stopping_services() {
        thread_local! {static SAVED:Cell<bool>=const{Cell::new(false)};}
        fn prompt(step: i32) -> bool {
            if step == Exit::FlushPins as i32 {
                return SAVED.replace(true);
            }
            step == Exit::Confirm as i32
        }
        let owner = DesktopWorkspace::install(service, prompt).unwrap();
        owner.0.attached.set(true);
        DesktopWorkspace::start_services();
        let transfer = owner.0.application.library.begin_transfer();
        assert!(!DesktopWorkspace::should_terminate());
        assert!(!SAVED.get());
        drop(transfer);
        assert!(!DesktopWorkspace::should_terminate());
        assert!(!owner.0.application.workspace.stopping());
        assert!(DesktopWorkspace::should_terminate());
        assert!(owner.0.application.workspace.stopping());
    }

    #[test]
    fn native_vote_is_synchronous_restart_and_service_teardown_happen_once() {
        STEPS.take();
        VOTES.take();
        NESTED.set(true);
        let owner = DesktopWorkspace::install(service, exit).unwrap();
        DesktopWorkspace::start_services();
        assert!(STEPS.with_borrow(Vec::is_empty));
        owner.0.attached.set(true);
        DesktopWorkspace::start_services();
        DesktopWorkspace::start_services();
        let workspace = &owner.0.application.workspace;
        workspace.restart(|| assert!(DesktopWorkspace::should_terminate()));
        assert!(workspace.stopping());
        workspace.restart(|| panic!("restart after approval"));
        assert!(!NESTED.get());
        assert!(DesktopWorkspace::should_terminate());
        DesktopWorkspace::will_terminate();
        DesktopWorkspace::start_services();
        drop(owner);
        let steps = STEPS.take();
        let votes = VOTES.take();
        for op in [
            Service::BindKeys,
            Service::ReleaseKeys,
            Service::Unsubscribe,
        ] {
            assert_eq!(steps.iter().filter(|&&x| x == op as i32).count(), 1);
        }
        assert!(!votes.contains(&(Exit::FlushHistory as i32)));
        assert!(!steps.contains(&(Service::SavePins as i32)));
        assert!(DesktopWorkspace::application().is_none());
        for op in [Exit::Confirm, Exit::Restart] {
            assert_eq!(votes.iter().filter(|&&x| x == op as i32).count(), 1);
        }
    }
}
