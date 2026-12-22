//! A live window publishes the exact PNG that was copied. The transient
//! thumbnail neither owns the write nor fetches a row again on click.
use super::*;
use crate::capture::first::{FirstFrame, FirstReceipt};
use crate::capture::scene::Review;
use crate::delivery::Outcome;
use crate::workspace::jobs;
use std::rc::Weak;

type PublishCopy = Box<
    dyn Fn(
        &crate::workspace::Application,
        &[crate::input::monitor::NativeSnapshot],
    ) -> crate::input::output::Write,
>;
pub struct Window {
    live: Arc<Live>,
    first: Rc<FirstFrame>,
    png: Arc<[u8]>,
    id: Uuid,
    source: Option<String>,
    review: Weak<Review>,
    revision: RefCell<Option<Arc<Revision>>>,
    input: RefCell<Option<Selection>>,
    shot: Shot,
    ticket: Cell<u64>,
    outcome: Cell<Operation>,
    copy: PublishCopy,
    started: Cell<bool>,
    copied: Cell<Outcome>,
}
impl Host for Window {
    fn call(&self, operation: Operation, ticket: u64) -> Response {
        match operation {
            Operation::Copy => {
                if self.copied.get() == Outcome::Confirmed {
                    Response::Ok
                } else {
                    Response::Reject
                }
            }
            Operation::Save => {
                self.ticket.set(ticket);
                Response::Pending
            }
            _ => {
                self.outcome.set(operation);
                Response::Ok
            }
        }
    }
}
impl Window {
    pub fn begin(
        review: Weak<Review>,
        png: Arc<[u8]>,
        source: Option<String>,
        copy: impl Fn(
            &crate::workspace::Application,
            &[crate::input::monitor::NativeSnapshot],
        ) -> crate::input::output::Write
        + 'static,
    ) -> Option<Self> {
        let live = DesktopWorkspace::store()?;
        if png.is_empty() || !review.upgrade()?.claim() {
            return None;
        }
        let first = DesktopWorkspace::application()?
            .accept_capture(png.clone(), source.clone())
            .ok()?;
        first.copying(true);
        let image = Self {
            live,
            png,
            id: first.id,
            first,
            source,
            review,
            revision: RefCell::default(),
            input: RefCell::default(),
            shot: Shot::new(Action::WindowCopy, false),
            ticket: Cell::new(0),
            outcome: Cell::new(Operation::Error),
            copy: Box::new(copy),
            started: Cell::new(false),
            copied: Cell::new(Outcome::Failed),
        };
        Some(image)
    }
    pub(super) async fn start(&self) {
        if self.started.replace(true) {
            return;
        }
        if let Ok(prepared) = self.first.prepare_copy().await
            && self.valid()
            && let Ok((outcome, report)) = prepared.send(&self.copy)
        {
            self.copied.set(outcome);
            if let Some(rt) = jobs::runtime() {
                let _ = rt.spawn_blocking(move || report.settle()).await;
            }
        }
        self.first.copying(false);
        self.shot.drive(self, Event::Run, 0, false, false);
    }
    fn valid(&self) -> bool {
        DesktopWorkspace::store().is_some_and(|store| Arc::ptr_eq(&self.live, &store))
    }
    pub fn pixels(&self) -> Arc<[u8]> {
        self.png.clone()
    }

    pub async fn publish(
        &self,
        title: String,
        dimensions: String,
        thumbnail: fn(&[u8]) -> Option<Vec<u8>>,
        recognize: impl FnOnce(Uuid, i64, &str),
        en: bool,
    ) -> Result<(), String> {
        self.start().await;
        let ticket = self.ticket.take();
        if ticket == 0 {
            return Ok(());
        }
        self.first.describe(title, dimensions, thumbnail);
        let result = self.first.ensure().await;
        if !self.valid() {
            return Err(if en {
                "The library has changed."
            } else {
                "资料库已切换。"
            }
            .into());
        }
        self.complete(ticket, result, recognize, en)
    }

    fn complete(
        &self,
        ticket: u64,
        result: Result<FirstReceipt, i32>,
        recognize: impl FnOnce(Uuid, i64, &str),
        en: bool,
    ) -> Result<(), String> {
        let (event, code) = match result {
            Ok(publication) => {
                self.input.replace(Some(publication.selection));
                let digest = publication
                    .baseline
                    .image
                    .clone()
                    .ok_or_else(|| "Missing render".to_string())?;
                self.revision.replace(Some(Arc::new(Revision {
                    identity: publication.baseline,
                    markup: None,
                })));
                if publication.changed {
                    recognize(self.id, 1, &digest);
                }
                (Event::Ready, 0)
            }
            Err(code) => {
                // The thumbnail may already have timed out. Treat an unsaved
                // publication as an edit request before the review settles.
                if let Some(review) = self.review.upgrade() {
                    review.take(true);
                }
                (Event::Failed, code)
            }
        };
        self.shot.drive(self, event, ticket, false, false);
        if self.copied.get() == Outcome::Unknown {
            return Err(match (self.revision.borrow().is_some(), en) {
                (true, true) => "Saved. Clipboard status unknown. Check before copying again.",
                (true, false) => "已保存，剪贴板状态未知，请核对后再复制。",
                (false, true) => {
                    "Save failed. Clipboard status unknown. Check before copying again."
                }
                (false, false) => "保存失败，剪贴板状态未知，请核对后再复制。",
            }
            .into());
        }
        match (self.outcome.get(), en) {
            (Operation::Success, _) => Ok(()),
            (Operation::CopyError, true) => Err("Saved, but could not copy the screenshot.".into()),
            (Operation::CopyError, false) => Err("截图已保存，但未能写入剪贴板。".into()),
            (Operation::WindowCopiedError, true) => Err(format!(
                "Copied, but could not save the screenshot ({code})."
            )),
            (Operation::WindowCopiedError, false) => {
                Err(format!("截图已复制，入库失败（{code}）。"))
            }
            (_, true) => Err(format!(
                "Couldn't copy or save ({code}). Retry in the editor."
            )),
            (_, false) => Err(format!("截图复制和入库均失败（{code}），请在编辑器重试。")),
        }
    }

    /// Before the acknowledgment, a click only records the request.
    /// A new acquisition drops the previous review and revokes its editor.
    pub fn activate(
        &self,
        clicked: bool,
        open: impl FnOnce(Arc<[u8]>, crate::capture::edit::Edit),
    ) {
        let Some(review) = self.review.upgrade() else {
            return;
        };
        if !self.valid() || !review.take(clicked) {
            return;
        }
        let editor = crate::capture::edit::Edit::from_timeline(Timeline {
            first: self.revision.borrow().is_none().then(|| self.first.clone()),
            id: self.id,
            origin: andthen_core::content::Origin::Screenshot,
            owner: Some(self.source.clone()),
            revision: RefCell::new(self.revision.borrow().clone()),
            input: RefCell::new(self.input.borrow().clone()),
            copy_intent: Cell::default(),
            pending: RefCell::default(),
        });
        if self.outcome.get() == Operation::WindowCopiedError
            || self.copied.get() == Outcome::Unknown
        {
            // Confirmation in the recovery editor should never overwrite
            // something the user copied after the initial live capture.
            editor.read_intent().copied();
        }
        open(self.pixels(), editor)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.first.copying(false)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::output::Write;

    #[test]
    fn live_shot_requires_a_journal_before_copy_and_settles_unknown_without_resending() {
        use crate::workspace::tasks::PendingKind;
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let away = root.with_extension("away");
        {
            let store = Live::open(&root, false, 1 << 28).unwrap();
            let _desktop = DesktopWorkspace::isolated(store.clone());
            let app = DesktopWorkspace::application().unwrap();
            let rt = jobs::runtime().unwrap();
            let pixels = crate::qr::Artwork::encode("window", 256)
                .unwrap()
                .into_png();
            let review = Rc::new(Review::default());
            let shot = Window::begin(Rc::downgrade(&review), pixels.clone(), None, |_, _| {
                panic!("unregistered device call")
            })
            .unwrap();
            std::fs::rename(&root, &away).unwrap();
            rt.block_on(shot.start());
            std::fs::rename(&away, &root).unwrap();
            assert!(
                rt.block_on(shot.publish(
                    "Shot".into(),
                    "256 × 256 px".into(),
                    |_| None,
                    |_, _, _| {},
                    true
                ))
                .is_err()
            );
            assert!(store.read(|db, _| db.current(shot.id)).unwrap().is_some());
            let refused = app.tasks.pending()[0];
            assert!(matches!(refused.kind(), PendingKind::Delivery(_)));
            app.tasks.abandon(refused).unwrap();
            let review = Rc::new(Review::default());
            let count = Rc::new(Cell::new(0));
            let calls = count.clone();
            let source = pixels.clone();
            let shot = Window::begin(Rc::downgrade(&review), pixels, None, move |_, items| {
                let [crate::input::monitor::NativeSnapshot::Image { data, .. }] = items else {
                    panic!()
                };
                assert_eq!(data.as_slice(), source.as_ref());
                calls.set(calls.get() + 1);
                Write::Unknown(77)
            })
            .unwrap();
            let reason = rt
                .block_on(shot.publish(
                    "Second".into(),
                    "256 × 256 px".into(),
                    |_| None,
                    |_, _, _| {},
                    true,
                ))
                .unwrap_err();
            assert!(reason.contains("unknown"));
            let pending = app.tasks.pending();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].kind(), PendingKind::Unknown);
            assert!(!pending[0].can_retry());
            let recorded = store.read(|db, _| db.pending_deliveries()).unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].outcome, Outcome::Unknown);
            assert_eq!(recorded[0].materials[0].source.id(), shot.id);
            assert!(app.tasks.resume(pending[0]).is_err());
            assert_eq!(count.get(), 1);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_save_recovers_after_thumbnail_timeout_and_does_not_copy_twice() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let store = Live::open(&root, false, 1 << 28).unwrap();
            let _desktop = DesktopWorkspace::isolated(store);
            for copied in [true, false] {
                let review = Rc::new(Review::default());
                let bytes = crate::qr::Artwork::encode("window", 256)
                    .unwrap()
                    .into_png();
                let capture =
                    Window::begin(Rc::downgrade(&review), bytes.clone(), None, move |_, _| {
                        if copied {
                            Write::Published {
                                generation: 1,
                                application: None,
                            }
                        } else {
                            Write::Failed
                        }
                    })
                    .unwrap();
                jobs::runtime().unwrap().block_on(capture.start());
                let ticket = capture.ticket.take();
                assert!(
                    capture
                        .complete(
                            ticket,
                            Err(INVALID),
                            |_, _, _| panic!("not published"),
                            true
                        )
                        .is_err()
                );
                assert!(review.settle());
                let opened = Cell::new(false);
                capture.activate(false, |pixels, edit| {
                    assert!(Arc::ptr_eq(&pixels, &bytes));
                    assert_eq!(
                        edit.requested(crate::capture::edit::CONFIRM),
                        Some(if copied { Action::Save } else { Action::Copy })
                    );
                    opened.set(true);
                });
                assert!(opened.get());
                capture.activate(true, |_, _| panic!("duplicate editor"));
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn click_before_publish_keeps_same_baseline_even_when_copy_fails() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let store = Live::open(&root, false, 1 << 28).unwrap();
            let _desktop = DesktopWorkspace::isolated(store.clone());
            let review = Rc::new(Review::default());
            let bytes = crate::qr::Artwork::encode("screenshot", 256)
                .unwrap()
                .into_png();
            let capture = Window::begin(
                Rc::downgrade(&review),
                bytes.clone(),
                Some("Window".into()),
                |_, data| {
                    assert_eq!(data.len(), 1);
                    Write::Failed
                },
            )
            .unwrap();
            assert!(
                Window::begin(Rc::downgrade(&review), bytes.clone(), None, |_, _| panic!(
                    "duplicate copy"
                ))
                .is_none()
            );
            capture.activate(true, |_, _| panic!("must wait for publication"));
            let seen = Cell::new(false);
            let result = jobs::runtime().unwrap().block_on(capture.publish(
                "Shot".into(),
                "3 × 7 px".into(),
                |_| None,
                |id, version, _| {
                    assert_eq!((id, version), (capture.id, 1));
                    seen.set(true);
                },
                true,
            ));
            assert_eq!(capture.outcome.get(), Operation::CopyError);
            assert!(result.is_err() && seen.get());
            assert!(review.settle());
            let opened = Cell::new(false);
            capture.activate(false, |received, editor| {
                assert!(Arc::ptr_eq(&received, &bytes));
                let scope = editor.publication;
                let revision = scope.revision.take().unwrap();
                assert_eq!(scope.id, capture.id);
                assert_eq!(revision.identity.source.as_deref(), Some("Window"));
                revision
                    .identity
                    .verify(&store, &scope.id.to_string().to_uppercase(), None)
                    .unwrap();
                opened.set(true);
            });
            assert!(opened.get());
            capture.activate(true, |_, _| panic!("editor opened twice"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
