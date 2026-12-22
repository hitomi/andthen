//! A scan is bound to the immutable composite, not an original underneath
//! redactions. Its source must still be valid when the user acts on a hit.
use crate::{images::vision, input::ClipboardFrame, pins::registry::managed as pins};
use std::sync::Arc;

enum Source {
    Pin(String),
    Clipboard(Option<Arc<ClipboardFrame>>),
    Library(vision::Subject),
}

pub struct Still {
    pub pixels: Arc<[u8]>,
    pub markup: Option<Arc<[u8]>>,
    source: Source,
}

impl Still {
    pub fn pin(owner: &str, image: pins::ImageSource) -> Self {
        Self {
            pixels: image.pixels(),
            markup: image.markup(),
            source: Source::Pin(owner.into()),
        }
    }
    pub fn clipboard(
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        frame: Option<Arc<ClipboardFrame>>,
    ) -> Self {
        Self {
            pixels,
            markup,
            source: Source::Clipboard(frame),
        }
    }
    pub fn library(subject: vision::Subject, pixels: Vec<u8>, markup: Option<Vec<u8>>) -> Self {
        Self {
            pixels: pixels.into(),
            markup: markup.map(Into::into),
            source: Source::Library(subject),
        }
    }
    pub fn pinned_to(&self, id: &str) -> bool {
        matches!(&self.source,Source::Pin(owner) if owner==id)
    }
    pub fn current(&self) -> bool {
        if self.pixels.is_empty() {
            return false;
        }
        match &self.source {
            Source::Pin(owner) => pins::original(owner).is_some_and(|image| {
                Arc::ptr_eq(&self.pixels, &image.pixels())
                    && match (&self.markup, image.markup()) {
                        (None, None) => true,
                        (Some(a), Some(b)) => Arc::ptr_eq(a, &b),
                        _ => false,
                    }
            }),
            Source::Clipboard(frame) => frame.as_ref().is_none_or(|source| source.pixels_current()),
            Source::Library(subject) => subject.current(),
        }
    }
}
