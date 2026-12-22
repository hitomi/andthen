//! A live capture starts its clipboard handoff immediately. The animation
//! can go away independently from the queued save and its edit receipt.
use super::{Action, Content, STAGES, Stage, Thumbnail, finish, overlay, refresh};
use crate::platform;
use andthen_application::{
    capture::{
        delivery::window::Window,
        scene::freeze::window::{Publication, WindowShot},
    },
    workspace::jobs,
};
use andthen_core::Rect;
use std::{cell::Cell, rc::Rc, sync::Arc};

thread_local! {static CURRENT:Cell<u64>=const{Cell::new(0)};}

pub(crate) fn dismiss_thumbnail() {
    let token = CURRENT.take();
    if token != 0 {
        finish(token, None)
    }
}
pub(crate) fn thumbnail_rect() -> Rect {
    STAGES.with_borrow(|m| match m.get(&CURRENT.get()).map(|s| &s.content) {
        Some(Content::Thumbnail { target, .. }) => *target,
        _ => Rect::default(),
    })
}

pub(super) fn removed(token: u64) {
    if CURRENT.get() == token {
        CURRENT.set(0)
    }
}

fn open(image: &Window, click: bool) {
    let Some(owner) = andthen_application::workspace::DesktopWorkspace::generation() else {
        return;
    };
    image.activate(click, |pixels, edit| {
        if STAGES.with_borrow(|m| m.get(&CURRENT.get()).is_some_and(|s|
            matches!(&s.content, Content::Thumbnail { photo, .. } if std::ptr::eq(photo.as_ref(), image)))) {
            dismiss_thumbnail();
        }
        overlay::defer_markup(crate::capture::host::Action::Load(owner, edit, pixels))
    })
}

pub(super) fn clicked(image: Rc<Window>) {
    // Opening an editor can re-enter AppKit. Do so outside GPUI's window
    // update, after retirement has removed the thumbnail's event target.
    jobs::task(async move {
        open(&image, true);
        Ok(())
    });
}

pub(super) fn decode(token: u64, cx: &mut gpui::App) {
    let Some(image) = STAGES.with_borrow(|m| match &m.get(&token)?.content {
        Content::Thumbnail { photo, .. } => Some(photo.pixels()),
        _ => None,
    }) else {
        return;
    };
    cx.spawn(async move |cx| {
        let frame = cx
            .background_executor()
            .spawn(async move {
                let pixels = platform::preview_pixels(&image, 2048, false)?;
                let bitmap = image::RgbaImage::from_raw(pixels.width, pixels.height, pixels.bgra)?;
                Some(Arc::new(gpui::RenderImage::new([image::Frame::new(
                    bitmap,
                )])))
            })
            .await;
        if CURRENT.get() != token {
            return;
        }
        if let Some(frame) = frame {
            crate::raster::put(token, 0, frame);
            if refresh(token) {
                return;
            }
        }
        finish(token, None);
        cx.update(|cx| {
            crate::feedback::show(
                if crate::english() {
                    "Unable to show the screenshot preview."
                } else {
                    "无法显示截图预览。"
                }
                .into(),
                cx,
            )
        });
    })
    .detach();
}

// Release the scene on completion, early return, or if the foreground
// executor rejects this task.
struct Completion(Rc<WindowShot>);
impl Drop for Completion {
    fn drop(&mut self) {
        if self.0.finish() {
            super::close(self.0.scene())
        }
    }
}

pub(crate) fn publish(
    shot: Rc<WindowShot>,
    publication: Publication,
    input: Thumbnail,
    png: Arc<[u8]>,
) -> bool {
    let completion = Completion(shot);
    let Publication {
        review,
        source,
        copy,
    } = publication;
    let Some(library) = andthen_application::workspace::DesktopWorkspace::library() else {
        return false;
    };
    let lease = library.begin_transfer();
    let title = super::super::capture_title();
    let Some(image) = Window::begin(review, png, source, move |app, items| {
        platform::write_materials(app, copy, items)
    })
    .map(Rc::new) else {
        return false;
    };
    let dimensions = format!("{} × {} px", input.pixels.x as u32, input.pixels.y as u32);
    dismiss_thumbnail();
    if input.visible.width > 0. && input.visible.height > 0. {
        let token = Stage::thumbnail(input, image.clone()).reserve();
        CURRENT.set(token);
        overlay::defer_stage(Action::Decode(token))
    }
    let en = crate::english();
    jobs::task(async move {
        let _lease = lease;
        let result = image
            .publish(
                title,
                dimensions,
                |png| platform::window_thumbnail(png).map(|(_, bytes)| bytes),
                |id, version, digest| platform::recognize_image(id, version, digest, None),
                en,
            )
            .await;
        drop(completion);
        open(&image, false);
        result
    })
}
