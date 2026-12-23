//! "Save as new" freezes the visible edit at click time.
//! Never inherit the old record ID, edit baseline or crop's screen position.
use super::{DesktopWorkspace, Picture};
use crate::workspace::tasks::WriteSnapshot;
use crate::{
    images::publication::{Publication, Render},
    library::new_record_id,
};
use andthen_core::Point;
use andthen_storage::live::Live;
use std::sync::{Arc, Weak};
use uuid::Uuid;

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

fn publish(
    target: &Weak<Live>,
    access: &WriteSnapshot,
    picture: &Picture,
    info: RasterInfo,
    english: bool,
) -> Result<Publication, i32> {
    let live = target.upgrade().ok_or(-14)?;
    if !andthen_core::canvas::andthen_image_size_valid(info.size.x, info.size.y) {
        return Err(-2);
    }
    let mut render = Render::import(
        new_record_id(),
        if english { "Pin Copy" } else { "贴图副本" }.into(),
        format!("{} × {} px", info.size.x, info.size.y),
        &picture.composite,
        &info.thumbnail,
    );
    render.origin = andthen_core::content::Origin::Operation;
    render.details.labels = info.labels;
    render.details.source = Some("AndThen".into());
    render.original = &picture.base;
    render.markup = picture.markup.as_deref();
    render.thumbnail = (!info.thumbnail.is_empty()).then_some(&info.thumbnail);
    render.publish_authorized(&live, None, None, || access.valid())
}

fn finish(receipt: Publication, recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>)) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    if app
        .store()
        .is_none_or(|live| live.generation() != receipt.generation)
    {
        return false;
    }
    let selection = receipt.selection();
    let Some(item) = selection.single() else {
        return false;
    };
    let record = receipt.record;
    app.library.notify_commit();
    recognize(
        item.reference().id(),
        record.version,
        &record.digest,
        record.attachments[1].as_deref(),
    );
    true
}

pub(super) fn save(
    picture: Picture,
    prepare: impl FnOnce(&[u8], &[u8], Option<&[u8]>) -> Option<RasterInfo> + Send + 'static,
    recognize: impl FnOnce(Uuid, i64, &str, Option<&[u8]>) + 'static,
    finished: impl FnOnce() + 'static,
) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let Some(live) = app.store() else {
        return false;
    };
    let target = Arc::downgrade(&live);
    let access = app.tasks.history_access();
    if app.tasks.check_open().is_err() || !access.valid() {
        return false;
    }
    let lease = app.library.begin_transfer();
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
                publish(&target, &access, &picture, info, en)
            })
            .await
            .map_err(|_| failure)?;
        let receipt = result.map_err(|status| format!("{failure} ({status})"))?;
        if finish(receipt, recognize) {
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
        let target = Arc::downgrade(&live);
        let access = app.tasks.history_access();
        let source = Uuid::new_v4();
        let picture = Picture {
            document: super::super::Key {
                bytes: source.into_bytes(),
            },
            composite: b"masked".as_slice().into(),
            base: b"original".as_slice().into(),
            markup: Some(b"masks".as_slice().into()),
            capture: None,
        };
        let save = || {
            let info = RasterInfo {
                size: Point::new(19., 23.),
                labels: vec!["visible".into()],
                thumbnail: Vec::new(),
            };
            publish(&target, &access, &picture, info, true)
        };
        let publication = save().unwrap();
        assert_ne!(
            publication.selection().single().unwrap().reference().id(),
            source
        );
        assert_eq!(publication.record.version, 1);
        let mut seen = false;
        finish(publication, |_, _, _, masks| {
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
        assert!(!finish(late, |_, _, _, _| panic!(
            "late publication reached OCR"
        )));
        assert!(matches!(save(), Err(-14)));
        std::fs::remove_dir_all(path).unwrap();
    }
}
