//! Native Rust library client. Database access, image decode and catalog
//! mutations run serially on the connection's thread, outside GPUI borrows.
//! The view retains a bounded page and no full-resolution screenshots.
pub mod browser;
pub(crate) mod profile;
pub use profile::Session;
mod publication;
#[cfg(test)]
use crate::library::Mutation;
use crate::library::new_record_id;
#[cfg(test)]
use crate::platform::ClipboardContent;
use andthen_storage::live::Live;
use image::{ImageDecoder, ImageFormat, codecs::png::PngDecoder};
pub(crate) use publication::import_png;
#[cfg(test)]
use serde::Deserialize;
use std::sync::Arc;
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Database(i32),
    Unavailable,
    Invalid,
    Offline,
}
impl From<i32> for Error {
    fn from(code: i32) -> Self {
        Self::Database(code)
    }
}
type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
#[derive(Deserialize)]
struct Body {
    id: String,
    text: String,
    #[serde(rename = "imageID")]
    image: Option<String>,
}

pub(crate) fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(|_| Error::Invalid)?;
    let (w, h) = decoder.dimensions();
    if w > 16384
        || h > 16384
        || u64::from(w) * u64::from(h) > 16_777_216
        || decoder.total_bytes() > 64 * 1024 * 1024
    {
        return Err(Error::Invalid);
    }
    image::DynamicImage::from_decoder(decoder).map_err(|_| Error::Invalid)
}
pub(crate) fn preview_bytes(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    preview(&decode(bytes).ok()?).ok()
}

pub(crate) fn preview(image: &image::DynamicImage) -> Result<(String, Vec<u8>)> {
    let (w, h) = (image.width(), image.height());
    let mut out = Cursor::new(Vec::new());
    image
        .thumbnail(420, 300)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|_| Error::Invalid)?;
    Ok((format!("{w} × {h}"), out.into_inner()))
}

#[derive(Default)]
pub(crate) struct Recovery {
    pub images: Vec<i32>,
    pub publications: Vec<(uuid::Uuid, i32)>,
}

/// Reconcile physical appends before trying any missing material. Both
/// opening the library and reconnecting a volume use this same order.
pub(crate) fn recover(live: &Live) -> std::result::Result<Recovery, i32> {
    let images = live.publish(crate::images::recover)?;
    let publications = live.recover_publications()?;
    Ok(Recovery {
        images,
        publications,
    })
}

pub struct Library {
    live: Arc<Live>,
    recovery: Recovery,
}
impl Library {
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_at(root, false)
    }
    pub(crate) fn open_at(root: &Path, existing: bool) -> Result<Self> {
        Self::from_store(Live::open(root, existing, 4 << 30)?)
    }
    pub fn from_store(live: Arc<Live>) -> Result<Self> {
        let recovery = recover(&live)?;
        Ok(Self { live, recovery })
    }

    pub fn publication_issues(&self) -> &[(uuid::Uuid, i32)] {
        &self.recovery.publications
    }

    pub fn store(&self) -> Arc<Live> {
        self.live.clone()
    }

    pub fn recovery_pending(&self) -> bool {
        !self.recovery.images.is_empty() || !self.publication_issues().is_empty()
    }

    #[cfg(test)]
    pub fn favorite(&self, id: String) -> Result<()> {
        Mutation::ToggleFavorite { id }
            .publish(&self.live)
            .map_err(|err| match err {
                crate::library::Error::Database(code) => Error::Database(code),
                _ => Error::Invalid,
            })
    }
    #[cfg(test)]
    pub fn remove(&self, ids: &[String]) -> Result<()> {
        self.live
            .publish_record(false, |repo| repo.remove(ids))
            .map_err(Into::into)
    }
    #[cfg(test)]
    pub fn content(&self, id: &str) -> Result<ClipboardContent> {
        self.checked_content(id, None)
    }

    #[cfg(test)]
    fn checked_content(
        &self,
        id: &str,
        visible: Option<&crate::pages::Card>,
    ) -> Result<ClipboardContent> {
        let bytes = self
            .live
            .repository(|repo| repo.body(id))?
            .ok_or(Error::Unavailable)?;
        if let Some(card) = visible
            && card.payload.body != bytes
        {
            return Err(Error::Invalid);
        }
        let body: Body = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
        if body.id != id {
            return Err(Error::Invalid);
        }
        if let Some(digest) = body.image {
            let png = self.live.image(&digest)?.ok_or(Error::Offline)?;
            return Ok(ClipboardContent::Png(png));
        }
        Ok(ClipboardContent::Text(body.text))
    }
}

type Task = Box<dyn FnOnce(Result<&Library>) + Send>;
struct Client(async_channel::Sender<Task>);
impl Client {
    fn spawn(open: impl FnOnce() -> Result<Library> + Send + 'static) -> Result<Self> {
        let (tx, rx) = async_channel::bounded::<Task>(8);
        std::thread::Builder::new()
            .name("AndThen library".into())
            .spawn(move || {
                let library = open();
                while let Ok(task) = rx.recv_blocking() {
                    task(library.as_ref().map_err(|e| *e));
                }
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(Self(tx))
    }
    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Library) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = async_channel::bounded(1);
        self.0
            .send(Box::new(move |lib| {
                let _ = tx.try_send(lib.and_then(work));
            }))
            .await
            .map_err(|_| Error::Unavailable)?;
        rx.recv().await.map_err(|_| Error::Unavailable)?
    }
}

#[cfg(test)]
mod tests;
