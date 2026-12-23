//! A live window publishes the exact PNG that was copied. The transient
//! thumbnail neither owns the write nor fetches a row again on click.
use super::*;
use crate::capture::first::{FirstFrame, FirstReceipt};
use crate::capture::scene::Review;
use crate::delivery::Outcome;
use crate::input::output::{ClipboardWrite, Write};
use crate::workspace::{Application, jobs};
use std::rc::Weak;

type PublishCopy = Box<dyn FnOnce(&Application, ClipboardWrite<'_>) -> Write>;

pub struct Window {
    live: Arc<Live>,
    first: Rc<FirstFrame>,
    png: Arc<[u8]>,
    source: Option<String>,
    review: Weak<Review>,
    copy: Cell<Option<PublishCopy>>,
    copied: Cell<Option<Outcome>>,
    receipt: Cell<Option<FirstReceipt>>,
    save_only: Cell<bool>,
}
impl Window {
    pub fn begin(
        review: Weak<Review>,
        png: Arc<[u8]>,
        source: Option<String>,
        copy: impl Fn(&Application, ClipboardWrite<'_>) -> Write + 'static,
    ) -> Option<Self> {
        let live = DesktopWorkspace::store()?;
        if png.is_empty() || !review.upgrade()?.claim() {
            return None;
        }
        let first = DesktopWorkspace::application()?
            .accept_capture(png.clone(), source.clone())
            .ok()?;
        first.copying(true);
        Some(Self {
            live,
            png,
            first,
            source,
            review,
            copy: Cell::new(Some(Box::new(copy))),
            copied: Cell::default(),
            receipt: Cell::default(),
            save_only: Cell::default(),
        })
    }

    pub(super) async fn start(&self) {
        let Some(copy) = self.copy.take() else {
            return;
        };
        let mut copied = Outcome::Failed;
        if let Ok(prepared) = self.first.prepare_copy().await
            && self.valid()
            && let Ok((outcome, report)) = prepared.send(copy)
        {
            copied = outcome;
            if let Some(rt) = jobs::runtime() {
                let _ = rt.spawn_blocking(move || report.settle()).await;
            }
        }
        self.copied.set(Some(copied));
        self.first.copying(false);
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
        let Some(copied) = self.copied.take() else {
            return Ok(());
        };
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
        // Recovery should not replace whatever the user copied in the meantime.
        self.save_only
            .set(copied == Outcome::Unknown || (copied == Outcome::Confirmed && result.is_err()));
        match result {
            Ok(receipt) => {
                let digest = receipt.baseline.image.as_deref().ok_or("Missing render")?;
                if receipt.changed {
                    recognize(self.first.id, 1, digest);
                }
                self.receipt.set(Some(receipt));
                match (copied, en) {
                    (Outcome::Confirmed, _) => Ok(()),
                    (Outcome::Unknown, true) => {
                        Err("Saved. Clipboard status unknown. Check before copying again.".into())
                    }
                    (Outcome::Unknown, false) => {
                        Err("已保存，剪贴板状态未知，请核对后再复制。".into())
                    }
                    (_, true) => Err("Saved, but could not copy the screenshot.".into()),
                    (_, false) => Err("截图已保存，但未能写入剪贴板。".into()),
                }
            }
            Err(code) => {
                // Open the recovery editor even if the thumbnail has already timed out.
                if let Some(review) = self.review.upgrade() {
                    review.take(true);
                }
                Err(match (copied, en) {
                    (Outcome::Unknown, true) => {
                        "Save failed. Clipboard status unknown. Check before copying again.".into()
                    }
                    (Outcome::Unknown, false) => {
                        "保存失败，剪贴板状态未知，请核对后再复制。".into()
                    }
                    (Outcome::Confirmed, true) => {
                        format!("Copied, but could not save the screenshot ({code}).")
                    }
                    (Outcome::Confirmed, false) => format!("截图已复制，入库失败（{code}）。"),
                    (_, true) => format!("Couldn't copy or save ({code}). Retry in the editor."),
                    (_, false) => format!("截图复制和入库均失败（{code}），请在编辑器重试。"),
                })
            }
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
        let mut timeline = Timeline {
            id: self.first.id,
            owner: Some(self.source.clone()),
            ..Timeline::default()
        };
        if let Some(receipt) = self.receipt.take() {
            timeline.revision.replace(Some(Arc::new(Revision {
                identity: receipt.baseline,
                markup: None,
            })));
            timeline.input.replace(Some(receipt.selection));
        } else {
            timeline.first = Some(self.first.clone());
        }
        let editor = crate::capture::edit::Edit::from_timeline(timeline);
        if self.save_only.get() {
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
    use andthen_core::graphics::output::Action;

    #[test]
    fn live_shot_requires_a_journal_before_copy_and_settles_unknown_without_resending() {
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
            assert!(
                store
                    .read(|db, _| db.current(shot.first.id))
                    .unwrap()
                    .is_some()
            );
            let refused = app.tasks.pending()[0];
            assert!(refused.delivery(&app.tasks).is_ok());
            app.tasks.abandon(refused).unwrap();
            let review = Rc::new(Review::default());
            let count = Rc::new(Cell::new(0));
            let calls = count.clone();
            let source = pixels.clone();
            let shot = Window::begin(Rc::downgrade(&review), pixels, None, move |_, items| {
                let [crate::input::monitor::NativeSnapshot::Image { data, .. }] = items.items
                else {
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
            assert!(pending[0].is_unknown());
            assert!(!pending[0].can_retry());
            let recorded = store.read(|db, _| db.pending_deliveries()).unwrap();
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].outcome, Outcome::Unknown);
            assert_eq!(recorded[0].materials[0].source.id(), shot.first.id);
            assert!(app.tasks.retry(pending[0]).is_err());
            rt.block_on(shot.publish(
                "Duplicate".into(),
                "256 × 256 px".into(),
                |_| panic!("duplicate save"),
                |_, _, _| panic!("duplicate recognition"),
                true,
            ))
            .unwrap();
            assert_eq!(count.get(), 1);
            assert!(!review.settle());
            let opened = Cell::new(false);
            shot.activate(true, |_, edit| {
                assert_eq!(edit.requested(&Destination::Confirm, 1), Some(Action::Save));
                opened.set(true);
            });
            assert!(opened.get());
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
                let rt = jobs::runtime().unwrap();
                rt.block_on(capture.start());
                let away = root.with_extension("offline");
                std::fs::rename(&root, &away).unwrap();
                let result = rt.block_on(capture.publish(
                    "Shot".into(),
                    "256 × 256 px".into(),
                    |_| None,
                    |_, _, _| panic!("not published"),
                    true,
                ));
                std::fs::rename(&away, &root).unwrap();
                let message = result.unwrap_err();
                assert!(message.starts_with(if copied {
                    "Copied, but"
                } else {
                    "Couldn't copy or save"
                }));
                assert!(review.settle());
                let opened = Cell::new(false);
                capture.activate(false, |pixels, edit| {
                    assert!(Arc::ptr_eq(&pixels, &bytes));
                    assert_eq!(
                        edit.requested(&Destination::Confirm, 1),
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
    fn click_before_publish_keeps_same_baseline_regardless_of_copy() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let store = Live::open(&root, false, 1 << 28).unwrap();
            let _desktop = DesktopWorkspace::isolated(store.clone());
            for copied in [true, false] {
                let review = Rc::new(Review::default());
                let bytes = crate::qr::Artwork::encode("screenshot", 256)
                    .unwrap()
                    .into_png();
                let capture = Window::begin(
                    Rc::downgrade(&review),
                    bytes.clone(),
                    Some("Window".into()),
                    move |_, data| {
                        assert_eq!(data.items.len(), 1);
                        if copied {
                            Write::Published {
                                generation: 1,
                                application: None,
                            }
                        } else {
                            Write::Failed
                        }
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
                        assert_eq!((id, version), (capture.first.id, 1));
                        seen.set(true);
                    },
                    true,
                ));
                if copied {
                    result.unwrap();
                } else {
                    assert_eq!(
                        result.unwrap_err(),
                        "Saved, but could not copy the screenshot."
                    );
                }
                assert!(seen.get());
                assert!(review.settle());
                let opened = Cell::new(false);
                capture.activate(false, |received, editor| {
                    assert!(Arc::ptr_eq(&received, &bytes));
                    let scope = editor.publication;
                    let revision = scope.revision.take().unwrap();
                    assert_eq!(scope.id, capture.first.id);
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
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
