//! A native decoder receives a file path only. The Rust session owns the lease.
//! Version, creation stamp, source kind and catalog matching stay here.
use crate::{
    pages::{Card, Library, Title},
    workspace::DesktopWorkspace,
};
use andthen_core::recording::movie::Identity;
use andthen_storage::live::Live;
use serde::Deserialize;
use std::{
    path::Path,
    sync::{Arc, Weak},
};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    text: String,
    movie_stamp: Option<MovieStamp>,
    #[serde(default)]
    file_paths: Vec<String>,
}

/// Persist the file object and content metadata from the reviewed writer.
/// A metadata-only rename changes ctime. The explicit relink operation
/// verifies and replaces this stamp in the same transaction as the cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, Deserialize)]
pub(crate) struct MovieStamp {
    pub object: crate::recording::movie::Object,
    pub length: i64,
    pub modified: (i64, i64),
}

#[derive(PartialEq, Debug)]
pub struct Source {
    id: [u8; 16],
    created: f64,
    version: i64,
    pub recording: bool,
    pub path: String,
    stamp: Option<MovieStamp>,
}
impl Source {
    fn new(card: &Card) -> Option<Self> {
        if !card.video {
            return None;
        }
        let (path, stamp) = Self::resolve(&card.kind, &card.payload.body)?;
        Some(Self {
            id: card.key,
            version: card.version,
            created: card.payload.created,
            recording: card.kind == "recording",
            path,
            stamp,
        })
    }
    fn resolve(kind: &str, bytes: &[u8]) -> Option<(String, Option<MovieStamp>)> {
        let location: Location = serde_json::from_slice(bytes).ok()?;
        let path = match kind {
            "recording" => location.text,
            "clipboard" if location.file_paths.len() == 1 => {
                location.file_paths.into_iter().next()?
            }
            _ => return None,
        };
        if !Path::new(&path).is_absolute() || path.contains('\0') {
            return None;
        }
        Some((path, location.movie_stamp))
    }
    pub(super) fn identity(&self) -> Identity<'_> {
        Identity {
            id: self.id,
            created: self.created,
            version: self.version,
            recording: self.recording,
            path: &self.path,
        }
    }
}

pub struct Display {
    pub title: String,
    pub favorite: bool,
    pub source: Source,
}
impl Library {
    /// Gallery playback is explicitly triggered. A list follows its single
    /// active row, and dismissing the player returns to an empty selection.
    pub fn playback_in_list(&self) -> bool {
        !matches!(self.section(), "library" | "favorites" | "images")
    }

    pub fn player_target(&self, id: Uuid, command: &str) -> bool {
        use andthen_core::browse::navigation::Selection;
        if command == "player.play" {
            if self
                .frame()
                .and_then(|f| Source::new(f.lookup(id)?))
                .is_none()
            {
                return false;
            }
            self.set_selection(Selection::single(Some(id)));
        }
        if self.playback(id).is_none() {
            return false;
        }
        if command == "player.close" && self.playback_in_list() {
            self.set_selection(Selection::single(None));
        }
        true
    }

    pub fn playback(&self, id: Uuid) -> Option<Display> {
        let card = self.active_card()?;
        if card.key != *id.as_bytes() {
            return None;
        }
        let source = Source::new(&card)?;
        let title = match &card.title {
            Title::Text(text) if source.recording && !text.is_empty() => text.clone(),
            _ => Path::new(&source.path).file_name()?.to_str()?.to_owned(),
        };
        Some(Display {
            title,
            favorite: card.favorite,
            source,
        })
    }
}

pub struct Lease {
    event: Option<Uuid>,
    owner: Weak<Live>,
    origin: Weak<Card>,
    pub(super) source: Source,
}
impl Lease {
    pub(super) fn belongs(&self, store: &Arc<Live>) -> bool {
        self.owner.ptr_eq(&Arc::downgrade(store))
    }
    pub fn current(&self) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        if !app.store().is_some_and(|store| self.belongs(&store)) {
            return false;
        }
        let Some(card) = app.library.active_card() else {
            return false;
        };
        self.matches(&app.library, &card)
    }
    fn matches(&self, library: &Library, card: &Arc<Card>) -> bool {
        (self.recording() || library.copy_id(card) == self.event)
            && (self.origin.ptr_eq(&Arc::downgrade(card))
                || (card.key == self.source.id && Source::new(card).as_ref() == Some(&self.source)))
    }
}
impl Lease {
    pub fn acquire(id: Uuid) -> Option<Arc<Self>> {
        let app = DesktopWorkspace::application()?;
        let frame = app.library.frame()?;
        let card = frame.lookup(id)?;
        let source = Source::new(card)?;
        let event = if source.recording {
            None
        } else {
            Some(app.library.copy_id(card)?)
        };
        Some(Arc::new(Self {
            event,
            source,
            owner: Arc::downgrade(&app.store()?),
            origin: Arc::downgrade(card),
        }))
    }
    pub fn on_page(&self) -> bool {
        DesktopWorkspace::application().is_some_and(|app| {
            app.store().is_some_and(|live| self.belongs(&live))
                && app.library.frame().is_some_and(|f| {
                    f.lookup(self.id())
                        .is_some_and(|card| self.matches(&app.library, card))
                })
        })
    }
    pub fn id(&self) -> Uuid {
        Uuid::from_bytes(self.source.id)
    }
    pub fn recording(&self) -> bool {
        self.source.recording
    }
}

mod transport;
pub use transport::{Adjust, Transport};
mod player;
pub use player::{Access, Action, ActivePlayer, Handoff, Player, Sample};
pub(in crate::recording) mod review;
pub use review::{Decode, File, FrameReader, Head, Job, Result, Ticket, extract_frame, timeout};
pub(crate) use review::{file_ref, frame};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_designated_native_movie_path_is_authorized() {
        let local = std::env::temp_dir().join("录制 1.mp4");
        let input = |text: &str, files: Vec<&str>| {
            serde_json::to_vec(&serde_json::json!({"text":text,"filePaths":files})).unwrap()
        };
        let path = local.to_str().unwrap();
        let movie = input(path, vec![]);
        assert_eq!(
            Source::resolve("recording", &movie).map(|p| p.0).as_deref(),
            Some(path)
        );
        assert!(Source::resolve("clipboard", &movie).is_none());
        let clip = input("ignored", vec![path]);
        assert_eq!(
            Source::resolve("clipboard", &clip).map(|p| p.0).as_deref(),
            Some(path)
        );
        assert!(Source::resolve("note", &clip).is_none());
        assert!(Source::resolve("clipboard", &input("", vec![path, path])).is_none());
        assert!(Source::resolve("recording", &input("relative.mp4", vec![])).is_none());
        assert!(Source::resolve("recording", &input(&format!("{path}\0.mov"), vec![])).is_none());
    }
}
