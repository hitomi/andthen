//! Inspect every item before asking providers for any payload. The passive
//! watcher, explicit copy and quick preview then read identical formats.
use super::super::{library, paste, permissions, services};
use andthen_application::input::{
    bubbles::{Activity, ReadError as Error, Reader},
    monitor::{Header, NativeSnapshot as Payload},
    output::{Format, NativeRead, Position},
};
use andthen_core::Rect;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSEvent, NSPasteboard, NSPasteboardAccessBehavior, NSPasteboardItem, NSPasteboardTypeFileURL,
    NSPasteboardTypeHTML, NSPasteboardTypeRTF, NSPasteboardTypeString,
};
use objc2_foundation::{NSArray, NSBundle, NSString, NSURL, NSURLComponents};
use objc2_uniform_type_identifiers::{UTType, UTTypeFolder};

pub(super) struct System;
impl Reader for System {
    fn activity(&self) -> Activity {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication();
        Activity {
            pid: app.as_ref().map_or(0, |a| a.processIdentifier()),
            bundle: app
                .and_then(|a| a.bundleIdentifier())
                .map(|b| b.to_string()),
            generation: NSPasteboard::generalPasteboard().changeCount() as i64,
            pressed: NSEvent::pressedMouseButtons() != 0,
        }
    }
    fn authorized(&self, bundle: Option<&str>) -> bool {
        permissions::allowed(bundle)
    }
    fn displays(&self) -> (Vec<Rect>, Vec<Rect>) {
        let Some(main) = objc2::MainThreadMarker::new() else {
            return Default::default();
        };
        let rect = |r: objc2_foundation::NSRect| {
            Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height)
        };
        objc2_app_kit::NSScreen::screens(main)
            .iter()
            .map(|s| (rect(s.frame()), rect(s.visibleFrame())))
            .unzip()
    }
    fn editor(&self, panel: i64) -> Option<andthen_application::input::bubbles::surface::Editor> {
        paste::capture(panel)
    }
    fn control(&self, bundle: Option<&str>, app: &str) {
        permissions::request_control(bundle, app);
    }
    fn generation(&self) -> Option<i64> {
        let board = NSPasteboard::generalPasteboard();
        let count = board.changeCount() as i64;
        if board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny {
            if let Some(app) = andthen_application::workspace::DesktopWorkspace::application() {
                app.clipboard(count).resume(count);
            }
            super::board_denied();
            return None;
        }
        Some(count)
    }
    fn header(&self) -> Option<Header> {
        self.generation()?;
        let h = header(&NSPasteboard::generalPasteboard());
        self.generation()?;
        Some(h)
    }
    fn position(&self) -> Rect {
        let p = NSEvent::mouseLocation();
        Rect {
            x: p.x,
            y: p.y,
            ..Rect::default()
        }
    }
    fn read(&self) -> Result<NativeRead, Error> {
        read(&NSPasteboard::generalPasteboard())
    }
    fn recognize(
        &self,
        pixels: std::sync::Arc<[u8]>,
        masks: Option<std::sync::Arc<[u8]>>,
        frame: Option<std::sync::Arc<andthen_application::input::ClipboardFrame>>,
        qr: bool,
    ) -> bool {
        crate::recognition::clipboard(pixels, masks, frame, qr)
    }
    fn vision(&self) -> Option<andthen_application::images::vision::Reader> {
        Some(library::read_image)
    }
}
pub(super) fn header(board: &NSPasteboard) -> Header {
    let mut header = Header {
        own_bundle: NSBundle::mainBundle()
            .bundleIdentifier()
            .map(|id| id.to_string()),
        empty: true,
        ..Default::default()
    };
    let marker = NSString::from_str("org.nspasteboard.source");
    let Some(types) = board.types() else {
        return header;
    };
    header.empty = !types.iter().any(|t| *t != *marker);
    if !header.empty && types.iter().any(|t| *t == *marker) {
        if let Some(items) = board.pasteboardItems() {
            for item in items.iter() {
                let value = item
                    .stringForType(&marker)
                    .map(|id| id.to_string())
                    .filter(|id| andthen_core::input::input_marker(id.as_bytes()))
                    .unwrap_or_default();
                header.markers.insert(value);
            }
        }
        if header.markers.is_empty() {
            header.markers.insert(String::new());
        }
    }
    header
}

fn file_path(raw: &NSString) -> Option<String> {
    let url = NSURL::URLWithString_encodingInvalidCharacters(raw, false)?;
    let parts = NSURLComponents::componentsWithURL_resolvingAgainstBaseURL(&url, false)?;
    let path = url.path()?.to_string();
    let encoded = parts.percentEncodedPath()?.to_string().to_ascii_lowercase();
    if !url.isFileURL()
        || !path.starts_with('/')
        || path.contains('\0')
        || encoded.contains("%2f")
        || encoded.contains("%00")
        || parts
            .encodedHost()
            .is_some_and(|h| !h.is_empty() && !h.to_string().eq_ignore_ascii_case("localhost"))
        || url.user().is_some()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(path)
}

fn describe(path: &str) -> Option<String> {
    autoreleasepool(|_| {
        let path = std::path::Path::new(path);
        if path.is_dir() {
            // SAFETY: immutable UTType constants.
            return unsafe { UTTypeFolder }
                .localizedDescription()
                .map(|s| s.to_string());
        }
        UTType::typeWithFilenameExtension(&NSString::from_str(path.extension()?.to_str()?))?
            .localizedDescription()
            .map(|s| s.to_string())
    })
}

pub(super) fn read(board: &NSPasteboard) -> Result<NativeRead, Error> {
    if board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny {
        return Err(Error::Denied);
    }
    if board
        .types()
        .is_some_and(|types| types.iter().any(|t| services::sensitive(&t.to_string())))
    {
        return Err(Error::Sensitive);
    }
    let items = board.pasteboardItems().ok_or(Error::Unsupported)?;
    extract(&items)
}
fn extract(items: &NSArray<NSPasteboardItem>) -> Result<NativeRead, Error> {
    if items.iter().any(|item| {
        item.types()
            .iter()
            .any(|t| services::sensitive(&t.to_string()))
    }) {
        return Err(Error::Sensitive);
    }
    if items.len() > 512 {
        return Err(Error::Unsupported);
    }
    // SAFETY: immutable AppKit pasteboard type identifier.
    let file = unsafe { NSPasteboardTypeFileURL };
    if items
        .iter()
        .any(|item| item.types().iter().any(|t| *t == *file))
    {
        let paths = items
            .iter()
            .map(|item| file_path(&*item.stringForType(file)?))
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Unsupported)?;
        let positions = (0..paths.len())
            .map(|item| Position {
                material: 0,
                file: Some(item),
                item,
                format: Format::FileUrl,
                offset: None,
            })
            .collect();
        return Ok(NativeRead {
            material: Payload::Files { paths, describe },
            positions,
        });
    }
    let mut positions = Vec::new();
    let mut members = items
        .iter()
        .enumerate()
        .map(|(index, item)| extract_item(&item, index, &mut positions))
        .collect::<Result<Vec<_>, _>>()?;
    let material = match members.len() {
        0 => return Err(Error::Unsupported),
        1 => members.pop().unwrap(),
        _ => Payload::Group(members),
    };
    Ok(NativeRead {
        material,
        positions,
    })
}
fn extract_item(
    item: &NSPasteboardItem,
    index: usize,
    positions: &mut Vec<Position>,
) -> Result<Payload, Error> {
    let mut record = |format, offset| {
        positions.push(Position {
            material: index,
            item: index,
            format,
            file: None,
            offset,
        })
    };
    let types = item.types();
    let get = |kind: &NSString| {
        types
            .iter()
            .any(|t| *t == *kind)
            .then(|| item.dataForType(kind))
            .flatten()
    };
    // SAFETY: immutable pasteboard type constants.
    let (plain, rtf, html) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypeRTF,
            NSPasteboardTypeHTML,
        )
    };
    let mut rich = |text, has_plain| {
        let rtf = get(rtf).map(|data| data.to_vec());
        let html = get(html).map(|data| data.to_vec());
        if has_plain {
            record(Format::Plain, None);
        }
        if rtf.is_some() {
            record(Format::Rtf, None);
        }
        if html.is_some() {
            record(Format::Html, None);
        }
        Payload::Text { text, rtf, html }
    };
    if let Some(text) = get(plain)
        .and_then(|d| String::from_utf8(d.to_vec()).ok())
        .filter(|s| !s.is_empty())
    {
        return Ok(rich(text, true));
    }
    for (kind, format) in [
        ("public.png", Format::Png),
        ("public.tiff", Format::Tiff),
        ("public.jpeg", Format::Jpeg),
        ("public.heic", Format::Heic),
    ] {
        if let Some(data) = get(&NSString::from_str(kind)) {
            let data = data.to_vec();
            if library::readable_image(&data) {
                record(format, None);
                if let Some(tag) = get(&NSString::from_str(super::super::clipboard::ITEM_INDEX)) {
                    let encoded = tag.to_vec().try_into().map_err(|_| Error::Unsupported)?;
                    record(
                        Format::ItemIndex,
                        Some(u32::from_le_bytes(encoded) as usize),
                    );
                }
                return Ok(Payload::Image {
                    data: std::sync::Arc::new(data),
                    masks: None,
                    preview: library::thumbnail,
                });
            }
        }
    }
    services::part(item, true)
        .filter(|s| !s.is_empty())
        .map(|text| rich(text, false))
        .ok_or(Error::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSData;

    #[test]
    fn native_image_positions_survive_extraction_and_detect_swaps_and_lost_formats() {
        use andthen_application::input::output::Layout;
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(4, 4)
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        let pixels = std::sync::Arc::new(encoded.into_inner());
        let image = || Payload::Image {
            data: pixels.clone(),
            masks: None,
            preview: library::thumbnail,
        };
        let expected = Layout::Mac.positions(&[image(), image(), image()]).unwrap();
        let native = |i| {
            super::super::super::clipboard::image_item(&pixels, i)
                .ok()
                .unwrap()
        };
        let mut members = vec![native(Some(0)), native(Some(1)), native(Some(2))];
        let observe = |members: &[_]| {
            extract(&NSArray::from_retained_slice(members))
                .unwrap()
                .positions
        };
        assert_eq!(observe(&members), expected);
        members.swap(0, 1);
        assert_ne!(observe(&members), expected);
        members.swap(0, 1);
        members[1] = native(None);
        assert_ne!(observe(&members), expected);
        let converted = NSPasteboardItem::new();
        let mut tiff = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(4, 4)
            .write_to(&mut tiff, image::ImageFormat::Tiff)
            .unwrap();
        assert!(converted.setData_forType(
            &NSData::with_bytes(tiff.get_ref()),
            &NSString::from_str("public.tiff")
        ));
        let positions = observe(&[converted]);
        assert_eq!(positions[0].format, Format::Tiff);
    }
    #[test]
    fn file_references_reject_hosts_escapes_and_embedded_nul() {
        for path in [
            "https://example.org/a",
            "file:///tmp/a%2fb",
            "file:///tmp/a%00b",
            "file://host/tmp/a",
            "file:///tmp/a?b",
            "file://user@localhost/tmp/test",
        ] {
            assert!(file_path(&NSString::from_str(path)).is_none(), "{path}");
        }
        assert_eq!(
            file_path(&NSString::from_str("file:///tmp/%E6%96%87%20%E4%BB%B6")).as_deref(),
            Some("/tmp/文 件")
        );
    }
    fn item(value: &str) -> objc2::rc::Retained<NSPasteboardItem> {
        let item = NSPasteboardItem::new();
        assert!(
            item.setData_forType(&NSData::with_bytes(value.as_bytes()), unsafe {
                NSPasteboardTypeString
            })
        );
        item
    }
    #[test]
    fn preserves_unicode_and_rejects_partial_or_sensitive_transfers() {
        let a = item("\u{feff}首行");
        let b = item("第二行");
        let entries = NSArray::from_slice(&[&*a, &*b]);
        let Payload::Group(group) = extract(&entries).unwrap().material else {
            panic!("lost member boundaries")
        };
        assert_eq!(group.len(), 2);
        assert_eq!(group[0].text(), Some("\u{feff}首行"));
        assert_eq!(group[1].text(), Some("第二行"));
        assert!(
            a.setString_forType(&NSString::from_str("file:///tmp/a"), unsafe {
                NSPasteboardTypeFileURL
            })
        );
        assert!(matches!(extract(&entries), Err(Error::Unsupported)));
        assert!(b.setData_forType(
            &NSData::with_bytes(&[]),
            &NSString::from_str("org.nspasteboard.ConcealedType")
        ));
        assert!(matches!(extract(&entries), Err(Error::Sensitive)));
    }
}
