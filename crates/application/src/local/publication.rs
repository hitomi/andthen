//! New items share the v1 JSON document, event and binary plist intent with
//! the macOS reader. Never duplicate the original in the write journal.
use super::*;
#[cfg(test)]
use crate::images::publication::Render;
use crate::input::archive::{Content, Details};
use crate::input::monitor::Recognition;

pub(super) struct Saved {
    pub id: String,
    pub scan: Option<Recognition>,
}

fn imported(bytes: &[u8]) -> Result<image::DynamicImage> {
    let read = || -> image::ImageResult<_> {
        let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        reader.into_decoder()
    };
    let mut decoder = read().map_err(|_| Error::Invalid)?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > 16_777_216 || decoder.total_bytes() > 64 * 1024 * 1024 {
        return Err(Error::Invalid);
    }
    let orientation = decoder.orientation().map_err(|_| Error::Invalid)?;
    let mut pixels = image::DynamicImage::from_decoder(decoder).map_err(|_| Error::Invalid)?;
    pixels.apply_orientation(orientation);
    Ok(pixels)
}

/// The Windows image adapter accepts PNG. Canonicalize external files,
/// including their orientation, before passing them to the shared importer.
pub(crate) fn import_png(bytes: &[u8]) -> Option<(crate::pages::delivery::media::Image, Vec<u8>)> {
    let pixels = imported(bytes).ok()?;
    let mut png = Cursor::new(Vec::new());
    pixels.write_to(&mut png, ImageFormat::Png).ok()?;
    let (_, thumbnail) = preview(&pixels).ok()?;
    Some((
        crate::pages::delivery::media::Image {
            width: pixels.width(),
            height: pixels.height(),
            thumbnail,
        },
        png.into_inner(),
    ))
}

impl Library {
    #[cfg(test)]
    pub(super) fn save(&self, input: ClipboardContent) -> Result<String> {
        self.publish(input).map(|s| s.id)
    }

    /// Clipboard input. Files and screenshots use the shared importer and
    /// the editor's document transaction respectively.
    #[cfg(test)]
    fn publish(&self, input: ClipboardContent) -> Result<Saved> {
        use crate::input::monitor::NativeSnapshot;
        self.publish_snapshot(match input {
            ClipboardContent::Text(text) => NativeSnapshot::plain(text),
            ClipboardContent::Png(bytes) => NativeSnapshot::Image {
                data: bytes.into(),
                masks: None,
                preview: |_| None,
            },
        })
    }

    pub(super) fn publish_snapshot(
        &self,
        input: crate::input::monitor::NativeSnapshot,
    ) -> Result<Saved> {
        use crate::input::monitor::NativeSnapshot;
        let (bytes, masks) = match input {
            NativeSnapshot::Text { text, .. } if !text.is_empty() => {
                return Content {
                    text: &text,
                    ..Default::default()
                }
                .publish(&self.live)
                .map(|id| Saved { id, scan: None })
                .map_err(Into::into);
            }
            NativeSnapshot::Image { data, masks, .. } => (data, masks),
            _ => return Err(Error::Invalid),
        };
        let (dimensions, thumbnail) = preview(&decode(&bytes)?)?;
        let id = Content {
            image: Some(&bytes),
            masks: masks.as_deref(),
            thumbnail: Some(&thumbnail),
            details: Details {
                dimensions: Some(dimensions),
                ..Default::default()
            },
            ..Default::default()
        }
        .publish(&self.live)?;
        Ok(Saved {
            scan: crate::input::archive::pending_recognition(&self.live, &id)
                .ok()
                .flatten(),
            id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::tests::{Root, png};
    use andthen_storage::repository::Repository;

    #[test]
    fn index_request_tracks_the_exact_image_and_skips_cached_clipboard_duplicates() {
        let root = Root::new();
        let db = Library::open(&root.0).unwrap();
        let copy = || db.publish(ClipboardContent::Png(png())).unwrap();
        let published = copy();
        let target = published.scan.unwrap();
        assert_eq!(target.id.to_string().to_ascii_uppercase(), published.id);
        db.live
            .write(|db| {
                db.edit_metadata(&published.id, |body| {
                    let mut doc: serde_json::Value = serde_json::from_slice(body).unwrap();
                    assert_eq!(doc["imageID"], target.image);
                    assert_eq!(doc["version"], target.version);
                    doc["ocr"] = "已识别".into();
                    Ok(serde_json::to_vec(&doc).unwrap())
                })
            })
            .unwrap();
        let duplicate = copy();
        assert_eq!(duplicate.id, published.id);
        assert!(duplicate.scan.is_none());
    }

    #[test]
    fn interrupted_publication_survives_disconnect_and_replays_once() {
        for copied in [true, false] {
            let root = Root::new();
            let db = Library::open(&root.0).unwrap();
            let bytes = png();
            let (dimensions, thumb) = preview(&decode(&bytes).unwrap()).unwrap();
            let id = new_record_id();
            let now = 1200.;
            let intent = if copied {
                None
            } else {
                // Serialize a real edit, then interrupt a separate library
                // between the two durable publication steps.
                let other = Root::new();
                let source = Library::open(&other.0).unwrap();
                let published = Render::import(
                    id.clone(),
                    String::new(),
                    dimensions.clone(),
                    &bytes,
                    &thumb,
                )
                .publish(&source.live)
                .unwrap();
                let doc = serde_json::from_slice(&published.record.body).unwrap();
                Some(crate::images::publication::intent(&published.record, &doc).unwrap())
            };
            db.live
                .publish(|repo| {
                    repo.stage_image(&id, &bytes, now, |digest| {
                        intent.or_else(|| {
                            Content {
                                image: Some(&bytes),
                                thumbnail: Some(&thumb),
                                details: Details {
                                    dimensions: Some(dimensions.clone()),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                            .interrupted_intent(&id, now, digest)
                        })
                    })
                })
                .unwrap();
            assert_eq!(
                db.live.repository(Repository::pending_keys).unwrap(),
                std::slice::from_ref(&id)
            );
            drop(db);
            let file = root.0.join("Images-0001.sqlite");
            let away = root.0.join("away");
            std::fs::rename(&file, &away).unwrap();
            let db = Library::open(&root.0).unwrap();
            assert!(db.recovery_pending());
            assert!(db.page("images", "").cards.is_empty());
            let text = db.save(ClipboardContent::Text("其他内容".into())).unwrap();
            db.remove(&[text]).unwrap();
            drop(db);
            std::fs::rename(&away, &file).unwrap();
            for _ in 0..2 {
                let db = Library::open(&root.0).unwrap();
                assert!(!db.recovery_pending());
                assert!(
                    db.live
                        .repository(Repository::pending_keys)
                        .unwrap()
                        .is_empty()
                );
                let rows = &db.page("images", "").cards;
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].id, id);
                assert_eq!(rows[0].kind == "clipboard", copied);
                if !copied {
                    let body = db.live.repository(|r| r.body(&id)).unwrap().unwrap();
                    let record: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(record["origin"], "import");
                }
                assert!(matches!(db.content(&id),Ok(ClipboardContent::Png(image)) if image==bytes));
            }
        }
    }
}
