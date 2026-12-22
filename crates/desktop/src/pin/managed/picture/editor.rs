//! A pin and its editor have different lifetimes. Route events by the
//! unique editor window, never by a pin that may already have reopened.
use super::*;
use crate::capture::{host, paint};
use andthen_application::markup::{Artwork, portable::Snapshot as Layers};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, OnceLock},
};

thread_local! {
    static WINDOWS: RefCell<HashMap<u64,u64>>=RefCell::default();
}

pub(super) struct Edit {
    window: u64,
    base: Arc<image::RgbaImage>,
    art: Artwork,
    session: Rc<pins::ImageSession>,
    queue: RefCell<Queue>,
    saved: Cell<u64>,
    pending: RefCell<Option<Task<()>>>,
}

impl Drop for Edit {
    fn drop(&mut self) {
        WINDOWS.with_borrow_mut(|m| m.remove(&self.window));
        self.pending.take();
        self.queue.get_mut().cancel();
        host::end(self.window);
    }
}

impl Edit {
    /// An uncommitted crop lives in the viewport rather than on the layer
    /// stack. Sampling, copying and forced checkpoints must see it too.
    fn state(&self) -> (u64, bool) {
        let (revision, unfinished) = self.art.edit_state();
        let cropping = andthen_application::markup::viewport::cropping(self.window);
        (revision, unfinished || cropping)
    }
    fn current(&self) -> bool {
        self.state() == (self.saved.get(), false)
    }
    fn live(&self) -> bool {
        WINDOWS.with_borrow(|m| m.contains_key(&self.window)) && self.session.active()
    }
}

fn find(id: u64) -> Option<(Rc<super::super::Display>, Rc<Edit>)> {
    let token = WINDOWS.with_borrow(|m| m.get(&id).copied())?;
    let d = get(token)?;
    let edit = d.decoder.get()?.edit.borrow().as_ref()?.clone();
    (edit.window == id).then_some((d, edit))
}

pub(crate) fn sample_edit(id: u64) -> bool {
    let Some((d, _)) = find(id) else { return false };
    super::super::command(d.main, "startSampling", "", "");
    true
}
pub(crate) fn dismiss_edit(id: u64) {
    if let Some((d, _)) = find(id)
        && let Some(c) = d.decoder.get()
    {
        c.dismiss(id, false)
    }
}
pub(crate) fn finish_edit(id: u64) -> bool {
    let Some((d, edit)) = find(id) else {
        return false;
    };
    let Some(c) = d.decoder.get() else {
        return false;
    };
    edit.pending.take();
    if edit.current() && edit.live() {
        c.dismiss(id, true);
        return true;
    }
    if c.schedule(&edit, true) {
        return true;
    }
    failed(true);
    false
}
pub(crate) fn changed_edit(id: u64) {
    let Some((d, e)) = find(id) else { return };
    let Some(c) = d.decoder.get() else { return };
    let state = e.state();
    let repaint = e.queue.borrow_mut().repaint(state);
    if repaint == Repaint::Unchanged {
        return;
    }
    e.pending.take();
    crate::recognition::pin_changed(&d.owner);
    c.sampling.invalidate();
    c.clear_samples();
    if repaint == Repaint::Encoding || state.1 || !e.live() {
        return;
    }
    if e.current() {
        c.request_sample();
        return;
    }
    e.pending.replace(Some(c.cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(60))
            .await;
        if let Some((d, current)) = find(id)
            && current.state() == state
            && let Some(codec) = d.decoder.get()
            && !current.current()
            && !codec.schedule(&current, false)
        {
            failed(false);
        }
    })));
}

impl Decoder {
    pub(super) fn open_editor(&self) -> bool {
        let current = self.edit.borrow().clone();
        if let Some(edit) = current {
            host::focus_editor(edit.window, true);
            return true;
        }
        if self.opening.get() {
            return true;
        }
        let Some(session) = pins::ImageSession::begin(&self.owner) else {
            return false;
        };
        let token = self.token;
        let bytes = session.original();
        let markup = session.markup();
        self.opening.set(true);
        self.cx
            .spawn(async move |cx| {
                let decoded = cx
                    .background_executor()
                    .spawn(async move { host::Decoded::read(&bytes, markup.as_deref()) })
                    .await;
                let Some(display) = get(token) else { return };
                let Some(decoder) = display.decoder.get() else {
                    return;
                };
                decoder.opening.set(false);
                if !session.active() || decoder.edit.borrow().is_some() {
                    return;
                }
                if !decoded.is_some_and(|pixels| decoder.prepare_editor(session, pixels)) {
                    post(Event::Feedback(label(
                        "无法编辑图片。",
                        "Unable to edit the image.",
                    )));
                }
            })
            .detach();
        true
    }
    fn prepare_editor(&self, session: Rc<pins::ImageSession>, image: host::Decoded) -> bool {
        let (base, art) = image.layers();
        let window = crate::overlay::reserve();
        if !host::mount_pin(window, art.clone(), base.clone()) {
            return false;
        }
        let state = art.edit_state();
        WINDOWS.with_borrow_mut(|m| m.insert(window, self.token));
        self.edit.replace(Some(Rc::new(Edit {
            window,
            base,
            art,
            session,
            saved: Cell::new(state.0),
            queue: RefCell::new(Queue::new(state)),
            pending: Default::default(),
        })));
        self.state.borrow_mut().editing = true;
        self.sampling.picture_changed();
        true
    }
    pub(super) fn preview_current(&self) -> bool {
        self.edit.borrow().as_ref().is_none_or(|e| e.current())
    }
    fn freeze(&self, edit: &Edit) -> Option<Arc<Frame>> {
        let (revision, unfinished) = edit.state();
        if unfinished || !edit.live() {
            return None;
        }
        if let Some(frame) = edit.queue.borrow().in_flight(revision) {
            return Some(frame);
        }
        // The worker receives immutable pixels and a frozen, Rust-owned
        // layer snapshot. No editor handle survives in the encoder.
        let frame = Arc::new(Frame {
            revision,
            source: edit.base.clone(),
            layers: edit.art.snapshot(false, false)?,
            result: OnceLock::new(),
        });
        (edit.live() && edit.state() == (revision, false)).then_some(frame)
    }

    fn schedule(&self, edit: &Edit, close: bool) -> bool {
        let Some(frame) = self.freeze(edit) else {
            return false;
        };
        let Some(weak) = edit.queue.borrow_mut().request(frame, close) else {
            return true;
        };
        let id = edit.window;
        self.cx
            .spawn(async move |cx| {
                let worker = weak.clone();
                cx.background_executor()
                    .spawn(async move {
                        if let Some(frame) = worker.upgrade() {
                            frame.encode();
                        }
                    })
                    .await;
                let Some(frame) = weak.upgrade() else { return };
                let Some((display, edit)) = find(id) else {
                    return;
                };
                let Some(codec) = display.decoder.get() else {
                    return;
                };
                let Some(close) = edit.queue.borrow_mut().complete(&frame, edit.state()) else {
                    return;
                };
                if !edit.live() {
                    return;
                }
                if !edit.current() && !codec.publish(&edit, &frame) {
                    failed(close);
                } else if close && edit.live() && edit.current() {
                    codec.dismiss(id, true);
                }
            })
            .detach();
        true
    }

    fn publish(&self, edit: &Edit, frame: &Frame) -> bool {
        let Some(image) = frame.encode() else {
            return false;
        };
        if !edit.live()
            || edit.state() != (frame.revision, false)
            || !edit
                .session
                .commit_shared(image.pixels.clone(), image.markup.clone())
        {
            return false;
        }
        edit.saved.set(frame.revision);
        crate::recognition::pin_changed(&self.owner);
        self.render();
        true
    }

    // Backup, quitting and sampling must see the latest settled pixels
    // before returning. Join an in-flight encoding instead of repeating it.
    pub(super) fn checkpoint(&self) -> bool {
        let Some(edit) = self.edit.borrow().clone() else {
            return true;
        };
        if edit.current() {
            return edit.live();
        }
        let Some(frame) = self.freeze(&edit) else {
            return false;
        };
        edit.pending.take();
        // Never dismiss a view on the sampling/backup call stack. If the
        // user also requested confirmation, the queued completion owns
        // close and will observe the already installed revision.
        self.publish(&edit, &frame) && edit.live() && edit.current()
    }
    fn dismiss(&self, id: u64, commit: bool) {
        if self.edit.borrow().as_ref().is_none_or(|e| e.window != id) {
            return;
        }
        let Some(edit) = self.edit.take() else { return };
        WINDOWS.with_borrow_mut(|m| m.remove(&id));
        edit.pending.take();
        edit.queue.borrow_mut().cancel();
        self.state.borrow_mut().editing = false;
        super::super::command(self.token, "stopSampling", "", "");
        if !commit && edit.saved.get() != 0 && !edit.session.revert() {
            post(Event::Feedback(label(
                "贴图已更改，无法还原标注。",
                "This pin changed. Its annotations could not be restored.",
            )));
        }
        if !commit && edit.saved.get() != 0 || !edit.current() {
            self.render()
        }
        self.sampling.picture_changed();
        crate::recognition::pin_changed(&self.owner);
        post(Event::Update(self.token));
    }
}

fn failed(close: bool) {
    post(Event::Feedback(if close {
        label(
            "未能保存标注，请重试。",
            "Could not save the annotations. Please try again.",
        )
    } else {
        label("无法更新标注预览。", "Unable to refresh annotations.")
    }));
}

/// Debounced redraws and user confirmations share one encoder per revision.
/// Only the exact job that is still active can publish or close an editor.
struct Queue {
    observed: (u64, bool),
    running: Option<Job>,
}

#[derive(Debug, PartialEq, Eq)]
enum Repaint {
    Unchanged,
    Encoding,
    Changed,
}

impl Queue {
    fn new(observed: (u64, bool)) -> Self {
        Self {
            observed,
            running: None,
        }
    }

    fn repaint(&mut self, state: (u64, bool)) -> Repaint {
        if self.observed == state {
            return Repaint::Unchanged;
        }
        self.observed = state;
        // Done may have finished an inline edit and requested its encode
        // before the deferred redraw even announces that revision.
        if self
            .running
            .as_ref()
            .is_some_and(|job| state == (job.frame.revision, false))
        {
            return Repaint::Encoding;
        }
        self.cancel();
        Repaint::Changed
    }

    fn in_flight(&self, revision: u64) -> Option<Arc<Frame>> {
        let frame = &self.running.as_ref()?.frame;
        (frame.revision == revision).then(|| frame.clone())
    }

    fn request(&mut self, frame: Arc<Frame>, close: bool) -> Option<std::sync::Weak<Frame>> {
        if let Some(job) = &mut self.running
            && Arc::ptr_eq(&job.frame, &frame)
        {
            job.close |= close;
            return None;
        }
        let weak = Arc::downgrade(&frame);
        self.running = Some(Job { frame, close });
        Some(weak)
    }

    fn cancel(&mut self) {
        self.running = None;
    }

    fn complete(&mut self, frame: &Arc<Frame>, state: (u64, bool)) -> Option<bool> {
        if !Arc::ptr_eq(&self.running.as_ref()?.frame, frame) {
            return None;
        }
        let job = self.running.take()?;
        (state == (frame.revision, false)).then_some(job.close)
    }
}

struct Job {
    frame: Arc<Frame>,
    close: bool,
}
struct Encoded {
    pixels: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
}
struct Frame {
    revision: u64,
    source: Arc<image::RgbaImage>,
    layers: Layers,
    result: OnceLock<Option<Encoded>>,
}
impl Frame {
    fn encode(&self) -> Option<&Encoded> {
        self.result
            .get_or_init(|| {
                let (pixels, markup) = self
                    .layers
                    .composite((*self.source).clone(), paint::stamp)?;
                Some(Encoded {
                    pixels: pixels.into(),
                    markup: markup.map(Into::into),
                })
            })
            .as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(revision: u64) -> Arc<Frame> {
        let source = Arc::new(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([30, 70, 130, 255]),
        ));
        let art =
            Artwork::restore(andthen_core::Point::new(16., 16.), None, paint::measure).unwrap();
        Arc::new(Frame {
            revision,
            source,
            layers: art.snapshot(false, false).unwrap(),
            result: OnceLock::new(),
        })
    }

    #[test]
    fn pin_preview_is_encoded_once_from_the_original() {
        let frame = frame(1);
        let result = frame.encode().unwrap();
        assert!(std::ptr::eq(result, frame.encode().unwrap()));
        assert_eq!(
            image::load_from_memory(&result.pixels).unwrap().to_rgba8(),
            *frame.source
        );
    }

    #[test]
    fn confirm_before_deferred_redraw_and_confirm_during_preview_each_close_once() {
        for confirm_first in [true, false] {
            let mut queue = Queue::new((6, true));
            let worker = queue.request(frame(7), confirm_first).unwrap();
            assert_eq!(queue.repaint((7, false)), Repaint::Encoding);
            let same = queue.in_flight(7).unwrap();
            assert!(queue.request(same, !confirm_first).is_none());
            let receipt = worker.upgrade().unwrap();
            assert_eq!(queue.complete(&receipt, (7, false)), Some(true));
            assert_eq!(queue.complete(&receipt, (7, false)), None);
        }
    }

    #[test]
    fn late_result_after_cancel_cannot_close_same_revision_replacement() {
        let mut queue = Queue::new((2, false));
        let obsolete = queue.request(frame(2), true).unwrap().upgrade().unwrap();
        queue.cancel();
        let preview = queue.request(frame(2), false).unwrap();
        assert_eq!(queue.complete(&obsolete, (2, false)), None);
        assert_eq!(
            queue.complete(&preview.upgrade().unwrap(), (2, false)),
            Some(false)
        );
    }

    #[test]
    fn new_crop_or_revision_invalidates_waiting_and_already_started_workers() {
        for state in [(3, true), (4, false)] {
            let mut queue = Queue::new((3, false));
            let waiting = queue.request(frame(3), true).unwrap();
            assert_eq!(queue.repaint(state), Repaint::Changed);
            assert!(waiting.upgrade().is_none());
            // A worker may return before the new redraw arrives.
            let mut queue = Queue::new((3, false));
            let worker = queue.request(frame(3), true).unwrap().upgrade().unwrap();
            assert_eq!(queue.complete(&worker, state), None);
            assert!(queue.in_flight(3).is_none());
        }
    }
}
