//! Real publication and revision checks shared by every desktop editor.
use super::*;
use crate::{markup::portable::Restored, pages::delivery::media};
use andthen_core::Rect;

fn publish(author: &Author, value: u8) -> Result<Publication, i32> {
    let d = Restored::decode(36, 32, None)
        .unwrap()
        .artwork(|_, _, _, _| Rect::default());
    let pixels = image::RgbaImage::from_pixel(36, 32, image::Rgba([value, 20, 10, 255]));
    let picture = d
        .snapshot(false, false)
        .unwrap()
        .export(pixels, |_, _| false)
        .unwrap();
    let frame = picture.rendered();
    author.publish(
        "test".into(),
        picture.metrics().unwrap(),
        frame.composite,
        frame.base,
        frame.markup,
        None,
    )
}

#[test]
fn opening_two_editors_cannot_overwrite_a_newer_library_version() {
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    {
        let live = Live::open(&root, false, 1 << 28).unwrap();
        let _desktop = DesktopWorkspace::isolated(live);
        let author = |t: &Timeline| {
            Author::resolve(t, Action::Save, DesktopWorkspace::store().unwrap(), None).unwrap()
        };
        let window = Timeline::default();
        let saved = publish(&author(&window), 14).unwrap();
        let base = &saved.baseline;
        let row = media::Output {
            id: window.id,
            edit_existing: true,
            version: base.version,
            image: base.image.clone(),
            original: base.original.clone(),
            app: base.source.clone(),
            ..Default::default()
        };
        window.accept(saved, |_, _, _, _| {});
        let initial = author(&window);
        initial.verify().unwrap();
        let first = edit_timeline(&row);
        let other = edit_timeline(&row);
        let stale = author(&other);
        stale.verify().unwrap();
        let update = publish(&author(&first), 20).unwrap();
        let version = update.record.version;
        let updated: serde_json::Value = serde_json::from_slice(&update.record.body).unwrap();
        assert_eq!(updated["origin"], "screenshot");
        assert!(version > row.version);
        let mut observed = None;
        first.accept(update, |id, v, digest, _| {
            observed = Some((id, v, digest.to_string()))
        });
        let (id, v, digest) = observed.unwrap();
        assert_eq!((id, v), (row.id, version));
        assert_ne!(Some(digest), row.image);
        let duplicate = publish(&author(&first), 20).unwrap();
        assert!(!duplicate.changed);
        first.accept(duplicate, |_, _, _, _| panic!("duplicate OCR"));
        assert_eq!(stale.verify(), Err(STALE));
        assert_eq!(initial.verify(), Err(STALE));
        assert!(matches!(publish(&stale, 33), Err(STALE)));
        author(&first).verify().unwrap();
        assert!(publish(&author(&first), 40).is_ok());
    }
    std::fs::remove_dir_all(root).unwrap();
}
