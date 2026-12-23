//! The edit outlives the display surface that hosts it. In particular, moving a
//! crop into a window must neither reset the user's clipboard intent nor issue
//! a second catalogue write when retrying a failed copy.
use super::delivery::Destination;
use crate::markup::portable::Picture;
use andthen_core::graphics::output::{Action, Delivery, Outcome, Retry};
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

/// One live GPUI host per edit. The edit never prolongs the lifetime of a
/// window, and a window transfer replaces the previous subscription.
pub trait ReceiptView {
    fn update(&self, edit: &Edit, revision: Option<i64>);
}

#[derive(Clone, Default)]
pub struct Edit {
    pub(super) publication: std::rc::Rc<super::delivery::Timeline>,
    ledger: Rc<RefCell<Ledger>>,
}
#[derive(Default)]
struct Ledger {
    state: Rc<Cell<Delivery>>,
    notice: Option<super::delivery::Notice>,
    presented: Option<i64>,
    view: Option<Weak<dyn ReceiptView>>,
    serial: u64,
    latest: Option<(u64, i64, Action)>,
    retry_image: Option<Arc<Picture>>,
}
#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub(super) ticket: u64,
    pub(super) action: Action,
}

/// A reader may outlive a surface change. Bind its copy receipt to the
/// exact edit it started on, without ever retaining the source pixels.
#[derive(Clone)]
pub struct ReadIntent(Weak<Cell<Delivery>>);
impl ReadIntent {
    pub fn current(&self) -> bool {
        self.0.strong_count() > 0
    }
    pub fn copied(&self) {
        if let Some(cell) = self.0.upgrade() {
            cell.set(cell.get().update(Outcome::KeepClipboard, 0, -1));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recovery {
    RetryCopy,
    RetryPin,
    RetryBoth,
    ExportPng,
}

impl Edit {
    pub fn derived(input: crate::content::Selection) -> Option<Self> {
        let app = crate::workspace::DesktopWorkspace::application()?;
        let input = app.tasks.bind(input).ok()?;
        let item = input.single()?;
        if item.representation() != crate::content::Representation::RenderedImage {
            return None;
        }
        Some(Self::from_timeline(super::delivery::Timeline::derived(
            input,
        )))
    }

    pub fn library(output: &crate::pages::delivery::media::Output) -> Self {
        Self::from_timeline(super::delivery::edit_timeline(output))
    }

    pub(super) fn from_timeline(publication: super::delivery::Timeline) -> Self {
        Self {
            publication: publication.into(),
            ..Self::default()
        }
    }

    pub(super) fn retry_visible(&self) -> bool {
        let ledger = self.ledger.borrow();
        ledger.notice.is_some() && ledger.state.get().retry.is_some()
    }

    pub(super) fn changed(&self, revision: i64) {
        self.report_commit(Outcome::Edited, revision, 0, None);
    }

    pub(super) fn double_click(
        &self,
        mode: crate::preferences::tools::DoubleClick,
        revision: i64,
    ) -> Option<Action> {
        use crate::preferences::tools::DoubleClick;
        let state = self.ledger.borrow().state.get();
        let action = match (mode, state.save_only) {
            (DoubleClick::Copy, false) => Action::Copy,
            (DoubleClick::Copy, true) => Action::Save,
            (DoubleClick::PinAndCopy, false) => Action::PinAndCopy,
            (DoubleClick::PinAndCopy, true) | (DoubleClick::Pin, _) => Action::Pin,
        };
        if state.copy_unknown == Some(revision) && state.retry.is_none() {
            return None;
        }
        if let Some((retry, _)) = state.retry.filter(|(_, at)| *at == revision) {
            return match retry {
                Retry::Copy if state.save_only => Some(Action::Save),
                Retry::Copy => Some(Action::RetryCopy),
                Retry::Pin => Some(Action::RetryPin),
                Retry::Both if state.save_only => Some(Action::RetryPin),
                Retry::Both => Some(Action::RetryBoth),
            };
        }
        Some(action)
    }
    pub(super) fn requested(&self, command: &Destination, revision: i64) -> Option<Action> {
        match command {
            Destination::Confirm => Some(if self.preserves_clipboard() {
                Action::Save
            } else {
                Action::Copy
            }),
            Destination::Alternate => Some(if self.preserves_clipboard() {
                Action::Copy
            } else {
                Action::Save
            }),
            Destination::DoubleClick => {
                let mode = crate::workspace::DesktopWorkspace::application()?
                    .preferences
                    .get()
                    .map(|profile| profile.with_capture(|capture| capture.double_click))
                    .unwrap_or_default();
                self.double_click(mode, revision)
            }
            Destination::Process(_) => Some(Action::Process),
            Destination::Template(_) => Some(Action::Ai),
            Destination::Command(Action::Process) => None,
            Destination::Command(Action::ExportOnly)
                if !self.ledger.borrow().state.get().export_only =>
            {
                None
            }
            Destination::Command(action) => Some(*action),
        }
    }
    pub fn read_intent(&self) -> ReadIntent {
        ReadIntent(Rc::downgrade(&self.ledger.borrow().state))
    }

    pub fn preserves_clipboard(&self) -> bool {
        self.ledger.borrow().state.get().save_only
    }
    pub fn observe(&self, view: &Rc<dyn ReceiptView>) {
        self.ledger.borrow_mut().view = Some(Rc::downgrade(view));
    }
    pub fn same_edit(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.ledger, &other.ledger)
    }
    pub fn receipt_revision(&self) -> Option<i64> {
        self.ledger.borrow().presented
    }
    pub(super) fn present(&self, revision: Option<i64>) {
        let view = {
            let mut ledger = self.ledger.borrow_mut();
            ledger.presented = revision;
            ledger.view.as_ref().and_then(Weak::upgrade)
        };
        if let Some(view) = view {
            view.update(self, revision);
        }
    }
    pub fn dismiss_receipt(&self) {
        self.report_commit(Outcome::Dismissed, 0, 0, None);
    }
    pub fn delivery_message(&self, english: bool) -> Option<String> {
        self.ledger
            .borrow()
            .notice
            .as_ref()
            .map(|notice| notice.message(english))
    }
    pub(super) fn notify(&self, notice: super::delivery::Notice) {
        self.ledger.borrow_mut().notice = Some(notice);
    }
    pub fn recovery(&self, current: i64) -> Option<Recovery> {
        let state = self.ledger.borrow().state.get();
        match state.retry.filter(|(_, at)| *at == current) {
            Some((Retry::Copy, _)) => Some(Recovery::RetryCopy),
            Some((Retry::Pin, _)) => Some(Recovery::RetryPin),
            Some((Retry::Both, _)) => Some(Recovery::RetryBoth),
            None => state.export_only.then_some(Recovery::ExportPng),
        }
    }

    pub(super) fn begin(&mut self, requested: Action, current: i64) -> Option<Plan> {
        let had_notice = self.ledger.borrow().notice.is_some();
        let plan = self.ledger.borrow_mut().begin(requested, current)?;
        if had_notice {
            self.present(None);
        }
        Some(plan)
    }
    pub(super) fn retry_image(&self) -> Option<Arc<Picture>> {
        self.ledger.borrow().retry_image.clone()
    }
    pub(super) fn report_commit(
        &self,
        outcome: Outcome,
        current: i64,
        ticket: u64,
        image: Option<Arc<Picture>>,
    ) -> bool {
        let clear = matches!(outcome, Outcome::Edited | Outcome::Dismissed)
            && self.ledger.borrow().notice.is_some();
        let accepted = self
            .ledger
            .borrow_mut()
            .report(outcome, current, ticket, image);
        if clear && accepted {
            self.present(None);
        }
        accepted
    }
    pub(super) fn accepts(&self, ticket: u64) -> bool {
        self.ledger
            .borrow()
            .latest
            .is_some_and(|(id, _, _)| id == ticket)
    }
    pub(super) fn settle(&self, ticket: u64) {
        let mut state = self.ledger.borrow_mut();
        if state.latest.is_some_and(|(id, _, _)| id == ticket) {
            state.latest = None;
        }
    }
}
impl Ledger {
    fn begin(&mut self, requested: Action, current: i64) -> Option<Plan> {
        let state = self.state.get();
        let action = requested.prepare(current, state.retry)?;
        // A submit supersedes all outstanding observations. make_mut
        // dissociates existing weak intents, preserving the copy receipt.
        Rc::make_mut(&mut self.state);
        self.notice = None;
        self.serial = self.serial.wrapping_add(1).max(1);
        self.latest = Some((self.serial, current, action));
        Some(Plan {
            ticket: self.serial,
            action,
        })
    }
    fn report(
        &mut self,
        outcome: Outcome,
        current: i64,
        ticket: u64,
        image: Option<Arc<Picture>>,
    ) -> bool {
        let retryable = matches!(
            outcome,
            Outcome::CopyFailed
                | Outcome::PinFailed
                | Outcome::BothFailed
                | Outcome::PinFailedCopyUnknown
        );
        let submitted = if ticket == 0 {
            if retryable {
                return false;
            }
            -1
        } else {
            let Some((id, revision, action)) = self.latest else {
                return false;
            };
            if ticket != id {
                return false;
            }
            if retryable && image.is_none()
                || matches!(outcome, Outcome::CopyFailed | Outcome::BothFailed) && !action.copies()
                || matches!(
                    outcome,
                    Outcome::PinFailed | Outcome::BothFailed | Outcome::PinFailedCopyUnknown
                ) && !action.pins()
            {
                return false;
            }
            self.latest = None;
            revision
        };
        if matches!(outcome, Outcome::Edited | Outcome::Dismissed) {
            self.notice = None;
        }
        if matches!(outcome, Outcome::Edited) {
            Rc::make_mut(&mut self.state);
        }
        let state = self.state.get().update(outcome, current, submitted);
        self.state.set(state);
        if state.retry.is_none() {
            self.retry_image = None;
        } else if retryable {
            self.retry_image = image;
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn pixels() -> (Arc<Picture>, std::sync::Weak<[u8]>) {
        let picture = Arc::new(Picture {
            png: Arc::from(b"masked".as_slice()),
            original: None,
            markup: None,
            width: 1,
            height: 1,
            thumbnail: Arc::from([]),
            source_size: andthen_core::Point::new(1., 1.),
        });
        let reference = Arc::downgrade(&picture.png);
        (picture, reference)
    }

    #[test]
    fn double_click_preserves_copied_text_and_unknown_delivery() {
        use crate::preferences::tools::DoubleClick::*;
        for (mode, plain, protected) in [
            (Copy, Action::Copy, Action::Save),
            (PinAndCopy, Action::PinAndCopy, Action::Pin),
            (Pin, Action::Pin, Action::Pin),
        ] {
            let edit = Edit::default();
            let intent = edit.read_intent();
            assert_eq!(edit.double_click(mode, 4), Some(plain));
            assert_eq!(edit.requested(&Destination::Confirm, 5), Some(Action::Copy));
            intent.copied();
            assert_eq!(edit.double_click(mode, 4), Some(protected));
            assert_eq!(edit.requested(&Destination::Confirm, 5), Some(Action::Save));
            assert_eq!(Edit::default().double_click(mode, 4), Some(plain));
        }
        for (result, retry) in [
            (Outcome::BothFailed, Some(Action::RetryBoth)),
            (Outcome::CopyFailed, Some(Action::RetryCopy)),
            (Outcome::PinFailed, Some(Action::RetryPin)),
            (Outcome::PinFailedCopyUnknown, Some(Action::RetryPin)),
            (Outcome::CopyUnknown, None),
        ] {
            let mut edit = Edit::default();
            let plan = edit.begin(Action::PinAndCopy, 4).unwrap();
            assert!(edit.report_commit(result, 4, plan.ticket, Some(pixels().0)));
            assert_eq!(edit.double_click(PinAndCopy, 4), retry);
            if let Some(action) = retry {
                assert!(action.retry());
                assert_eq!(edit.begin(action, 4).unwrap().action, action);
            }
            edit.changed(5);
            assert_eq!(edit.double_click(PinAndCopy, 5), Some(Action::PinAndCopy));
            assert_eq!(edit.recovery(4), None);
        }
    }

    #[test]
    fn copying_a_result_belongs_only_to_the_edit_that_requested_it() {
        let mut edit = Edit::default();
        let old = edit.read_intent();
        assert!(old.current());
        edit.report_commit(Outcome::Edited, 2, 0, None);
        assert!(!old.current());
        old.copied();
        assert!(!edit.preserves_clipboard());
        let active = edit.read_intent();
        active.copied();
        assert_eq!(edit.requested(&Destination::Confirm, 5), Some(Action::Save));
        edit.begin(Action::Save, 2).unwrap();
        assert!(!active.current());
        assert!(edit.preserves_clipboard());
    }
    #[test]
    fn transfer_reuses_frozen_pixels_and_late_receipts_cannot_arm_retry() {
        let mut edit = Edit::default();
        let old = edit.begin(Action::Copy, 4).unwrap();
        assert_eq!(old.action, Action::Copy);
        let current = edit.begin(Action::Copy, 5).unwrap();
        let (stale, old_pixels) = pixels();
        assert!(!edit.report_commit(Outcome::CopyFailed, 5, old.ticket, Some(stale)));
        assert!(old_pixels.upgrade().is_none());
        assert_eq!(edit.recovery(5), None);
        let (image, frozen) = pixels();
        assert!(edit.report_commit(Outcome::CopyFailed, 5, current.ticket, Some(image)));
        assert_eq!(edit.recovery(5), Some(Recovery::RetryCopy));
        assert!(edit.report_commit(Outcome::KeepClipboard, 5, 0, None));
        assert_eq!(edit.requested(&Destination::Confirm, 5), Some(Action::Save));
        let alternate = edit.requested(&Destination::Alternate, 5).unwrap();
        let plan = edit.begin(alternate, 5).unwrap();
        assert_eq!(plan.action, Action::RetryCopy);
        assert!(Arc::ptr_eq(
            &edit.retry_image().unwrap().png,
            &frozen.upgrade().unwrap()
        ));
        assert!(edit.report_commit(Outcome::Edited, 6, 0, None));
        assert!(frozen.upgrade().is_none());
        let (late, late_pixels) = pixels();
        assert!(edit.report_commit(Outcome::CopyFailed, 6, plan.ticket, Some(late)));
        assert!(late_pixels.upgrade().is_none());
        assert!(edit.begin(Action::RetryCopy, 6).is_none());
        assert_eq!(edit.requested(&Destination::Confirm, 5), Some(Action::Save));
    }
}
