//! A capture surface owns a frozen desktop or an independent editor. A
//! ticket belongs to a single handoff, not just to the window. Native
//! callbacks may run synchronously, or arrive after returning to capture.
mod aim;
mod editors;
pub use aim::Focus;
pub use editors::Editors;
pub mod freeze;
pub mod keyboard;
pub mod movie;
mod nudge;
mod retake;
pub use retake::Retake;
pub mod pointer;
mod recovery;
pub mod route;
mod surface;
use super::delivery::Destination;
use andthen_core::{
    Rect,
    graphics::{
        recognition::{ReadEffects, ReadState},
        session::Work,
    },
};
use pointer::Gesture;
pub use surface::PinsChange;

#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
enum Phase {
    #[default]
    Ready,
    Freezing {
        repeat: bool,
    },
    Window,
    Encoding,
    Publishing,
    Delivering,
    Selecting,
    Refreshing,
    Recomposing,
    Relocating,
    Recording,
}

// Only desktop acquisitions reserve the global capture shortcut. Editors
// remain independent, including while a display is being captured.
thread_local! {
    static CAPTURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn capturing() -> bool {
    CAPTURES.get() != 0
}

enum Session {
    Desktop,
    Editor,
}
impl Session {
    fn desktop() -> Self {
        CAPTURES.set(CAPTURES.get() + 1);
        Self::Desktop
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if matches!(self, Self::Desktop) {
            CAPTURES.set(CAPTURES.get() - 1);
        }
    }
}

/// Full-resolution original and editable document. The scene owns the active
/// session. A stale render cannot request a sample or refresh its replacement.
pub struct EditorSession {
    pub art: crate::markup::Artwork,
    pub base: std::sync::Arc<image::RgbaImage>,
    pub scene: WeakLease,
}
impl EditorSession {
    fn active(&self) -> Option<std::rc::Rc<dyn EditorPort>> {
        let scene = self.scene.upgrade()?;
        let state = scene.read();
        if !std::ptr::eq(state.document.as_deref()?, self) {
            return None;
        }
        state.editor_port.clone()
    }
    pub fn sample(&self, token: u64) -> bool {
        self.active().is_some_and(|port| port.request_sample(token))
    }
    pub fn sync(&self, attach: bool) {
        if let Some(port) = self.active() {
            port.changed(attach)
        }
    }
}

/// Presentation, gesture feedback and device tasks bound to one document.
pub trait EditorPort {
    fn changed(&self, _attach: bool) {}
    fn request_sample(&self, _token: u64) -> bool {
        false
    }
    fn synchronize(&self, _update: &Refresh, _attach: bool, _revision: u64) {}
    fn retire(&self) {
        self.dismiss()
    }
    fn visible(&self) -> bool;
    fn deliver(self: std::rc::Rc<Self>, command: Destination) -> bool;
    fn dismiss(&self);
    fn open(
        self: std::rc::Rc<Self>,
        anchor: Rect,
        qr: bool,
        intent: super::edit::ReadIntent,
    ) -> bool;
}

#[derive(Default)]
pub struct Scene {
    pub(super) edit: Option<super::edit::Edit>,
    pub(super) origin: Option<String>,
    live_origin: Option<String>,
    pub(crate) displays: Vec<super::region::Display>,
    pub(crate) original: Option<super::region::Region>,
    active: Option<Session>,
    suspended: bool,
    ticket: u64,
    phase: Phase,
    review: Option<std::rc::Rc<Review>>,
    selection: Rect,
    pointer: Gesture,
    aim: aim::Aim,
    surface: surface::Surface,
    serial: u64,
    reads: ReadState,
    owner: std::rc::Weak<Editors>,
    document: Option<std::rc::Rc<EditorSession>>,
    editor_port: Option<std::rc::Rc<dyn EditorPort>>,
    detected: bool,
    masked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Effect {
    Ignore,
    Accepted,
    Freeze,
    Install,
    Repeat,
    Recover,
    Encode,
    Publish,
    Edit,
    Close,
    CloseAndEdit,
    Resume,
    Record,
    SelectFirst,
    FinishEdits,
    LayoutChanged,
    Read,
    ShowCodes,
    MissingCodes,
    CopyText,
    NoText,
    ReadError,
    Detect,
    DetectQuietly,
    PinsUnavailable,
    Recompose,
}

#[repr(C)]
pub struct Reply {
    ticket: u64,
    effect: Effect,
    work: Work,
    active: bool,
    suspended: bool,
    reading: bool,
    dragging: bool,
    historical: bool,
    picking: bool,
    pins: bool,
}

// Fixed request codes mirror Capture.h. Unknown platform input is ignored.
mod event {
    pub const EDITOR: u32 = 1;
    pub const START: u32 = 2;
    pub const LAST: u32 = 3;
    pub const FROZEN: u32 = 4;
    pub const FAILED: u32 = 5;
    pub const WINDOW: u32 = 6;
    pub const PIXELS: u32 = 7;
    pub const ENCODED: u32 = 8;
    pub const WINDOW_ERROR: u32 = 9;
    pub const CLICK: u32 = 10;
    pub const SAVED: u32 = 11;
    pub const RECORD: u32 = 12;
    pub const BACK: u32 = 13;
    pub const LEAVE: u32 = 14;
    pub const COMMIT: u32 = 15;
    pub const RELEASE: u32 = 16;
    pub const SUSPEND: u32 = 17;
    pub const RESUME: u32 = 18;
    pub const CLOSE: u32 = 19;
    pub const OCR: u32 = 20;
    pub const QR: u32 = 21;
    pub const STOP_TEXT: u32 = 22;
    pub const OWNS: u32 = 23;
    pub const TEXT_VALID: u32 = 24;
    pub const CODES_VALID: u32 = 25;
    pub const TEXT: u32 = 26;
    pub const TEXT_ERROR: u32 = 27;
    pub const CODES: u32 = 28;
    pub const DETACH: u32 = 29;
    pub const ABORT_DRAG: u32 = 30;
    pub const PICKER: u32 = 31;
    pub const END_PICKER: u32 = 32;
    pub const PINS: u32 = 33;
    pub const RECOMPOSED: u32 = 34;
    pub const RECOMPOSE_FAILED: u32 = 35;
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Request {
    event: u32,
    ticket: u64,
    revision: u64,
    editable: bool,
    pins: bool,
    cropping: bool,
    stale: bool,
    has_result: bool,
    visible: bool,
    quiet: bool,
    option: bool,
}

/// Shared by a thumbnail and its one acquisition. The scene is the sole
/// strong owner, so starting another capture invalidates any late click.
#[derive(Default)]
pub struct Review(std::cell::Cell<ReviewPhase>);
#[derive(Clone, Copy, Default, PartialEq)]
enum ReviewPhase {
    #[default]
    Unclaimed,
    Writing,
    Requested,
    Ready,
    AwaitingOpen,
    Opened,
}
impl Review {
    pub(super) fn claim(&self) -> bool {
        if self.0.get() != ReviewPhase::Unclaimed {
            return false;
        }
        self.0.set(ReviewPhase::Writing);
        true
    }
    pub(super) fn settle(&self) -> bool {
        let open = self.0.get() == ReviewPhase::Requested;
        self.0.set(if open {
            ReviewPhase::AwaitingOpen
        } else {
            ReviewPhase::Ready
        });
        open
    }
    pub(super) fn take(&self, click: bool) -> bool {
        use ReviewPhase::*;
        match (self.0.get(), click) {
            (Unclaimed | Writing, true) => {
                self.0.set(Requested);
                false
            }
            (Ready, true) | (AwaitingOpen, false) => {
                self.0.set(Opened);
                true
            }
            _ => false,
        }
    }
}
/// A handoff never retargets a stale selection or falls back to recording
/// the area behind a missing window.
#[derive(Clone, Copy, Debug)]
pub struct RecordingTarget {
    pub bounds: Rect,
    pub window: Option<(u32, i32)>,
}
impl Scene {
    pub fn review(&self, ticket: u64) -> Option<(std::rc::Weak<Review>, Option<String>)> {
        if self.ticket != ticket || self.phase != Phase::Publishing {
            return None;
        }
        Some((
            std::rc::Rc::downgrade(self.review.as_ref()?),
            self.live_origin.clone(),
        ))
    }
    pub fn gesture_active(&self) -> bool {
        self.pointer.dragging()
    }

    pub fn edit(&self) -> Option<&super::edit::Edit> {
        self.edit.as_ref()
    }

    /// In an independent editor the selection describes the viewport, not
    /// the screen area that supplied the pixels.
    pub(super) fn desktop_selection(&self) -> Option<Rect> {
        matches!(self.active, Some(Session::Desktop)).then_some(self.selection)
    }

    pub fn toolbar(&self) -> (bool, bool) {
        (self.work().busy || self.suspended, self.detected)
    }

    /// Receive an automatic reader result on the original scene. A retired
    /// probe must never populate the cache for a later selection.
    pub fn detected_codes(&mut self, ticket: u64, revision: u64, quiet: bool) -> Option<bool> {
        let effect = self.control(Request {
            event: event::CODES,
            ticket,
            revision,
            quiet,
            editable: true,
            has_result: true,
            ..Default::default()
        });
        match effect {
            Effect::Detect => Some(true),
            Effect::DetectQuietly => Some(false),
            _ => None,
        }
    }

    pub fn revision(&self) -> u64 {
        self.reads.revision()
    }

    pub fn stop_reading(&mut self) {
        self.reads.text = 0;
    }

    fn next(&mut self, phase: Phase) {
        self.ticket = self.ticket.wrapping_add(1).max(1);
        self.phase = phase;
    }

    fn work(&self) -> Work {
        let acquiring = matches!(self.phase, Phase::Window | Phase::Encoding);
        Work {
            capturing: acquiring,
            busy: acquiring
                || matches!(
                    self.phase,
                    Phase::Publishing
                        | Phase::Delivering
                        | Phase::Selecting
                        | Phase::Refreshing
                        | Phase::Recomposing
                        | Phase::Relocating
                ),
        }
    }

    fn control(&mut self, r: Request) -> Effect {
        use Effect::*;
        let current = self.ticket != 0 && r.ticket == self.ticket;
        let ready = self.phase == Phase::Ready && !self.suspended;
        let available = ready && !self.pointer.dragging() && !r.cropping;
        let editing = available && !self.picking();
        use event::*;
        match r.event {
            // A standalone editor has no desktop or permission request.
            EDITOR if ready && self.active.is_none() => {
                self.surface.historical = true;
                self.active = Some(Session::Editor);
                self.edit = None;
                self.review = None;
                Accepted
            }
            START | LAST if ready && self.active.is_none() => {
                self.origin = None;
                self.aim.begin(r.option);
                self.surface.pins = keyboard::include_pins(r.pins);
                self.active = Some(Session::desktop());
                self.review = None;
                self.next(Phase::Freezing {
                    repeat: r.event == LAST,
                });
                Freeze
            }
            FROZEN | FAILED if current && matches!(self.phase, Phase::Freezing { .. }) => {
                let phase = self.phase;
                self.phase = Phase::Ready;
                if r.event == FAILED {
                    Recover
                } else if matches!(phase, Phase::Freezing { repeat: true }) {
                    Repeat
                } else {
                    Install
                }
            }
            // A cancelled native acquisition may still produce an image. The
            // encode and publication must each belong to the same acquisition.
            WINDOW if ready => {
                self.review = None;
                self.live_origin = self.window_origin();
                self.next(Phase::Window);
                Accepted
            }
            PIXELS if current && self.phase == Phase::Window => {
                self.phase = Phase::Encoding;
                Encode
            }
            ENCODED if current && self.phase == Phase::Encoding => {
                self.phase = Phase::Publishing;
                self.review = Some(Default::default());
                Publish
            }
            WINDOW_ERROR if current && self.work().capturing => {
                self.phase = Phase::Ready;
                if r.stale { LayoutChanged } else { Recover }
            }
            CLICK if current && self.review.as_ref().is_some_and(|review| review.take(true)) => {
                Edit
            }
            SAVED if current && self.phase == Phase::Publishing => {
                let Some(review) = &self.review else {
                    return Ignore;
                };
                self.phase = Phase::Ready;
                if review.settle() { CloseAndEdit } else { Close }
            }
            // Native text composition can re-enter the editor. Ask for it
            // only for an available action, and re-evaluate all guards after
            // composition completes, before taking ownership of the work.
            COMMIT | DETACH | OCR | QR if editing && !r.editable => FinishEdits,
            DETACH if editing && self.selection.width > 0. && self.selection.height > 0. => {
                Accepted
            }
            ABORT_DRAG => {
                self.aim.reset_drag();
                self.pointer = Gesture::Idle;
                Accepted
            }
            PICKER | PINS if available && !r.editable => FinishEdits,
            PICKER if available && (self.historical() || !self.rasters().is_empty()) => {
                self.surface.picking = !self.surface.picking;
                if self.surface.picking {
                    self.aim.reset_drag();
                }
                self.reads.text = 0;
                Accepted
            }
            END_PICKER => {
                self.surface.picking = false;
                Accepted
            }
            PINS if available => self.toggle_pins(),
            RECOMPOSED | RECOMPOSE_FAILED if self.phase == Phase::Recomposing => {
                if r.event == RECOMPOSE_FAILED {
                    self.surface.pins = !self.surface.pins;
                }
                self.phase = Phase::Ready;
                Accepted
            }
            // A recording chooser borrows the original canvas and must
            // yield it back exactly once, even if it calls back reentrantly.
            RECORD if editing && !self.historical() => {
                if self.selection.width <= 0. || self.selection.height <= 0. {
                    return SelectFirst;
                }
                if !r.editable {
                    return FinishEdits;
                }
                if r.stale {
                    return LayoutChanged;
                }
                self.reads.text = 0;
                self.next(Phase::Recording);
                self.suspended = true;
                Record
            }
            BACK | LEAVE if current && self.phase == Phase::Recording => {
                self.phase = Phase::Ready;
                self.suspended = false;
                if r.event == BACK { Resume } else { Close }
            }
            COMMIT if editing => {
                self.reads.text = 0;
                self.next(Phase::Delivering);
                Accepted
            }
            RELEASE if self.phase == Phase::Delivering => {
                self.phase = Phase::Ready;
                Accepted
            }
            SUSPEND => {
                self.suspended = true;
                Accepted
            }
            RESUME if self.phase == Phase::Ready => {
                self.suspended = false;
                Resume
            }
            CLOSE
                if !self.work().busy
                    || self.work().capturing
                    || matches!(
                        self.phase,
                        Phase::Selecting | Phase::Recomposing | Phase::Refreshing
                    ) =>
            {
                self.aim = aim::Aim::default();
                self.surface = Default::default();
                self.original = None;
                self.displays.clear();
                self.active = None;
                self.edit = None;
                self.detected = false;
                self.masked = false;
                self.phase = Phase::Ready;
                self.suspended = false;
                self.selection = Rect::default();
                self.pointer = Gesture::Idle;
                self.reads.text = 0;
                self.reads.codes = 0;
                Close
            }
            OCR if editing => {
                if self.reads.begin() != 0 {
                    Read
                } else {
                    Ignore
                }
            }
            QR if editing => {
                self.reads.text = 0;
                if !r.visible {
                    return MissingCodes;
                }
                self.reads.codes = 0;
                ShowCodes
            }
            STOP_TEXT => {
                self.reads.text = 0;
                Accepted
            }
            OWNS if self.reads.text != 0 && self.reads.text == r.ticket => Accepted,
            TEXT_VALID | CODES_VALID
                if self
                    .reads
                    .accepts(r.ticket, r.revision, r.event == CODES_VALID) =>
            {
                Accepted
            }
            TEXT | TEXT_ERROR if self.reads.accepts(r.ticket, r.revision, false) => {
                if r.event == TEXT_ERROR {
                    ReadError
                } else if !r.visible {
                    Ignore
                } else if r.has_result {
                    CopyText
                } else {
                    NoText
                }
            }
            CODES
                if r.has_result && r.editable && self.reads.accepts(r.ticket, r.revision, true) =>
            {
                self.detected = true;
                if !editing
                    || r.quiet
                    || self.reads.text != 0
                    || self.edit().is_some_and(|e| e.receipt_revision().is_some())
                {
                    DetectQuietly
                } else {
                    Detect
                }
            }
            _ => Ignore,
        }
    }

    fn drive(&mut self, request: Request) -> Reply {
        let effect = self.control(request);
        Reply {
            ticket: if effect == Effect::Read {
                self.reads.text
            } else {
                self.ticket
            },
            effect,
            work: self.work(),
            active: self.active.is_some(),
            suspended: self.suspended,
            reading: self.reads.text != 0,
            dragging: self.pointer.dragging(),
            historical: self.historical(),
            picking: self.picking(),
            pins: self.pins(),
        }
    }
}

/// The workspace owns the reusable desktop and independent editors. Each
/// acquisition has its own ticket. Never hold a scene borrow across a
/// dispatch to a device or GPUI.
#[derive(Clone, Default)]
pub struct Lease(std::rc::Rc<std::cell::RefCell<Scene>>);

/// Device and renderer callbacks cannot prolong an editing session.
#[derive(Clone)]
pub struct WeakLease(std::rc::Weak<std::cell::RefCell<Scene>>);
impl WeakLease {
    pub fn upgrade(&self) -> Option<Lease> {
        self.0.upgrade().map(Lease)
    }
}
impl Lease {
    /// All toolbar, keyboard and retry requests use the same guard. Native
    /// work can synchronously re-enter the scene, so release guards first.
    pub fn submit(&self, command: impl Into<Destination>) -> bool {
        let Some(port) = self.read().editor_port.clone() else {
            return false;
        };
        if self.change().control(Request {
            event: event::COMMIT,
            editable: true,
            ..Default::default()
        }) != Effect::Accepted
        {
            return false;
        }
        port.dismiss();
        if port.deliver(command.into()) {
            return true;
        }
        self.release_delivery();
        false
    }

    pub fn dismiss_readout(&self) {
        let port = {
            let mut live = self.change();
            live.stop_reading();
            live.editor_port.clone()
        };
        if let Some(port) = port {
            port.dismiss();
        }
    }

    /// Resolve visibility before notifying the native drawing device. A
    /// reentrant release can never resume an editor that has been retired.
    pub fn presentation(&self, op: super::Operation) -> Option<super::Operation> {
        use super::Operation::*;
        let mut s = self.change();
        s.active.as_ref()?;
        match op {
            Suspend if s.phase == Phase::Delivering => s.suspended = true,
            Release if s.phase == Phase::Delivering => s.phase = Phase::Ready,
            Recover if s.phase == Phase::Ready => s.suspended = false,
            PinClose if s.historical() => return Some(Close),
            RetainFocus | PinClose | Close if s.phase == Phase::Ready => (),
            _ => return None,
        }
        Some(op)
    }

    pub fn release_delivery(&self) {
        self.change().control(Request {
            event: event::RELEASE,
            ..Default::default()
        });
    }

    pub fn prepare_crop(&self) -> bool {
        let (reader, edit) = {
            let mut scene = self.change();
            if !scene.historical()
                || scene.phase != Phase::Ready
                || scene.suspended
                || scene.picking()
                || scene.gesture_active()
            {
                return false;
            }
            scene.stop_reading();
            (scene.editor_port.clone(), scene.edit.clone())
        };
        if let Some(reader) = reader {
            reader.dismiss();
        }
        if let Some(edit) = edit {
            edit.dismiss_receipt();
        }
        true
    }

    pub fn can_detach(&self) -> bool {
        self.change().control(Request {
            event: event::DETACH,
            editable: true,
            ..Default::default()
        }) == Effect::Accepted
    }
    /// Only a fresh raster device can acquire an independent editor.
    pub fn activate_editor(&self) -> bool {
        self.change().control(Request {
            event: event::EDITOR,
            ..Default::default()
        }) == Effect::Accepted
    }

    /// Set the publication baseline before the first GPUI frame. Never
    /// replace the identity of a mounted or already-interactive editor.
    pub fn install_editor(&self, edit: super::edit::Edit) -> bool {
        let mut scene = self.change();
        if !matches!(scene.active, Some(Session::Editor))
            || scene.edit.is_some()
            || scene.document.is_some()
        {
            return false;
        }
        scene.edit = Some(edit);
        true
    }

    pub fn downgrade(&self) -> WeakLease {
        WeakLease(std::rc::Rc::downgrade(&self.0))
    }

    pub fn editor(&self) -> Option<std::rc::Rc<EditorSession>> {
        self.read().document.clone()
    }

    /// Replace the source for a fresh crop or pin composition. The artwork
    /// may be shared with a previous crop, but late device work may not.
    pub fn install_document(
        &self,
        art: crate::markup::Artwork,
        base: std::sync::Arc<image::RgbaImage>,
    ) -> std::rc::Rc<EditorSession> {
        let document = std::rc::Rc::new(EditorSession {
            art,
            base,
            scene: self.downgrade(),
        });
        let old = {
            let mut scene = self.change();
            scene.document = Some(document.clone());
            scene.editor_port.take()
        };
        if let Some(old) = old {
            old.retire()
        }
        document
    }

    /// Rebinding a renderer keeps the original, history, and active text lease.
    pub fn bind_editor(&self, editor: std::rc::Rc<dyn EditorPort>) {
        let old = self.change().editor_port.replace(editor);
        if let Some(old) = old {
            old.retire()
        }
    }

    fn unbind_editor(&self) {
        let (old, owner) = {
            let mut scene = self.change();
            scene.document = None;
            (scene.editor_port.take(), std::mem::take(&mut scene.owner))
        };
        if let Some(owner) = owner.upgrade() {
            owner.remove(self)
        }
        if let Some(old) = old {
            old.retire()
        }
    }

    /// Resolve against the current editor again after dismissing an old
    /// popup. Dismissal may synchronously cancel the previous read.
    pub fn recognize(&self, anchor: Rect, qr: bool) -> bool {
        let Some(reader) = self.read().editor_port.clone() else {
            return false;
        };
        reader.dismiss();
        let edit = {
            let mut scene = self.change();
            let Some(edit) = scene.edit.clone() else {
                return false;
            };
            let effect = scene.control(Request {
                event: if qr { event::QR } else { event::OCR },
                visible: true,
                editable: true,
                ..Default::default()
            });
            if !matches!(effect, Effect::Read | Effect::ShowCodes) {
                return false;
            }
            edit
        };
        edit.dismiss_receipt();
        if reader.open(anchor, qr, edit.read_intent()) {
            return true;
        }
        self.change().stop_reading();
        false
    }

    pub fn read(&self) -> std::cell::Ref<'_, Scene> {
        self.0.borrow()
    }

    pub fn change(&self) -> std::cell::RefMut<'_, Scene> {
        self.0.borrow_mut()
    }

    #[cfg(test)]
    pub(super) fn can_change(&self) -> bool {
        self.0.try_borrow_mut().is_ok()
    }

    pub fn same(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Lease {
    pub fn editor_frame(&self, frame: Rect) {
        let mut s = self.change();
        if matches!(s.active, Some(Session::Editor))
            && frame.width > 0.
            && frame.height > 0.
            && [frame.x, frame.y, frame.width, frame.height]
                .into_iter()
                .all(f64::is_finite)
        {
            accept(&mut s, frame);
        }
    }

    /// The editor window is permanently gone, even if the OS closed it while
    /// an accepted write was still in flight. A Commit owns its own input and
    /// receipt, so removing the presentation must not abandon or repeat it.
    pub fn release_editor(&self) {
        if !self.retire() && matches!(self.read().active, Some(Session::Editor)) {
            self.unbind_editor();
        }
    }

    pub fn retire(&self) -> bool {
        if self.change().control(Request {
            event: event::CLOSE,
            ..Default::default()
        }) != Effect::Close
        {
            return false;
        }
        self.unbind_editor();
        true
    }
}

impl Lease {
    /// Unwind just the frontmost layer. Neither a draft, a readout nor a
    /// failed copy should close the selection behind it.
    pub fn escape(
        &self,
        menu: bool,
        crop: bool,
        text: bool,
        tool: bool,
        cancel: bool,
    ) -> andthen_core::graphics::session::Dismiss {
        use andthen_core::graphics::session::{Dismiss, Layers};
        let port = self.read().editor_port.clone();
        let recognition = port.as_ref().is_some_and(|reader| reader.visible());
        let (decision, edit) = {
            let scene = self.read();
            let layers = Layers {
                menu,
                recognition,
                crop,
                text,
                tool,
                retry: scene.edit().is_some_and(super::edit::Edit::retry_visible),
                picker: scene.picking(),
                drag: scene.gesture_active(),
            };
            (
                scene.work().escape(layers, cancel && !scene.picking()),
                scene.edit.clone(),
            )
        };
        match decision {
            Dismiss::Recognition => {
                if let Some(reader) = port {
                    reader.dismiss()
                }
            }
            Dismiss::Feedback => {
                if let Some(edit) = edit {
                    edit.dismiss_receipt()
                }
            }
            Dismiss::Drag => {
                self.change().control(Request {
                    event: event::ABORT_DRAG,
                    ..Default::default()
                });
            }
            _ => {}
        }
        decision
    }
}
#[repr(C)]
pub struct Refresh {
    pub reads: ReadEffects,
    pub delay_ms: u32,
    pub show_mask: bool,
    pub clear_message: bool,
}

impl Lease {
    pub fn sync_editor(
        &self,
        revision: u64,
        editing: bool,
        attach: bool,
        masked: bool,
        showing_mask: bool,
    ) -> Refresh {
        let lease = self;
        let refresh = sync(
            &mut lease.change(),
            revision,
            editing,
            attach,
            masked,
            showing_mask,
        );
        let edit = lease.read().edit.clone();
        if !attach
            && refresh.reads.changed
            && let Some(edit) = edit
        {
            edit.changed(revision as i64);
        }
        let port = lease.read().editor_port.clone();
        if let Some(port) = port {
            port.synchronize(&refresh, attach, revision);
        }
        refresh
    }
}

fn sync(
    scene: &mut Scene,
    revision: u64,
    editing: bool,
    attach: bool,
    masked: bool,
    showing_mask: bool,
) -> Refresh {
    // A new desktop selection owns its own copy policy. An independent
    // editor instead keeps the opening or transferred publication baseline.
    if attach && (!scene.historical() || scene.edit.is_none()) {
        scene.edit = Some(super::edit::Edit::default());
    }
    let reads = scene.reads.synchronize(revision, editing, attach);
    if reads.restart_detection {
        scene.detected = false;
    }
    let show_mask = reads.changed && masked && !scene.masked;
    if attach || reads.changed {
        scene.masked = masked;
    }
    let clear_message = reads.changed && !show_mask && (!masked || !showing_mask);
    Refresh {
        reads,
        delay_ms: 350,
        show_mask,
        clear_message,
    }
}

pub(super) fn accept(scene: &mut Scene, rect: Rect) {
    // An independent editor can present a new tile during a stroke. A
    // geometry refresh of that same surface must not end the stroke.
    if scene.selection != rect {
        scene.selection = rect;
        if !matches!(scene.pointer, Gesture::Mark) {
            scene.pointer = Gesture::Idle;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::{event::*, *};
    use Effect::*;

    fn input(event: u32, ticket: u64) -> Request {
        Request {
            event,
            ticket,
            editable: true,
            visible: true,
            ..Default::default()
        }
    }

    #[test]
    fn each_window_binds_its_own_edit_before_mount_even_in_reverse_order() {
        use crate::capture::edit::Edit;
        let a = Lease::default();
        let b = Lease::default();
        let first = Edit::default();
        let second = Edit::default();
        assert!(!a.install_editor(first.clone()));
        assert_eq!(a.change().control(input(EDITOR, 0)), Accepted);
        assert_eq!(b.change().control(input(EDITOR, 0)), Accepted);
        assert!(b.install_editor(second.clone()));
        assert!(a.install_editor(first.clone()));
        assert!(!a.install_editor(second.clone()));
        a.sync_editor(0, false, true, false, false);
        b.sync_editor(0, false, true, false, false);
        assert!(a.read().edit().unwrap().same_edit(&first));
        assert!(b.read().edit().unwrap().same_edit(&second));
        assert_eq!(a.change().control(input(CLOSE, 0)), Close);
        assert!(!a.install_editor(second.clone()));
        assert!(b.read().edit().unwrap().same_edit(&second));
    }

    #[test]
    fn reader_reentry_does_not_replace_new_reads_or_publish_stale_codes() {
        use crate::capture::edit::ReadIntent;
        use std::rc::Rc;
        struct Reader(Lease);
        impl EditorPort for Reader {
            fn visible(&self) -> bool {
                self.0.read().reads.text != 0
            }
            fn deliver(self: Rc<Self>, command: Destination) -> bool {
                assert!(!self.0.submit(command.clone()));
                !matches!(command, Destination::Command(0))
            }
            fn dismiss(&self) {
                self.0.change().stop_reading();
            }
            fn open(self: Rc<Self>, _: Rect, qr: bool, intent: ReadIntent) -> bool {
                if qr {
                    return false;
                }
                assert!(self.0.read().reads.text != 0);
                intent.copied();
                true
            }
        }
        let scene = Lease::default();
        let reader: Rc<dyn EditorPort> = Rc::new(Reader(scene.clone()));
        let weak = Rc::downgrade(&reader);
        scene.bind_editor(reader);
        let first = scene.sync_editor(1, false, true, false, false);
        assert!(scene.recognize(Rect::default(), false));
        assert!(scene.read().edit().unwrap().copied_text());
        assert_eq!(
            scene.change().detected_codes(first.reads.ticket, 1, false),
            Some(false)
        );
        use andthen_core::graphics::session::Dismiss;
        assert_eq!(
            scene.escape(true, false, false, false, false),
            Dismiss::Menu
        );
        assert_eq!(
            scene.escape(false, true, false, false, false),
            Dismiss::Recognition
        );
        assert_eq!(
            scene.escape(false, true, false, false, false),
            Dismiss::Crop
        );
        assert!(!scene.recognize(Rect::default(), true));
        assert_eq!(scene.read().reads.text, 0);
        let next = scene.sync_editor(2, false, true, false, false);
        assert_eq!(
            scene.change().detected_codes(first.reads.ticket, 1, false),
            None
        );
        assert_eq!(
            scene.change().detected_codes(next.reads.ticket, 2, false),
            Some(true)
        );
        assert!(!scene.read().edit().unwrap().copied_text());
        assert!(!scene.submit(0));
        assert!(scene.submit(1));
        assert!(!scene.submit(1));
        scene.release_delivery();
        assert!(weak.upgrade().is_some());
        scene.unbind_editor();
        assert!(weak.upgrade().is_none());
        assert!(!scene.recognize(Rect::default(), false));
    }

    #[test]
    fn device_geometry_cannot_replace_a_selection_or_interrupt_delivery() {
        use crate::capture::Operation;
        let scene = Lease::default();
        let rect = Rect::new(-30., 5., 200., 100.);
        scene.editor_frame(rect);
        assert_eq!(scene.read().selection(), Rect::default());
        assert!(scene.activate_editor());
        scene.editor_frame(rect);
        assert_eq!(scene.read().selection(), rect);
        assert_eq!(scene.read().desktop_selection(), None);
        scene.change().control(input(COMMIT, 0));
        assert_eq!(
            scene.presentation(Operation::Suspend),
            Some(Operation::Suspend)
        );
        assert!(scene.read().suspended);
        assert!(!scene.retire());
        assert_eq!(scene.presentation(Operation::Recover), None);
        assert_eq!(
            scene.presentation(Operation::Release),
            Some(Operation::Release)
        );
        assert_eq!(
            scene.presentation(Operation::Recover),
            Some(Operation::Recover)
        );
        assert!(!scene.read().suspended);
        assert_eq!(
            scene.presentation(Operation::PinClose),
            Some(Operation::Close)
        );
        assert!(scene.retire());
        assert_eq!(scene.presentation(Operation::Recover), None);
    }

    #[test]
    fn detached_selection_retains_its_own_copy_intent_until_editor_close() {
        let mut desktop = Scene::default();
        let mut editor = Scene::default();
        sync(&mut desktop, 1, false, true, false, false);
        let receipt = desktop.edit().unwrap().read_intent();
        receipt.copied();
        assert_eq!(editor.control(input(EDITOR, 0)), Accepted);
        desktop.transfer_to(&mut editor);
        sync(&mut editor, 1, false, true, false, false);
        sync(&mut desktop, 2, false, true, false, false);
        assert!(receipt.current());
        assert!(editor.edit().unwrap().copied_text());
        assert!(!desktop.edit().unwrap().copied_text());
        assert_eq!(editor.control(input(CLOSE, 0)), Close);
        assert!(!receipt.current());
    }

    #[test]
    fn editors_do_not_reserve_the_capture_shortcut() {
        let mut editor = Scene::default();
        assert_eq!(editor.control(input(EDITOR, 0)), Accepted);
        assert!(!capturing());
        let mut desktop = Scene::default();
        assert_eq!(desktop.control(input(START, 0)), Freeze);
        assert!(capturing());
        assert_eq!(desktop.control(input(CLOSE, 0)), Close);
        assert!(!capturing());
        assert_eq!(desktop.control(input(LAST, 0)), Freeze);
        drop(desktop);
        assert!(!capturing());
    }

    #[test]
    fn transfer_keeps_the_origin_even_when_another_request_is_rejected() {
        use super::freeze::{Freeze as Capture, Mode};
        let start = |scene: &Lease, name: Option<&str>| {
            Capture::begin(
                scene.clone(),
                Mode::Select,
                name.map(str::to_owned),
                false,
                vec![],
            )
        };
        let scene = Lease::default();
        let nested = Lease::default();
        let mut editor = Scene::default();
        let _first = start(&scene, Some("first")).unwrap();
        let _nested = start(&nested, Some("nested")).unwrap();
        assert_eq!(nested.read().origin.as_deref(), Some("nested"));
        assert!(start(&scene, Some("late")).is_none());
        scene.read().transfer_to(&mut editor);
        assert_eq!(editor.origin.as_deref(), Some("first"));
        assert_eq!(scene.change().control(input(CLOSE, 0)), Close);
        let _next = start(&scene, None).unwrap();
        assert!(scene.read().origin.is_none());
        assert_eq!(editor.origin.as_deref(), Some("first"));
    }

    #[test]
    fn a_late_freeze_cannot_replace_a_newer_request() {
        let mut scene = Scene::default();
        let prior = scene.drive(input(START, 0));
        assert_eq!(prior.effect, Freeze);
        assert_eq!(scene.control(input(START, 0)), Ignore);
        assert_eq!(scene.control(input(CLOSE, 0)), Close);
        let next = scene.drive(input(LAST, 0));
        assert_eq!(scene.control(input(FROZEN, prior.ticket)), Ignore);
        assert_eq!(scene.control(input(FAILED, prior.ticket)), Ignore);
        assert_eq!(scene.control(input(FROZEN, next.ticket)), Repeat);
        assert_eq!(scene.control(input(FROZEN, next.ticket)), Ignore);
    }

    #[test]
    fn thumbnail_click_waits_for_exactly_one_window_receipt() {
        for early in [false, true] {
            let mut scene = Scene::default();
            let stale = scene.drive(input(WINDOW, 0));
            assert_eq!(scene.control(input(CLOSE, 0)), Close);
            let current = scene.drive(input(WINDOW, 0));
            assert_eq!(scene.control(input(PIXELS, stale.ticket)), Ignore);
            assert_eq!(scene.control(input(PIXELS, current.ticket)), Encode);
            assert_eq!(scene.control(input(ENCODED, current.ticket)), Publish);
            assert_eq!(scene.control(input(CLOSE, 0)), Ignore);
            let click = input(CLICK, current.ticket);
            if early {
                assert_eq!(scene.control(click), Ignore)
            }
            assert_eq!(
                scene.control(input(SAVED, current.ticket)),
                if early { CloseAndEdit } else { Close }
            );
            assert_eq!(scene.control(input(CLOSE, 0)), Close);
            if !early {
                assert_eq!(scene.control(click), Edit)
            }
            assert_eq!(scene.control(click), Ignore);
        }
    }

    #[test]
    fn returning_to_capture_retires_only_that_recording_request() {
        let mut scene = Scene::default();
        assert_eq!(scene.control(input(RECORD, 0)), SelectFirst);
        let rect = Rect::new(-150., 40., 132., 88.);
        accept(&mut scene, rect);
        let order = scene.drive(input(RECORD, 0));
        assert!(order.suspended);
        assert_eq!(scene.control(input(RECORD, 0)), Ignore);
        assert_eq!(scene.control(input(BACK, order.ticket)), Resume);
        let next = scene.drive(input(RECORD, 0));
        assert_eq!(scene.control(input(LEAVE, order.ticket)), Ignore);
        assert_eq!(scene.selection, rect);
        assert_eq!(scene.control(input(LEAVE, next.ticket)), Close);
    }

    #[test]
    fn stale_ocr_and_passive_detection_do_not_override_explicit_actions() {
        let mut scene = Scene::default();
        let lookup = sync(&mut scene, 0, false, true, false, false);
        let ocr = scene.drive(input(OCR, 0));
        let mut codes = input(CODES, lookup.reads.ticket);
        codes.has_result = true;
        assert_eq!(scene.control(codes), DetectQuietly);
        let mut text = input(TEXT, ocr.ticket);
        assert_eq!(scene.control(text), NoText);
        text.has_result = true;
        assert_eq!(scene.control(text), CopyText);
        text.visible = false;
        assert_eq!(scene.control(text), Ignore);
        scene.control(input(QR, 0));
        assert_eq!(scene.control(codes), Ignore);
        text.visible = true;
        assert_eq!(scene.control(text), Ignore);
        text.ticket = scene.drive(input(OCR, 0)).ticket;
        let revised = sync(&mut scene, 1, false, false, true, false);
        assert!(revised.show_mask && !scene.detected && revised.reads.cancel_text);
        let masked = sync(&mut scene, 2, false, false, true, true);
        assert!(!masked.show_mask && !masked.clear_message);
        let clean = sync(&mut scene, 3, false, false, false, true);
        assert!(clean.clear_message);
        assert_eq!(scene.control(text), Ignore);
    }

    #[test]
    fn native_composition_can_change_the_scene_before_delivery() {
        let mut scene = Scene::default();
        sync(&mut scene, 0, false, true, false, false);
        let read = scene.drive(input(OCR, 0));
        let mut submit = input(COMMIT, 0);
        submit.editable = false;
        assert_eq!(scene.control(submit), FinishEdits);
        assert!(!scene.work().busy);
        submit.editable = true;
        submit.cropping = true;
        assert_eq!(scene.control(submit), Ignore);
        assert_eq!(scene.control(input(OWNS, read.ticket)), Accepted);
        submit.cropping = false;
        assert_eq!(scene.control(submit), Accepted);
        assert_eq!(scene.control(input(TEXT, read.ticket)), Ignore);
        for op in [COMMIT, DETACH, OCR, QR, RECORD, CLOSE] {
            assert_eq!(scene.control(input(op, 0)), Ignore);
        }
        assert_eq!(scene.control(input(RELEASE, 0)), Accepted);
        assert_eq!(scene.control(input(CLOSE, 0)), Close);
    }
}
