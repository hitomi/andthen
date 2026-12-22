//! "Save as new" freezes the visible edit at click time.
//! Never inherit the old record ID, edit baseline or crop's screen position.
use super::DesktopWorkspace;
use crate::workspace::tasks::WriteSnapshot;
use crate::{images::publication::Render, library::new_record_id};
use andthen_core::Point;
use andthen_storage::{documents::ImageRecord, live::Live};
use std::sync::{Arc, Weak};
use uuid::Uuid;

// Both platform codecs lend the same two layers. The published ID never
// aliases the image the pin was opened from, even for an unchanged crop.
impl Raster<'_> {
    pub(super) fn publish(
        self,
        live: &Live,
        english: bool,
        access: &WriteSnapshot,
    ) -> Result<ImageRecord, i32> {
        let mut render = Render::import(
            new_record_id(),
            if english { "Pin Copy" } else { "贴图副本" }.into(),
            self.dimensions,
            self.composite,
            self.thumbnail,
        );
        render.origin = andthen_core::content::Origin::Operation;
        render.details.labels = self.labels;
        render.details.source = Some("AndThen".into());
        render.original = self.original;
        render.markup = self.markup;
        render.thumbnail = (!self.thumbnail.is_empty()).then_some(self.thumbnail);
        Ok(render
            .publish_authorized(live, None, None, || access.valid())?
            .record)
    }
}

struct Published {
    owner: Weak<Live>,
    id: Uuid,
    version: i64,
    digest: String,
    markup: Option<Vec<u8>>,
}
impl Published {
    fn finish(self, recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>)) -> bool {
        let (Some(current), Some(live)) = (DesktopWorkspace::store(), self.owner.upgrade()) else {
            return false;
        };
        if Arc::ptr_eq(&current, &live) {
            if let Some(library) = DesktopWorkspace::library() {
                library.notify_commit();
            }
            recognize(self.id, self.version, &self.digest, self.markup.as_deref());
            return true;
        }
        false
    }
}

/// The platform codec only returns dimensions and preview pixels.
/// The source pixels, target library and write receipt stay in Rust.
pub struct RasterInfo {
    pub size: Point,
    pub labels: Vec<String>,
    pub thumbnail: Vec<u8>,
}

impl RasterInfo {
    pub fn inspect(
        composite: &[u8],
        base: &[u8],
        marks: Option<&[u8]>,
        decode: impl Fn(&[u8], bool) -> Option<crate::pages::delivery::media::Image>,
    ) -> Option<Self> {
        let pixels = decode(composite, true)?;
        let size = Point::new(pixels.width.into(), pixels.height.into());
        let original = if base == composite {
            size
        } else {
            let layer = decode(base, false)?;
            Point::new(layer.width.into(), layer.height.into())
        };
        let labels = crate::markup::catalog_labels(marks, size, original)?;
        Some(Self {
            size,
            labels,
            thumbnail: pixels.thumbnail,
        })
    }
}

pub(crate) struct Raster<'a> {
    pub labels: Vec<String>,
    pub composite: &'a [u8],
    pub original: &'a [u8],
    pub markup: Option<&'a [u8]>,
    pub thumbnail: &'a [u8],
    pub dimensions: String,
}
struct Work(Weak<Live>, WriteSnapshot);
impl Work {
    fn publish(&self, snapshot: Raster<'_>, english: bool) -> Result<Published, i32> {
        let live = self.0.upgrade().ok_or(-14)?;
        let mut receipt = snapshot.publish(&live, english, &self.1)?;
        Ok(Published {
            owner: self.0.clone(),
            id: Uuid::parse_str(&receipt.id).map_err(|_| -2)?,
            version: receipt.version,
            digest: receipt.digest,
            markup: receipt.attachments[1].take(),
        })
    }
}

pub(super) fn save(
    picture: super::Picture,
    prepare: impl FnOnce(&[u8], &[u8], Option<&[u8]>) -> Option<RasterInfo> + Send + 'static,
    recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>) + 'static,
    finished: impl FnOnce() + 'static,
) -> bool {
    let (Some(live), Some(library)) = (DesktopWorkspace::store(), DesktopWorkspace::library())
    else {
        return false;
    };
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let work = Work(Arc::downgrade(&live), app.tasks.history_access());
    if app.tasks.check_open().is_err() || !work.1.valid() {
        return false;
    }
    let lease = library.begin_transfer();
    let en = super::english();
    let failure = if en {
        "Could not save a new capture."
    } else {
        "无法另存为新截图。"
    };
    crate::workspace::jobs::task(async move {
        let _lease = lease;
        let result = crate::workspace::jobs::runtime()
            .ok_or(failure)?
            .spawn_blocking(move || {
                let markup = picture.markup.as_deref();
                let info = prepare(&picture.composite, &picture.base, markup).ok_or(-2)?;
                let size = info.size;
                if !andthen_core::canvas::andthen_image_size_valid(size.x, size.y) {
                    return Err(-2);
                }
                work.publish(
                    Raster {
                        labels: info.labels,
                        dimensions: format!("{} × {} px", size.x, size.y),
                        composite: &picture.composite,
                        original: &picture.base,
                        markup,
                        thumbnail: &info.thumbnail,
                    },
                    en,
                )
            })
            .await
            .map_err(|_| failure)?;
        let receipt = result.map_err(|status| format!("{failure} ({status})"))?;
        if receipt.finish(recognize) {
            finished();
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_has_a_fresh_identity_and_stale_receipts_never_dispatch_ocr() {
        let path = std::env::temp_dir().join(new_record_id());
        let live = Live::open(&path, false, 1 << 28).unwrap();
        let ui = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let work = Work(Arc::downgrade(&live), app.tasks.history_access());
        let source = Uuid::new_v4();
        let save = || {
            let snapshot = Raster {
                labels: vec!["visible".into()],
                composite: b"masked",
                original: b"original",
                markup: Some(b"masks"),
                thumbnail: &[],
                dimensions: "19 × 23 px".into(),
            };
            work.publish(snapshot, true)
        };
        let publication = save().unwrap();
        assert_ne!(publication.id, source);
        assert_eq!(publication.version, 1);
        let mut seen = false;
        publication.finish(|_, _, _, masks| {
            seen = true;
            assert_eq!(masks, Some(b"masks".as_slice()));
        });
        assert!(seen);
        let late = save().unwrap();
        app.tasks.set_library_writable(false).unwrap();
        app.tasks.set_library_writable(true).unwrap();
        assert!(save().is_err());
        drop(app);
        drop(ui);
        drop(live);
        assert!(!late.finish(|_, _, _, _| panic!("late publication reached OCR")));
        assert!(matches!(save(), Err(-14)));
        std::fs::remove_dir_all(path).unwrap();
    }
}
