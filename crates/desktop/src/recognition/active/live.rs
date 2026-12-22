//! A capture surface keeps one reader for the lifetime of its native canvas.
//! An automatic probe is cancellable, never creates a window, and can only
//! supply results to a manual read of the same unchanged revision.
use super::{Action, Codes, Source, close, get, overlay, scanned, start};
use andthen_application::capture::edit::ReadIntent;
use andthen_application::{capture::scene::WeakLease, images::vision};
use andthen_core::Rect;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};

pub(crate) struct Scanner {
    read_device: Box<dyn Fn(u8, u32, super::Detection) -> vision::Cancel>,
    scene: WeakLease,
    revision: Cell<u64>,
    token: Cell<u64>,
    probe: Cell<u64>,
    cancel: RefCell<Option<vision::Cancel>>,
    codes: RefCell<Vec<(String, Rect)>>,
}
impl Scanner {
    pub(crate) fn new(
        scene: WeakLease,
        read: impl Fn(u8, u32, super::Detection) -> vision::Cancel + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            read_device: Box::new(read),
            scene,
            revision: Cell::new(0),
            token: Cell::new(0),
            probe: Cell::new(0),
            cancel: RefCell::default(),
            codes: RefCell::default(),
        })
    }
    pub(crate) fn visible(&self) -> bool {
        get(self.token.get()).is_some()
    }
    pub(crate) fn reset(&self) {
        self.stop();
        self.codes.borrow_mut().clear();
        self.dismiss();
    }
    pub(crate) fn sync(
        self: &Rc<Self>,
        update: &andthen_application::capture::scene::Refresh,
        attach: bool,
        revision: u64,
    ) {
        self.revision.set(revision);
        if attach || update.reads.cancel_text {
            self.dismiss();
        }
        if update.reads.restart_detection {
            self.stop();
            self.codes.borrow_mut().clear();
            let ticket = update.reads.ticket;
            if ticket != 0 {
                self.probe.set(ticket);
                overlay::defer_readout(Action::Probe(Rc::downgrade(self), ticket, update.delay_ms));
            }
        }
    }
    pub(crate) fn open(self: &Rc<Self>, anchor: Rect, qr: bool, intent: ReadIntent) -> bool {
        if qr {
            self.stop()
        }
        let Some((token, ticket)) = start(anchor, Source::Canvas(self.clone(), intent), qr) else {
            return false;
        };
        self.token.set(token);
        self.read(token, ticket, qr, 0);
        true
    }

    fn stop(&self) {
        self.probe.set(0);
        let previous = self.cancel.take();
        if let Some(cancel) = previous {
            cancel()
        }
    }
    pub(crate) fn dismiss(&self) {
        let token = self.token.get();
        if token != 0 {
            close(token)
        }
    }
    pub(super) fn closed(&self, token: u64) {
        if self.token.get() == token {
            self.token.set(0);
            if let Some(scene) = self.scene.upgrade() {
                scene.change().stop_reading();
            }
        }
    }
    pub(super) fn copied(&self) {
        if let Some(scene) = self.scene.upgrade() {
            crate::capture::host::recognition_changed(&scene, false);
        }
    }
    pub(super) fn read(&self, token: u64, ticket: u64, qr: bool, attempt: u32) {
        let Some(session) = get(token) else { return };
        let detected = if qr && attempt == 0 {
            self.codes.borrow().clone()
        } else {
            vec![]
        };
        let mode = if !qr {
            0
        } else if !detected.is_empty() {
            3
        } else {
            1
        };
        let cancel = (self.read_device)(
            mode,
            attempt,
            Box::new(move |mut result| {
                if !detected.is_empty()
                    && let Ok(reply) = &mut result
                    && reply.warning.is_empty()
                {
                    reply.codes = detected;
                }
                scanned(token, ticket, result)
            }),
        );
        if let Some(previous) = session.cancel.replace(Some(cancel)) {
            previous()
        }
    }
}
pub(super) fn probe(owner: Weak<Scanner>, ticket: u64, delay_ms: u32, cx: &mut gpui::App) {
    // A later revision cannot arm an old queued probe. Detach the short
    // timer with a weak reference, but own any expensive native work.
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(delay_ms.into()))
            .await;
        let Some(scanner) = owner.upgrade().filter(|s| s.probe.get() == ticket) else {
            return;
        };
        let cancel = (scanner.read_device)(
            2,
            0,
            Box::new(move |result| {
                let Some(active) = owner.upgrade().filter(|s| s.probe.get() == ticket) else {
                    return;
                };
                let Ok(Codes { codes, .. }) = result else {
                    return;
                };
                if codes.is_empty() {
                    return;
                }
                let Some(scene) = active.scene.upgrade() else {
                    return;
                };
                let show = scene.change().detected_codes(
                    ticket,
                    active.revision.get(),
                    active.token.get() != 0,
                );
                if let Some(show) = show {
                    active.codes.replace(codes);
                    crate::capture::host::recognition_changed(&scene, show);
                }
            }),
        );
        if scanner.probe.get() == ticket {
            scanner.cancel.replace(Some(cancel));
        } else {
            cancel()
        }
    })
    .detach()
}
