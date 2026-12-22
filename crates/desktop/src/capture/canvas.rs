//! The scene owns exactly one editable document. Only immutable render plans
//! cross to the worker. Closing a scene cancels recognition and sampling.
use super::{host, paint, stage};
use crate::{
    platform,
    recognition::{Detection, Scanner},
};
use andthen_application::{
    capture::{
        Operation,
        delivery::Destination,
        edit::ReadIntent,
        scene::{EditorPort, Lease, Refresh},
    },
    images::vision,
};
use andthen_core::Rect;
use image::RgbaImage;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

pub(crate) use andthen_application::capture::scene::EditorSession;
pub(crate) struct Canvas {
    document: std::rc::Weak<EditorSession>,
    scanner: Rc<Scanner>,
    picker: RefCell<Option<gpui::Task<()>>>,
}
pub(crate) fn current(scene: &Lease) -> Option<Rc<EditorSession>> {
    scene.editor()
}
pub(crate) fn texture(mut pixels: RgbaImage) -> Arc<gpui::RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(gpui::RenderImage::new([image::Frame::new(pixels)]))
}

impl Canvas {
    pub(crate) fn attach(scene: &Lease, document: &Rc<EditorSession>) {
        let document = Rc::downgrade(document);
        let canvas = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let weak = weak.clone();
            let scanner = Scanner::new(scene.downgrade(), move |mode, attempt, done| {
                let Some(canvas) = weak.upgrade() else {
                    done(Err(vision::Failure::Cancelled));
                    return Box::new(|| {});
                };
                canvas.detect(mode, attempt, done)
            });
            Self {
                document,
                scanner,
                picker: Default::default(),
            }
        });
        scene.bind_editor(canvas);
    }
    fn snapshot(
        &self,
    ) -> Option<(
        gpui::AsyncApp,
        Rc<EditorSession>,
        andthen_application::markup::portable::Snapshot,
    )> {
        let document = self.document.upgrade()?;
        let plan = document.art.snapshot(false, false)?;
        Some((platform::async_app()?, document, plan))
    }
    fn detect(&self, mode: u8, attempt: u32, done: Detection) -> vision::Cancel {
        let Some((cx, doc, plan)) = self.snapshot() else {
            done(Err(vision::Failure::Unavailable));
            return Box::new(|| {});
        };
        let base = doc.base.clone();
        let cancel = Rc::new(Cell::new(None::<vision::Cancel>));
        let weak = Rc::downgrade(&cancel);
        let task = cx.spawn(async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut pixels = (*base).clone();
                    if !plan.paint(&mut pixels, paint::stamp) {
                        return None;
                    }
                    let size = pixels.dimensions();
                    let mut png = std::io::Cursor::new(Vec::new());
                    pixels.write_to(&mut png, image::ImageFormat::Png).ok()?;
                    Some((png.into_inner(), plan.masks().to_vec(), size))
                })
                .await;
            let Some(slot) = weak.upgrade() else { return };
            match result {
                Some((image, masks, size)) => slot.set(Some(platform::read_canvas(
                    image, masks, size, mode, attempt, done,
                ))),
                None => done(Err(vision::Failure::Unavailable)),
            }
        });
        Box::new(move || {
            drop(task);
            if let Some(stop) = cancel.take() {
                stop()
            }
        })
    }
    pub(crate) fn sample(&self, token: u64) -> bool {
        let Some((cx, doc, plan)) = self.snapshot() else {
            return false;
        };
        let base = doc.base.clone();
        let scene = doc.scene.clone();
        let revision = doc.art.edit_state().0;
        self.picker.replace(Some(cx.spawn(async move |cx| {
            let image = cx
                .background_executor()
                .spawn(async move {
                    let mut pixels = (*base).clone();
                    plan.paint(&mut pixels, paint::stamp)
                        .then(|| texture(pixels))
                })
                .await;
            let Some(s) = scene.upgrade() else { return };
            if !s.read().picking() || s.read().revision() != revision {
                return;
            }
            if let Some(image) = image {
                crate::raster::put(token, 2, image);
                if stage::picker::frame(token) {
                    return;
                }
            }
            s.stop_picker();
            stage::picker::end(token);
            if stage::mounted(&s) {
                stage::repaint(&s)
            } else {
                host::redraw(token)
            }
        })));
        true
    }
    fn sync(&self, attach: bool) {
        let Some(doc) = self.document.upgrade() else {
            return;
        };
        let Some(lease) = doc.scene.upgrade() else {
            return;
        };
        let scene = &lease;
        let art = &doc.art;
        let (revision, editing) = art.edit_state();
        let composing = editing || art.editing_text();
        let masked = art.visible_masks() > 0;
        let view = super::host::notice::area(scene);
        let showing_mask = view.as_ref().is_some_and(|v| v.showing_mask());
        let update = scene.sync_editor(revision, composing, attach, masked, showing_mask);
        if let Some(view) = view {
            if update.show_mask {
                view.update(
                    Some(crate::library::label(
                        "本地可编辑原图仍保留遮挡前的内容。",
                        "The local editable original still contains the unredacted content.",
                    )),
                    false,
                    true,
                );
            } else if update.clear_message || attach {
                view.view.clear();
            }
        }
    }
}
fn display(scene: &Lease, op: Operation) {
    if op == Operation::Recover && platform::recover_desktop(scene) {
        return;
    }
    if stage::mounted(scene) {
        match op {
            Operation::Suspend => stage::pause(scene),
            Operation::RetainFocus => platform::freeze::retain_focus(),
            Operation::Close => stage::close(scene),
            Operation::PinClose => stage::pin_close(scene),
            Operation::Recover => stage::show(scene),
            Operation::Release | Operation::Prepare => stage::repaint(scene),
            _ => (),
        }
    } else {
        host::present(scene, op)
    }
}
pub(crate) struct Render {
    commit: andthen_application::capture::delivery::Commit,
    doc: Rc<EditorSession>,
    plan: andthen_application::markup::portable::Snapshot,
}
impl Render {
    pub(crate) fn start(self, cx: &mut gpui::App) {
        let Self { commit, doc, plan } = self;
        let base = doc.base.clone();
        cx.spawn(async move |cx| {
            let picture = cx
                .background_executor()
                .spawn(async move { plan.export((*base).clone(), paint::stamp) })
                .await;
            if let Some(scene) = doc.scene.upgrade()
                && scene.editor().is_some_and(|live| Rc::ptr_eq(&live, &doc))
            {
                let now = scene.read().revision() as i64;
                let rendered = picture.as_ref().map(|p| p.rendered());
                super::deliver(commit, now, rendered.as_ref());
            }
        })
        .detach();
    }
}
impl EditorPort for Canvas {
    fn changed(&self, attach: bool) {
        self.sync(attach)
    }
    fn request_sample(&self, token: u64) -> bool {
        self.sample(token)
    }
    fn synchronize(&self, update: &Refresh, attach: bool, revision: u64) {
        self.scanner.sync(update, attach, revision)
    }
    fn retire(&self) {
        self.picker.borrow_mut().take();
        self.scanner.reset()
    }
    fn visible(&self) -> bool {
        self.scanner.visible()
    }
    fn deliver(self: Rc<Self>, command: Destination) -> bool {
        let Some(doc) = self.document.upgrade() else {
            return false;
        };
        let Some(scene) = doc.scene.upgrade() else {
            return false;
        };
        let Some((commit, plan)) = doc.prepare_delivery(command, platform::copy_intent, display)
        else {
            return false;
        };
        if let Some(plan) = plan {
            crate::overlay::defer_markup(host::Action::Render(Box::new(Render {
                commit,
                doc,
                plan,
            })));
        } else {
            let revision = scene.read().revision() as i64;
            super::deliver(commit, revision, None)
        }
        true
    }

    fn dismiss(&self) {
        self.scanner.dismiss()
    }
    fn open(self: Rc<Self>, anchor: Rect, qr: bool, intent: ReadIntent) -> bool {
        self.scanner.open(anchor, qr, intent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reattaching_the_renderer_preserves_the_document_and_rejects_obsolete_views() {
        let scene = Lease::default();
        assert!(scene.activate_editor());
        let image = Arc::new(RgbaImage::new(80, 60));
        let original = scene.install_document(paint::blank(&image).unwrap(), image.clone());
        Canvas::attach(&scene, &original);
        Canvas::attach(&scene, &original);
        assert!(Rc::ptr_eq(&scene.editor().unwrap(), &original));
        let next = scene.install_document(paint::blank(&image).unwrap(), image);
        Canvas::attach(&scene, &next);
        assert!(!original.sample(1));
        assert!(Rc::ptr_eq(&scene.editor().unwrap(), &next));
        scene.release_editor();
        assert!(scene.editor().is_none());
    }

    #[test]
    fn replacing_the_selection_and_retiring_the_editor_release_original_pixels() {
        let scene = Lease::default();
        assert!(scene.activate_editor());
        let make = || {
            let image = Arc::new(RgbaImage::from_pixel(9, 7, image::Rgba([7, 67, 250, 232])));
            let weak = Arc::downgrade(&image);
            let doc = scene.install_document(paint::blank(&image).unwrap(), image);
            Canvas::attach(&scene, &doc);
            weak
        };
        let old = make();
        assert!(old.upgrade().is_some());
        let new = make();
        assert!(old.upgrade().is_none());
        let c = current(&scene).unwrap();
        let plan = c.art.snapshot(false, false).unwrap();
        assert!(scene.retire());
        assert!(current(&scene).is_none());
        assert!(new.upgrade().is_some());
        let source = (*c.base).clone();
        drop(c);
        assert!(new.upgrade().is_none());
        let picture = plan.export(source.clone(), paint::stamp).unwrap();
        assert_eq!(
            image::load_from_memory(&picture.png).unwrap().to_rgba8(),
            source
        );
        let gpu = texture(source);
        assert_eq!(&gpu.as_bytes(0).unwrap()[..4], &[250, 67, 7, 232]);
    }
}
