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
    Freezing,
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
    reads: ReadState,
    owner: std::rc::Weak<Editors>,
    document: Option<std::rc::Rc<EditorSession>>,
    editor_port: Option<std::rc::Rc<dyn EditorPort>>,
    detected: bool,
    masked: bool,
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
    fn ready(&self) -> bool {
        self.phase == Phase::Ready && !self.suspended
    }

    fn idle(&self) -> bool {
        self.ready() && !self.gesture_active()
    }

    fn can_edit(&self) -> bool {
        self.idle() && !self.picking()
    }

    fn abort_drag(&mut self) {
        self.aim.reset_drag();
        self.pointer = Gesture::Idle;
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
        if !self.reads.accepts(ticket, revision, true) {
            return None;
        }
        self.detected = true;
        Some(
            self.can_edit()
                && !quiet
                && self.reads.text == 0
                && self.edit().is_none_or(|e| e.receipt_revision().is_none()),
        )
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

    fn begin_delivery(&mut self) -> bool {
        if !self.can_edit() {
            return false;
        }
        self.stop_reading();
        self.next(Phase::Delivering);
        true
    }

    fn release_delivery(&mut self) -> bool {
        if self.phase != Phase::Delivering {
            return false;
        }
        self.phase = Phase::Ready;
        true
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
        if !self.change().begin_delivery() {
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
            Release if s.release_delivery() => (),
            Recover if s.phase == Phase::Ready => s.suspended = false,
            PinClose if s.historical() => return Some(Close),
            RetainFocus | PinClose | Close if s.phase == Phase::Ready => (),
            _ => return None,
        }
        Some(op)
    }

    pub fn release_delivery(&self) {
        self.change().release_delivery();
    }

    pub fn prepare_crop(&self) -> bool {
        let (reader, edit) = {
            let mut scene = self.change();
            if !scene.historical() || !scene.can_edit() {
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
        let scene = self.read();
        scene.can_edit() && scene.selection.width > 0. && scene.selection.height > 0.
    }

    /// Only a fresh raster device can acquire an independent editor.
    pub fn activate_editor(&self) -> bool {
        let mut scene = self.change();
        if !scene.ready() || scene.active.is_some() {
            return false;
        }
        scene.surface.historical = true;
        scene.active = Some(Session::Editor);
        scene.edit = None;
        scene.review = None;
        true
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

    /// Glyph layout may reenter a window and replace its document. A fresh
    /// crop can reuse the same artwork, so verify the mounted session too.
    pub fn press_metrics(
        &self,
        art: &crate::markup::Artwork,
    ) -> Option<std::rc::Rc<[crate::markup::Metrics]>> {
        let document = self.editor().filter(|doc| doc.art.same(art))?;
        let bounds = art.metrics()?;
        let scene = self.read();
        (!scene.suspended && std::ptr::eq(scene.document.as_deref()?, &*document)).then_some(bounds)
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
            if !scene.can_edit() {
                return false;
            }
            if qr {
                scene.stop_reading();
                scene.reads.codes = 0;
            } else if scene.reads.begin() == 0 {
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
        {
            let mut scene = self.change();
            if matches!(
                scene.phase,
                Phase::Publishing | Phase::Delivering | Phase::Relocating
            ) {
                return false;
            }
            // Keep the review alive for late thumbnail clicks. The next
            // acquisition revokes it and advances the existing ticket.
            scene.aim = aim::Aim::default();
            scene.surface = Default::default();
            scene.original = None;
            scene.displays.clear();
            scene.active = None;
            scene.edit = None;
            scene.detected = false;
            scene.masked = false;
            scene.phase = Phase::Ready;
            scene.suspended = false;
            scene.selection = Rect::default();
            scene.pointer = Gesture::Idle;
            scene.stop_reading();
            scene.reads.codes = 0;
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
            Dismiss::Drag => self.change().abort_drag(),
            _ => {}
        }
        decision
    }
}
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
    use super::freeze::{Freeze, Mode};
    use super::*;
    use crate::capture::edit::ReadIntent;
    use std::rc::Rc;
    struct Reader(Lease);
    impl EditorPort for Reader {
        fn visible(&self) -> bool {
            self.0.read().reads.text != 0
        }
        fn deliver(self: Rc<Self>, command: Destination) -> bool {
            assert!(!self.0.submit(command.clone()));
            !matches!(command, Destination::Alternate)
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
    #[test]
    fn each_window_binds_its_own_edit_before_mount_even_in_reverse_order() {
        use crate::capture::edit::Edit;
        let a = Lease::default();
        let b = Lease::default();
        let first = Edit::default();
        let second = Edit::default();
        assert!(!a.install_editor(first.clone()));
        assert!(a.activate_editor());
        assert!(b.activate_editor());
        assert!(b.install_editor(second.clone()));
        assert!(a.install_editor(first.clone()));
        assert!(!a.install_editor(second.clone()));
        a.sync_editor(0, false, true, false, false);
        b.sync_editor(0, false, true, false, false);
        assert!(a.read().edit().unwrap().same_edit(&first));
        assert!(b.read().edit().unwrap().same_edit(&second));
        assert!(a.retire());
        assert!(!a.install_editor(second.clone()));
        assert!(b.read().edit().unwrap().same_edit(&second));
    }

    #[test]
    fn reader_reentry_does_not_replace_new_reads_or_publish_stale_codes() {
        let scene = Lease::default();
        let reader: Rc<dyn EditorPort> = Rc::new(Reader(scene.clone()));
        let weak = Rc::downgrade(&reader);
        scene.bind_editor(reader);
        let first = scene.sync_editor(1, false, true, false, false);
        assert!(scene.recognize(Rect::default(), false));
        assert!(scene.read().edit().unwrap().preserves_clipboard());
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
        assert!(!scene.read().edit().unwrap().preserves_clipboard());
        assert!(!scene.submit(Destination::Alternate));
        assert!(scene.submit(Destination::Confirm));
        assert!(!scene.submit(Destination::Confirm));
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
        assert!(scene.change().begin_delivery());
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
        let desktop = Lease::default();
        let editor = Lease::default();
        desktop.sync_editor(1, false, true, false, false);
        let receipt = desktop.read().edit().unwrap().read_intent();
        receipt.copied();
        assert!(editor.activate_editor());
        desktop.read().transfer_to(&mut editor.change());
        editor.sync_editor(1, false, true, false, false);
        desktop.sync_editor(2, false, true, false, false);
        assert!(receipt.current());
        assert!(editor.read().edit().unwrap().preserves_clipboard());
        assert!(!desktop.read().edit().unwrap().preserves_clipboard());
        assert!(editor.retire());
        assert!(!receipt.current());
    }

    #[test]
    fn editors_do_not_reserve_the_capture_shortcut() {
        let editor = Lease::default();
        assert!(editor.activate_editor());
        assert!(!capturing());
        let desktop = Lease::default();
        assert!(Freeze::begin(desktop.clone(), Mode::Select, None, false, vec![]).is_some());
        assert!(capturing());
        assert!(desktop.retire());
        assert!(!capturing());
        assert!(Freeze::begin(desktop, Mode::Previous, None, false, vec![]).is_some());
        assert!(!capturing());
    }

    #[test]
    fn transfer_keeps_the_origin_even_when_another_request_is_rejected() {
        let start = |scene: &Lease, name: Option<&str>| {
            Freeze::begin(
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
        assert!(scene.retire());
        let _next = start(&scene, None).unwrap();
        assert!(scene.read().origin.is_none());
        assert_eq!(editor.origin.as_deref(), Some("first"));
    }

    #[test]
    fn stale_ocr_and_passive_detection_do_not_override_explicit_actions() {
        let scene = Lease::default();
        scene.bind_editor(Rc::new(Reader(scene.clone())));
        let lookup = scene.sync_editor(0, false, true, false, false);
        assert!(scene.recognize(Rect::default(), false));
        let ocr = scene.read().reads.text;
        assert!(scene.read().reads.accepts(ocr, 0, false));
        assert_eq!(
            scene.change().detected_codes(lookup.reads.ticket, 0, false),
            Some(false)
        );
        assert!(!scene.recognize(Rect::default(), true));
        assert_eq!(
            scene.change().detected_codes(lookup.reads.ticket, 0, false),
            None
        );
        assert!(!scene.read().reads.accepts(ocr, 0, false));
        assert!(scene.recognize(Rect::default(), false));
        let next = scene.read().reads.text;
        let revised = scene.sync_editor(1, false, false, true, false);
        assert!(revised.show_mask && !scene.read().detected && revised.reads.cancel_text);
        let masked = scene.sync_editor(2, false, false, true, true);
        assert!(!masked.show_mask && !masked.clear_message);
        let clean = scene.sync_editor(3, false, false, false, true);
        assert!(clean.clear_message);
        assert!(!scene.read().reads.accepts(next, 0, false));
        assert!(scene.retire());
    }

    #[test]
    fn delivery_rechecks_the_scene_and_rejects_competing_commands() {
        let scene = Lease::default();
        scene.bind_editor(Rc::new(Reader(scene.clone())));
        scene.sync_editor(0, false, true, false, false);
        scene.change().selection = Rect::new(-20., 20., 100., 200.);
        assert!(scene.can_detach());
        assert!(scene.recognize(Rect::default(), false));
        let read = scene.read().reads.text;
        scene.change().pointer = Gesture::Mark;
        assert!(!scene.submit(Destination::Confirm));
        assert!(!scene.read().work().busy);
        assert!(scene.read().reads.accepts(read, 0, false));
        scene.change().abort_drag();
        assert!(scene.submit(Destination::Confirm));
        assert!(!scene.read().reads.accepts(read, 0, false));
        assert!(!scene.submit(Destination::Confirm));
        assert!(!scene.can_detach());
        assert!(!scene.recognize(Rect::default(), false));
        assert!(!scene.recognize(Rect::default(), true));
        assert!(matches!(
            movie::Loan::begin(scene.clone(), || panic!("busy")),
            Err(movie::Issue::Inactive)
        ));
        assert!(!scene.retire());
        scene.release_delivery();
        assert!(scene.retire());
    }
}
