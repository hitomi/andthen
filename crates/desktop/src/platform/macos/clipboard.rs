//! Local formatting for immutable Rust frames. Never load HTML, follow
//! links or ask an external document provider to deserialize a preview.
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::{
    NSAttributedStringAppKitDocumentFormats, NSFont, NSFontAttributeName,
    NSFontDescriptorSymbolicTraits as Traits, NSStrikethroughStyleAttributeName,
    NSUnderlineStyleAttributeName, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSData, NSDate, NSDateFormatter, NSFileManager, NSNumber, NSRange,
    NSString, NSURL, NSURLComponents,
};

thread_local! {
    static DATES: std::cell::RefCell<std::collections::HashMap<&'static str, Retained<NSDateFormatter>>> = Default::default();
}
pub(crate) fn date(stamp: f64, template: &'static str) -> String {
    if !stamp.is_finite() {
        return String::new();
    }
    DATES.with_borrow_mut(|all| {
        let formatter = all.entry(template).or_insert_with(|| {
            let fmt = NSDateFormatter::new();
            fmt.setLocalizedDateFormatFromTemplate(&NSString::from_str(template));
            fmt
        });
        formatter
            .stringFromDate(&NSDate::dateWithTimeIntervalSince1970(stamp))
            .to_string()
    })
}

fn web_link(text: &str) -> Option<Retained<NSURL>> {
    if text.len() >= 1_000_000 {
        return None;
    }
    let (scheme, rest) = text.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || text
            .chars()
            .any(|c| c == '\\' || c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let url = NSURL::URLWithString_encodingInvalidCharacters(&NSString::from_str(text), false)?;
    if url.user().is_some() || url.password().is_some() {
        return None;
    }
    let host = NSURLComponents::componentsWithURL_resolvingAgainstBaseURL(&url, false)?
        .encodedHost()?
        .to_string();
    if host.is_empty() || host.contains('%') || host.starts_with('.') || host.contains("..") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority != host {
        let port = authority.strip_prefix(&host)?.strip_prefix(':')?;
        if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().ok()? == 0 {
            return None;
        }
    }
    if host.starts_with('[') {
        host.strip_prefix('[')?
            .strip_suffix(']')?
            .parse::<std::net::Ipv6Addr>()
            .ok()?;
    }
    Some(url)
}
pub(crate) fn link(text: &str) -> bool {
    web_link(text).is_some()
}
pub(crate) fn open_link(text: &str) -> bool {
    use andthen_core::intelligence::{Kind, suggest};
    let link = if suggest(text).kind == Kind::Email {
        NSURL::URLWithString(&NSString::from_str(&format!("mailto:{text}")))
    } else {
        web_link(text)
    };
    link.is_some_and(|url| NSWorkspace::sharedWorkspace().openURL(&url))
}
pub(crate) fn movie(paths: &[String]) -> bool {
    use objc2_uniform_type_identifiers::{UTType, UTTypeMovie};
    let [path] = paths else {
        return false;
    };
    if !path.starts_with('/') || path.contains('\0') {
        return false;
    }
    std::path::Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .and_then(|ext| UTType::typeWithFilenameExtension(&NSString::from_str(ext)))
        // SAFETY: immutable system type identifier.
        .is_some_and(|kind| kind.conformsToType(unsafe { UTTypeMovie }))
}
pub(crate) fn readable(path: &str) -> bool {
    path.starts_with('/')
        && !path.contains('\0')
        && NSFileManager::defaultManager().isReadableFileAtPath(&NSString::from_str(path))
}
pub(crate) fn reveal(path: &str) -> bool {
    if !readable(path) {
        return false;
    }
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
    true
}
pub(crate) fn rich_preview(bytes: &[u8], plain: &str) -> Option<String> {
    if !bytes.starts_with(br"{\rtf")
        || bytes
            .iter()
            .rev()
            .find(|b| !matches!(b, 0 | 9 | 10 | 13 | 32))
            != Some(&b'}')
    {
        return None;
    }
    autoreleasepool(|_| {
        // SAFETY: RTF only, no document attributes output pointer.
        let rich = unsafe {
            NSAttributedString::initWithRTF_documentAttributes(
                NSAttributedString::alloc(),
                &NSData::with_bytes(bytes),
                None,
            )
        }?;
        let text = rich.string();
        let body = text.to_string();
        if body.is_empty() || (body != plain && body.lines().ne(plain.lines())) {
            return None;
        }
        let mut index = 0;
        let mut out = String::new();
        while index < rich.length() {
            let mut range = NSRange::new(0, 0);
            // SAFETY: index was checked against this immutable string and
            // range remains writable for the duration of the call.
            let attrs = unsafe { rich.attributesAtIndex_effectiveRange(index, &mut range) };
            index = range
                .location
                .checked_add(range.length)
                .filter(|n| *n > index && *n <= rich.length())?;
            // SAFETY: immutable Foundation attribute-name constants.
            let (font, underline, strike) = unsafe {
                (
                    NSFontAttributeName,
                    NSUnderlineStyleAttributeName,
                    NSStrikethroughStyleAttributeName,
                )
            };
            let traits = attrs
                .objectForKey(font)
                .and_then(|v| v.downcast::<NSFont>().ok())
                .map(|f| f.fontDescriptor().symbolicTraits())
                .unwrap_or_else(Traits::empty);
            let enabled = |key| {
                attrs
                    .objectForKey(key)
                    .and_then(|v| v.downcast::<NSNumber>().ok())
                    .is_some_and(|n| n.intValue() != 0)
            };
            let tags = [
                (traits.contains(Traits::TraitBold), "strong"),
                (traits.contains(Traits::TraitItalic), "em"),
                (enabled(underline), "u"),
                (enabled(strike), "s"),
            ];
            for (yes, tag) in tags {
                if yes {
                    out.push('<');
                    out.push_str(tag);
                    out.push('>');
                }
            }
            out.push_str(
                &text
                    .substringWithRange(range)
                    .to_string()
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('\n', "<br>"),
            );
            for (yes, tag) in tags.into_iter().rev() {
                if yes {
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
        }
        Some(out)
    })
}

pub(crate) fn valid_html(data: &[u8]) -> bool {
    let text;
    let data = if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
        if !data.len().is_multiple_of(2) {
            return false;
        }
        let be = data[0] == 0xfe;
        let units = data[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                if be {
                    u16::from_be_bytes([pair[0], pair[1]])
                } else {
                    u16::from_le_bytes([pair[0], pair[1]])
                }
            })
            .collect::<Vec<_>>();
        let Ok(decoded) = String::from_utf16(&units) else {
            return false;
        };
        text = decoded;
        text.as_bytes()
    } else {
        data
    };
    andthen_core::input::clipboard::board_fragment(data)
}

use andthen_application::input::{
    monitor::NativeSnapshot as Item,
    output::{ClipboardDevice, CopyIntent, Layout, NativeWrite, Write},
};
use objc2::{MainThreadMarker, runtime::ProtocolObject};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeRTF,
    NSPasteboardTypeString, NSPasteboardWriting,
};
use objc2_foundation::NSBundle;

pub(crate) struct NativeBoard;
// The index is local to this one batch. No workspace id, content id or
// protection information is put on the system pasteboard.
pub(super) const ITEM_INDEX: &str = "org.andthen.clipboard.position";
type Objects = Retained<NSArray<ProtocolObject<dyn NSPasteboardWriting>>>;

pub(super) fn image_item(
    data: &[u8],
    index: Option<usize>,
) -> Result<Retained<NSPasteboardItem>, NativeWrite> {
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(NativeWrite::Unsupported);
    }
    let item = NSPasteboardItem::new();
    // SAFETY: immutable AppKit pasteboard type identifier.
    let png = unsafe { NSPasteboardTypePNG };
    if !item.setData_forType(&NSData::with_bytes(data), png) {
        return Err(NativeWrite::Failed);
    }
    if let Some(index) = index
        && !item.setData_forType(
            &NSData::with_bytes(&(index as u32).to_le_bytes()),
            &NSString::from_str(ITEM_INDEX),
        )
    {
        return Err(NativeWrite::Failed);
    }
    Ok(item)
}

/// The OS owns each immutable representation after writeObjects returns.
/// Do all format validation and encoding before changing pasteboard ownership.
fn objects(items: &[Item]) -> Result<Objects, NativeWrite> {
    // SAFETY: immutable AppKit pasteboard type identifiers.
    let (plain, rtf, html) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypeRTF,
            NSPasteboardTypeHTML,
        )
    };
    let mut native: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
    for (position, value) in items.iter().enumerate() {
        match value {
            Item::Image { data, .. } => {
                let item = image_item(data, (items.len() > 1).then_some(position))?;
                native.push(ProtocolObject::from_retained(item));
            }
            Item::Text {
                text,
                rtf: rich,
                html: page,
            } => {
                let item = NSPasteboardItem::new();
                let put = |data: &[u8], kind: &NSString| {
                    item.setData_forType(&NSData::with_bytes(data), kind)
                        .then_some(())
                        .ok_or(NativeWrite::Failed)
                };
                put(text.as_bytes(), plain)?;
                if let Some(bytes) = rich {
                    if rich_preview(bytes, text).is_none() {
                        return Err(NativeWrite::Unsupported);
                    }
                    put(bytes, rtf)?;
                }
                if let Some(bytes) = page {
                    if !valid_html(bytes) {
                        return Err(NativeWrite::Unsupported);
                    }
                    put(bytes, html)?;
                }
                native.push(ProtocolObject::from_retained(item));
            }
            Item::Files { paths, .. } => {
                for path in paths {
                    if !readable(path) {
                        return Err(NativeWrite::Failed);
                    }
                    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
                    native.push(ProtocolObject::from_retained(url));
                }
            }
            Item::Group(_) => return Err(NativeWrite::Unsupported),
        }
    }
    Ok(NSArray::from_retained_slice(&native))
}

impl ClipboardDevice for NativeBoard {
    fn sequence(&self) -> Option<super::Sequence> {
        andthen_application::platform::ClipboardSource::sequence(&super::System).ok()
    }
    fn layout(&self) -> Layout {
        Layout::Mac
    }
    fn write(&self, items: &[Item], intent: CopyIntent) -> NativeWrite {
        // Probe clicks must use their synthetic board, even if hit testing
        // accidentally lands on a neighbouring copy button.
        if cfg!(any(feature = "operation-probe", feature = "editor-probe")) {
            panic!("a GPUI probe tried to write to the system clipboard");
        }
        if MainThreadMarker::new().is_none() {
            return NativeWrite::Failed;
        }
        let Some(positions) = self.layout().positions(items) else {
            return NativeWrite::Unsupported;
        };
        autoreleasepool(|_| {
            let native = match objects(items) {
                Ok(value) => value,
                Err(outcome) => return outcome,
            };
            let board = NSPasteboard::generalPasteboard();
            let application = NSBundle::mainBundle()
                .bundleIdentifier()
                .map(|s| s.to_string());
            if !intent.current(&super::System) {
                return NativeWrite::Failed;
            }
            let generation = board.clearContents();
            if board.changeCount() != generation {
                return NativeWrite::Cleared(generation as i64);
            }
            // AppKit's true result certifies the entire ordered batch. A false
            // result cannot certify that none of the provider objects landed.
            let complete = board.writeObjects(&native);
            NativeWrite::Written {
                generation: generation as i64,
                application,
                positions: if complete { positions } else { Vec::new() },
            }
        })
    }
}

pub(super) fn publish_item(item: Item, intent: CopyIntent) -> Write {
    let items = std::slice::from_ref(&item);
    let Some(expected) = Layout::Mac.positions(items) else {
        return Write::Unsupported;
    };
    NativeBoard.write(items, intent).settle(&expected)
}

pub(crate) fn publish_library_checked(
    value: &andthen_application::pages::delivery::media::Output,
    intent: CopyIntent,
) -> Write {
    if !value.composite.is_empty() {
        return super::services::publish_png(&value.composite, intent);
    }
    if !value.files.is_empty() {
        return publish_item(
            Item::Files {
                paths: value.files.clone(),
                describe: |_| None,
            },
            intent,
        );
    }
    let Some(text) = value.text.as_ref() else {
        return Write::Unsupported;
    };
    let mut item = Item::plain(text.clone());
    if value.rich.is_some() {
        let Some(formats) = value.rich_formats() else {
            return Write::Unsupported;
        };
        let get = |key: &str| {
            formats
                .get(key)
                .and_then(|v| v.as_data())
                .map(<[u8]>::to_vec)
        };
        let (rtf, html) = (get("public.rtf"), get("public.html"));
        if rtf.is_none() && html.is_none() {
            return Write::Unsupported;
        }
        item = Item::Text {
            text: text.clone(),
            rtf,
            html,
        };
    }
    publish_item(item, intent)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_preview_rejects_credentials_and_disguised_authorities() {
        assert!(link("https://example.com:8443/path"));
        for text in [
            "file:///private/test",
            "http://name@host.test",
            "http://host.test:0",
            "https://host.test:99999",
            "https://a..b",
            "https://host.test/ bad",
        ] {
            assert!(!link(text), "{text}");
        }
    }
    #[test]
    fn rtf_is_local_and_matches_the_plain_body() {
        let rtf = br"{\rtf1\ansi hello \b world\b0 }";
        assert!(rich_preview(rtf, "HELLO").is_none());
        assert!(rich_preview(&rtf[..rtf.len() - 1], "hello world").is_none());
        let displayed = rich_preview(rtf, "hello world").unwrap();
        assert!(displayed.contains("<strong>world</strong>"));
    }
}
