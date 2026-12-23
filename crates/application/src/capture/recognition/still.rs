//! A scan is bound to the immutable composite, not an original underneath
//! redactions. Its source must still be valid when the user acts on a hit.
use crate::{
    content::{Permission, Selection},
    images::vision,
    input::ClipboardFrame,
    pins::registry::managed as pins,
};
use andthen_core::content::UseGrant;
use std::sync::Arc;

enum Source {
    Pin(String),
    Clipboard(Option<(Arc<ClipboardFrame>, Selection)>, UseGrant),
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
    pub fn clipboard(
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        frame: Option<(Arc<ClipboardFrame>, Selection)>,
        grant: UseGrant,
    ) -> Self {
        Self {
            pixels,
            markup,
            source: Source::Clipboard(frame, grant),
        }
    }
    pub(super) fn grant(&self) -> Option<&UseGrant> {
        match &self.source {
            Source::Clipboard(_, grant) => Some(grant),
            Source::Library(_, input) => input.single()?.use_grant(),
            _ => None,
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
            subject = subject.history(event, Default::default());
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
    pub fn current(&self) -> bool {
        self.pixels_current()
            && match &self.source {
                Source::Clipboard(frame, grant) => {
                    grant.can_recognize()
                        && frame
                            .as_ref()
                            .is_none_or(|(_, input)| input.allows(Permission::Process))
                }
                Source::Library(_, input) => input.single().is_some_and(|item| {
                    item.recognition_allowed() && item.allows(Permission::Process)
                }),
                _ => true,
            }
    }
    /// The initial scan, preview probe and every retry share the final
    /// permission check, even when the owning history preview has closed.
    pub fn recognize<T>(&self, read: impl FnOnce(Arc<[u8]>, Option<Arc<[u8]>>) -> T) -> Option<T> {
        self.current()
            .then(|| read(self.pixels.clone(), self.markup.clone()))
    }
    /// A disabled recognizer must not hide a valid history preview.
    pub fn pixels_current(&self) -> bool {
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
            Source::Clipboard(frame, _) => frame
                .as_ref()
                .is_none_or(|(source, input)| source.pixels_current(input)),
            Source::Library(subject, input) => subject.current() && input.valid(),
        }
    }
}
