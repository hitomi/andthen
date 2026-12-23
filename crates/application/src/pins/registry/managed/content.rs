//! A pin owns its displayed copy. Opening it as input never resolves the
//! former source record or inherits any right to modify that record.
use super::*;
use crate::recording::media::playback::{self, FrameReader, Head};
use crate::{
    content::Origin, content::Reader, content::Selection, workspace::tasks::Error,
    workspace::tasks::Tasks,
};
use std::rc::Rc;

pub(crate) fn available() -> bool {
    HOST.get().is_some()
}

#[derive(Clone)]
pub(crate) enum Payload {
    Text(Arc<str>),
    Image(Arc<[u8]>, Option<Arc<[u8]>>),
    Video(Movie, Point),
}
impl Payload {
    pub(crate) fn video(
        file: &andthen_core::content::FileRef,
        reader: FrameReader,
    ) -> Result<Self, Error> {
        let (verified, _, _) = playback::frame(file, 0., reader)?;
        Ok(Self::Video(
            verified.movie(Head::default()),
            verified.size(),
        ))
    }
    pub(crate) fn mount(
        self,
        source: Option<Uuid>,
        anchor: Option<andthen_core::Rect>,
        done: MountReceipt,
    ) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        register(&app);
        let (content, size) = match self {
            Self::Video(movie, size) => return pin_verified_movie(movie, source, size, done),
            Self::Text(text) => {
                if text.is_empty() {
                    return false;
                }
                let (w, h) = crate::pins::text::viewport(&text);
                (Content::Text(text, None), Point::new(w, h))
            }
            Self::Image(bytes, markup) => {
                let picture = Picture {
                    document: Key {
                        bytes: Uuid::new_v4().into_bytes(),
                    },
                    base: bytes.clone(),
                    composite: bytes,
                    markup,
                    capture: None,
                };
                let Some(size) = picture.size() else {
                    return false;
                };
                (Content::Image(picture, false), size)
            }
        };
        open_content(content, source, anchor, false, size, done)
    }
}

#[derive(Clone)]
pub struct SelectionRequest {
    id: Key,
    text_revision: Option<u64>,
    reader: Reader,
    payload: Payload,
}
impl SelectionRequest {
    pub fn new(window: &str) -> Result<Self, Error> {
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        let id = Key::parse(window).ok_or(Error::Invalid)?;
        let registry = app.pins.borrow();
        let instance = registry
            .managed
            .rows
            .get(&id)
            .filter(|p| {
                p.mounted
                    && p.turning.is_none()
                    && p.picture_editor.upgrade().is_none()
                    && !p.editing
                    && !p.composing
            })
            .ok_or(Error::Stale)?;
        // The recovery timer also advances for moves, opacity and playback.
        // Only text uses a revision here. Media already has its own identity.
        let (text_revision, payload) = if let Some(pic) = &instance.picture {
            (
                None,
                Payload::Image(pic.composite.clone(), pic.markup.clone()),
            )
        } else if let Some(movie) = &instance.sheet.video {
            (
                None,
                Payload::Video(
                    movie.clone(),
                    Point::new(instance.frame.width, instance.frame.height),
                ),
            )
        } else {
            let body = registry.texts.get(id).ok_or(Error::Missing)?;
            (Some(body.revision), Payload::Text(body.text))
        };
        Ok(Self {
            id,
            text_revision,
            reader: app.tasks.reader()?,
            payload,
        })
    }

    pub fn current(&self) -> bool {
        let Ok(now) = Self::new(&self.id.name()) else {
            return false;
        };
        self.reader.scope == now.reader.scope
            && Arc::ptr_eq(&self.reader.live, &now.reader.live)
            && self.text_revision == now.text_revision
            && match (&self.payload, &now.payload) {
                (Payload::Image(a, m), Payload::Image(b, n)) => Arc::ptr_eq(a, b) && m == n,
                (Payload::Text(a), Payload::Text(b)) => Arc::ptr_eq(a, b),
                (Payload::Video(a, _), Payload::Video(b, _)) => {
                    a.stamp == b.stamp && a.path == b.path
                }
                _ => false,
            }
    }

    /// Validate and flatten any image annotations on a worker.
    pub fn selection(self) -> Result<Selection, Error> {
        match self.payload {
            Payload::Text(body) => self.reader.temporary(body, Origin::Selection),
            Payload::Video(movie, _) => self
                .reader
                .temporary_video(movie.reference(), Origin::Selection),
            Payload::Image(pixels, markup) => {
                self.reader
                    .temporary_image(pixels, markup, Origin::Selection)
            }
        }
    }
}
fn workspace(owner: &Tasks) -> Option<Rc<Application>> {
    DesktopWorkspace::application().filter(|app| std::ptr::eq(owner, Rc::as_ptr(&app.tasks)))
}
pub(crate) fn unresolved_copies(owner: &Tasks) -> bool {
    workspace(owner).is_some_and(|app| {
        app.pins
            .try_borrow()
            .map_or(true, |r| !r.managed.copies.lock().unwrap().is_empty())
    })
}
pub(crate) fn pending_copies(owner: &Tasks) -> Vec<(Uuid, Uuid)> {
    let Some(app) = workspace(owner) else {
        return vec![];
    };
    let Ok(r) = app.pins.try_borrow() else {
        return vec![];
    };
    r.managed
        .copies
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(id, (version, failed))| {
            failed
                .is_some()
                .then_some((Uuid::from_bytes(id.bytes), *version))
        })
        .collect()
}
pub(crate) fn retry_copy(owner: &Tasks, id: Uuid, version: Uuid) -> Result<(), Error> {
    let app = workspace(owner).ok_or(Error::Retired)?;
    let mut registry = app.pins.try_borrow_mut().map_err(|_| Error::Stale)?;
    let key = Key {
        bytes: id.into_bytes(),
    };
    let job = {
        let mut copies = registry.managed.copies.lock().unwrap();
        let (_, failed) = copies
            .get_mut(&key)
            .filter(|(v, _)| *v == version)
            .ok_or(Error::Stale)?;
        failed.take().ok_or(Error::Stale)?
    };
    registry.managed.submit(job);
    Ok(())
}

use crate::workspace::tasks::{Pending, runtime::Actions};
pub(crate) static REPAIR: Actions = Actions {
    label: (
        "贴窗恢复记录未写入。重试只更新恢复记录。",
        "Retry writing the pin recovery record without opening another window.",
    ),
    retry: Some(|owner, item, _| retry_copy(owner, item.key, item.token).map(|()| None)),
    abandon: None,
    folder: false,
};
pub(crate) fn append_pending(owner: &Tasks, out: &mut Vec<Pending>) {
    out.extend(
        pending_copies(owner)
            .into_iter()
            .map(|(key, token)| Pending::new(owner, key, token, &REPAIR)),
    );
}
