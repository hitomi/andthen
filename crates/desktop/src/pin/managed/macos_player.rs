//! The AV layer is below the GPUI controls. The player receives a file
//! only after the exact stored identity has been verified.
use super::{Event, post};
pub(super) use crate::platform::verify_pin_movie as check;
use crate::{platform::av_decoder::Decoder, playback::unavailable};
use andthen_application::{
    pins::registry::managed::Movie,
    recording::media::playback::{Action, File, Head, Result},
};
use std::{cell::Cell, ptr::NonNull, rc::Rc};

pub(super) struct Device {
    decoder: Rc<Decoder>,
    visible: Cell<bool>,
}
impl Device {
    pub fn new(w: &gpui::Window, token: u64, _: &Movie) -> Option<Self> {
        let parent = NonNull::new(crate::platform::pin_panel::view(w))?;
        let decoder = Decoder::new(Some(parent), move |sample| {
            let issue = if sample.interrupted {
                unavailable().into()
            } else {
                String::new()
            };
            post(Event::Media(token, sample, issue));
        })?;
        Some(Self {
            decoder,
            visible: Cell::new(false),
        })
    }
    pub fn reset(&self) {
        self.present(false);
        self.decoder.stop();
    }
    pub fn open(&self, file: File, head: Head, _: &mut gpui::AsyncApp) -> Result<()> {
        self.decoder.open(file, head, false)
    }
    pub fn control(&self, action: Action) {
        self.decoder.control(action)
    }
    pub fn frame_ready(&self) -> bool {
        self.visible.get() && self.decoder.frame_ready()
    }
    pub fn layout(&self, placement: Option<(andthen_core::Rect, f64)>) {
        self.decoder.layout_pin(placement);
    }
    pub fn present(&self, visible: bool) {
        if self.visible.replace(visible) != visible {
            self.decoder.present(visible)
        }
    }
}
