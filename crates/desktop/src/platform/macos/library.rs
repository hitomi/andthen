//! The Rust event queue owns every outstanding library operation. The native
//! adapter receives completion after Rust releases the transaction. It
//! never owns a job, including when the window closes before delivery.
use super::host;
use crate::library::{projection, routes};

use andthen_core::browse::navigation::Mode;
use std::ffi::c_void;

mod codes;
mod protection;
pub(super) use codes::{connect, vision_support};
mod media;
pub(crate) use codes::{probe_image, read_canvas, read_codes};
pub(crate) use media::{
    choose_capture, choose_watermark, read as read_image, recognize_image, seal_image, thumbnail,
};
pub(crate) mod player;
pub(super) use player::pin_video;
pub(crate) use player::verify_pin_movie;
pub(super) fn choose_video(cx: &mut gpui::AsyncApp) {
    player::choose(cx);
}
mod watch;
pub(super) use watch::labels;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Text {
    bytes: *const u8,
    len: usize,
}
impl Text {
    pub(super) fn borrow(value: &str) -> Self {
        Self {
            bytes: value.as_ptr(),
            len: value.len(),
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Ports {
    vision: codes::Device,
    pub(super) video: super::av_decoder::Port,
    probe: extern "C" fn(
        Text,
        bool,
        *mut c_void,
        extern "C" fn(*mut c_void, bool, f64, f64, *const c_void),
    ) -> *mut c_void,
    release_probe: extern "C" fn(*mut c_void),
}
mod image_io;
pub(crate) mod metrics;
pub(super) use image_io::screen_pixels;
pub(crate) use image_io::{decode_full, with_image};

/// Layer archives never enter the native raster adapter.
#[cfg(test)]
pub(crate) fn restore_artwork(
    base: &[u8],
    marks: Option<&[u8]>,
) -> Option<andthen_application::markup::Artwork> {
    andthen_application::markup::Artwork::restore(
        image_io::original_size(base)?,
        marks,
        crate::capture::paint::measure,
    )
}
pub(crate) use image_io::{png, preview_pixels, raster, readable_image};

pub(super) use andthen_application::library::Work;

pub(super) fn reopen(cx: &mut gpui::AsyncApp) {
    routes::reopen::<media::Mac>(cx)
}
pub(super) fn opened() {
    routes::observe::<media::Mac>();
    watch::start();
    // Opening an action editor or storage has no page request to wake it.
    // Post once the GPUI handle exists, for both first open and reopen.
    super::schedule(Work::Project);
}
pub(super) fn closed() {
    crate::library::cancel_probe();
    watch::stop();
    player::close();
}

pub(super) fn project(cx: &mut gpui::AsyncApp) {
    publish(cx, false)
}

pub(super) fn open(open: andthen_application::windows::OpenLibrary, cx: &mut gpui::AsyncApp) {
    if open.refresh {
        projection::request(Mode::Refresh, false, cx, publish);
    } else {
        routes::visit::<media::Mac>(open.section, open.target.map(uuid::Uuid::from_bytes), cx);
    }
}

fn publish(cx: &mut gpui::AsyncApp, failed: bool) {
    use objc2_app_kit::{NSPasteboard, NSPasteboardAccessBehavior};
    let Some(library) = super::DesktopWorkspace::library() else {
        return;
    };
    let denied = library.section() == "clipboard"
        && NSPasteboard::generalPasteboard().accessBehavior()
            == NSPasteboardAccessBehavior::AlwaysDeny;
    projection::deliver(
        cx,
        denied,
        failed,
        |_| super::schedule(Work::RefreshStorage(true)),
        project,
    )
}

pub(super) fn deliver(
    session: &crate::library::runtime::Connection,
    work: routes::Envelope,
    cx: &mut gpui::AsyncApp,
) {
    routes::deliver(session, &media::Mac, work, cx);
}

pub(super) fn may_close(cx: &mut gpui::AsyncApp) -> bool {
    routes::may_close(&media::Mac, cx)
}
