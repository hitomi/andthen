//! A scan is bound to the immutable composite, not an original underneath
//! redactions. Its source must still be valid when the user acts on a hit.
use crate::workspace::DesktopWorkspace;
use crate::{
    content::Selection, images::vision, input::ClipboardFrame, pins::registry::managed as pins,
};
use std::sync::Arc;

enum Source {
    Pin(String),
    Clipboard(u64),
    History(Arc<ClipboardFrame>, Selection),
    Library(vision::Subject, Selection),
}

pub struct Still {
    pub pixels: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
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
    /// A completed board read owns a new composite, independent of any
    /// original document or previously displayed quick-look page.
    pub fn clipboard(pixels: Arc<[u8]>, generation: u64) -> Self {
        Self {
            pixels,
            markup: None,
            source: Source::Clipboard(generation),
        }
    }
    pub(crate) fn history(
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        frame: Arc<ClipboardFrame>,
        selection: Selection,
    ) -> Self {
        Self {
            pixels,
            markup,
            source: Source::History(frame, selection),
        }
    }
    pub fn library(output: crate::pages::delivery::media::Output) -> Option<Self> {
        let input = output.selected_image?;
        let item = input.single()?;
        let digest = output.image.as_deref()?;
        if item.asset()?.digest != digest {
            return None;
        }
        let mut subject = vision::Subject::new(
            output.id,
            output.version,
            digest,
            output.revision.as_deref(),
        );
        if let Some(event) = output.history_event {
            if item.event() != Some(event) || item.member() != Some(0) {
                return None;
            }
            subject = subject.history(event);
        } else if item.reference().id() != output.id
            || item.reference().version() != Some(output.version as u64)
        {
            return None;
        }
        Some(Self {
            pixels: output.composite.into(),
            markup: output.markup.map(Into::into),
            source: Source::Library(subject, input),
        })
    }
    pub fn pinned_to(&self, id: &str) -> bool {
        matches!(&self.source,Source::Pin(owner) if owner==id)
    }
    /// Recheck the original image on both the first attempt and retries,
    /// including after the owning history preview closes.
    pub fn recognize<T>(&self, read: impl FnOnce(Arc<[u8]>, Option<Arc<[u8]>>) -> T) -> Option<T> {
        self.current()
            .then(|| read(self.pixels.clone(), self.markup.clone()))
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
            Source::Clipboard(generation) => DesktopWorkspace::generation() == Some(*generation),
            Source::History(frame, input) => input.valid() && frame.pixels_current(input),
            Source::Library(subject, input) => subject.current() && input.valid(),
        }
    }
}
