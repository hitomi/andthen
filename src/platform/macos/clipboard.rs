mod accessibility;

use crate::clipboard::{MAX_BYTES, MAX_ITEMS, MAX_TEXT, PIN_BYTES};
pub(crate) use accessibility::{Destination, caret, destination};
use andthen_next::{
    Content,
    clipboard_history::{CopyRecord, RichText, Source},
};
use anyhow::{bail, ensure};
use block2::RcBlock;
use objc2::{
    AnyThread,
    rc::{Retained, autoreleasepool},
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSAttributedStringAppKitDocumentFormats, NSPasteboard, NSPasteboardAccessBehavior,
    NSPasteboardItem, NSPasteboardWriting, NSRunningApplication, NSWorkspace,
    NSWorkspaceApplicationKey, NSWorkspaceDidDeactivateApplicationNotification,
};
use objc2_foundation::{
    NSArray, NSAttributedString, NSBundle, NSData, NSNotification, NSOperationQueue, NSString,
    NSURL, ns_string,
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::Rc,
    time::Duration,
};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

pub(crate) fn sequence() -> Option<u64> {
    Some(NSPasteboard::generalPasteboard().changeCount() as u64)
}

fn image_types() -> [(&'static NSString, &'static str); 9] {
    [
        (ns_string!("public.png"), "image/png"),
        (ns_string!("public.tiff"), "image/tiff"),
        (ns_string!("public.jpeg"), "image/jpeg"),
        (ns_string!("public.heic"), "image/heic"),
        (ns_string!("com.compuserve.gif"), "image/gif"),
        (ns_string!("org.webmproject.webp"), "image/webp"),
        (ns_string!("public.svg-image"), "image/svg+xml"),
        (ns_string!("com.microsoft.bmp"), "image/bmp"),
        (ns_string!("public.pbm"), "image/x-portable-anymap"),
    ]
}

/// GPUI combines multiple strings and drops images from mixed copies.
/// Prepare each item's representations before taking pasteboard ownership.
pub(crate) fn write_items(copy: &CopyRecord, _: &gpui::App) -> anyhow::Result<()> {
    ensure!(
        (1..=MAX_ITEMS).contains(&copy.parts.len()),
        "Invalid pasteboard item count"
    );
    autoreleasepool(|_| {
        let mut objects = Vec::with_capacity(copy.parts.len());
        for (index, part) in copy.parts.iter().enumerate() {
            let object = NSPasteboardItem::new();
            let put = |kind: &NSString, bytes: &[u8]| -> anyhow::Result<()> {
                ensure!(
                    !bytes.is_empty() && object.setData_forType(&NSData::with_bytes(bytes), kind),
                    "Could not prepare pasteboard item"
                );
                Ok(())
            };
            match part {
                Content::Text(text) => {
                    let format = copy.formats.iter().find(|f| f.part() == index);
                    if let Some(rtf) = format.and_then(RichText::rtf) {
                        put(ns_string!("public.rtf"), rtf.as_bytes())?;
                    }
                    if let Some(html) = format.and_then(RichText::html) {
                        put(ns_string!("public.html"), html.as_bytes())?;
                    }
                    put(ns_string!("public.utf8-plain-text"), text.as_bytes())?;
                }
                Content::Image { mime, bytes } => {
                    let Some((kind, _)) = image_types().into_iter().find(|(_, ty)| ty == mime)
                    else {
                        bail!("Unsupported pasteboard image");
                    };
                    put(kind, bytes)?;
                }
                Content::Path(_) => bail!("Unsupported pasteboard item"),
            }
            objects.push(ProtocolObject::from_retained(object));
        }
        let objects =
            NSArray::<ProtocolObject<dyn NSPasteboardWriting>>::from_retained_slice(&objects);
        let board = NSPasteboard::generalPasteboard();
        let generation = board.clearContents();
        ensure!(
            board.changeCount() == generation,
            "Pasteboard ownership lost"
        );
        ensure!(board.writeObjects(&objects), "Pasteboard write failed");
        Ok(())
    })
}

pub(crate) fn published(image: Option<gpui::ImageFormat>) -> bool {
    let format = match image {
        None => ns_string!("public.utf8-plain-text"),
        Some(image) => {
            let Some((kind, _)) = image_types()
                .into_iter()
                .find(|(_, mime)| *mime == image.mime_type())
            else {
                return false;
            };
            kind
        }
    };
    NSPasteboard::generalPasteboard()
        .types()
        .is_some_and(|types| types.containsObject(format))
}

pub(crate) fn is_key(window: &gpui::Window) -> bool {
    super::native_window(window).is_some_and(|panel| panel.isKeyWindow())
}

pub(crate) fn application(path: &Path) -> Option<(String, String)> {
    if !path.extension()?.eq_ignore_ascii_case("app") || !path.is_dir() {
        return None;
    }
    autoreleasepool(|_| {
        let url = NSURL::from_directory_path(path)?;
        let bundle = NSBundle::bundleWithURL(&url)?;
        let id = bundle.bundleIdentifier()?.to_string();
        if id.is_empty()
            || id.contains(['/', '\\', ':'])
            || id.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let name = [
            ns_string!("CFBundleDisplayName"),
            ns_string!("CFBundleName"),
        ]
        .into_iter()
        .find_map(|key| {
            let value = bundle
                .objectForInfoDictionaryKey(key)?
                .downcast::<NSString>()
                .ok()?;
            let name = value.to_string();
            (!name.trim().is_empty() && !name.chars().any(char::is_control)).then_some(name)
        })
        .or_else(|| path.file_stem()?.to_str().map(str::to_owned))?;
        Some((id, name))
    })
}

pub(crate) fn application_name(id: &str) -> Option<String> {
    autoreleasepool(|_| {
        let url = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(id))?;
        let (identifier, name) = application(&url.to_file_path()?)?;
        (identifier == id).then_some(name)
    })
}

// A copy followed by an immediate app switch can precede the next poll.
// Keep the first app to leave for that change, including an unknown source.
pub(crate) struct Sources {
    last: Rc<RefCell<Option<Departure>>>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

struct Departure {
    sequence: u64,
    source: Option<String>,
}

fn source(app: &NSRunningApplication) -> Option<String> {
    if *app == *NSRunningApplication::currentApplication()
        || unsafe { IsSecureEventInputEnabled() } != 0
    {
        return None;
    }
    Some(app.bundleIdentifier()?.to_string())
}

impl Sources {
    pub(crate) fn observe() -> Self {
        let last = Rc::new(RefCell::new(None::<Departure>));
        let departing = last.clone();
        let callback = RcBlock::new(move |note: NonNull<NSNotification>| {
            let Some(count) = sequence() else { return };
            if departing
                .borrow()
                .as_ref()
                .is_some_and(|d| d.sequence == count)
            {
                return;
            }
            // The workspace provides the outgoing application for this notification.
            let app = unsafe {
                note.as_ref()
                    .userInfo()
                    .and_then(|info| info.objectForKey(NSWorkspaceApplicationKey))
            }
            .and_then(|value| value.downcast::<NSRunningApplication>().ok());
            *departing.borrow_mut() = Some(Departure {
                sequence: count,
                source: app.as_deref().and_then(source),
            });
        });
        // Both the GPUI listener and the notification run on the main queue.
        let observer = unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidDeactivateApplicationNotification),
                    None,
                    Some(&NSOperationQueue::mainQueue()),
                    &callback,
                )
        };
        Self { last, observer }
    }

    pub(crate) fn for_change(&self, count: u64) -> Option<String> {
        if let Some(departure) = self.last.borrow().as_ref()
            && departure.sequence == count
        {
            return departure.source.clone();
        }
        source(&*NSWorkspace::sharedWorkspace().frontmostApplication()?)
    }
}

impl Drop for Sources {
    fn drop(&mut self) {
        unsafe {
            NSWorkspace::sharedWorkspace()
                .notificationCenter()
                .removeObserver((*self.observer).as_ref())
        };
    }
}

fn sensitive(kind: &NSString) -> bool {
    matches!(
        kind.to_string().as_str(),
        "org.nspasteboard.ConcealedType"
            | "org.nspasteboard.TransientType"
            | "org.nspasteboard.AutoGeneratedType"
            | "com.agilebits.onepassword"
            | "com.apple.is-remote-clipboard-sensitive"
    )
}

/// Explicit pinning needs only the first supported item, without history metadata.
pub(crate) fn current(expected: u64, accepts: fn(&Content) -> bool) -> Option<Content> {
    autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        if board.changeCount() as u64 != expected
            || board.accessBehavior() == NSPasteboardAccessBehavior::AlwaysDeny
        {
            return None;
        }
        let file = ns_string!("public.file-url");
        for item in board.pasteboardItems()?.iter() {
            let part = if item.types().containsObject(file) {
                item.stringForType(file)
                    .and_then(|url| file_path(&url))
                    .map(Content::Path)
            } else {
                let mut remaining = PIN_BYTES;
                extract(&item, &mut remaining, None)
            };
            if let Some(part) = part.filter(accepts) {
                return (board.changeCount() as u64 == expected).then_some(part);
            }
        }
        None
    })
}

pub(crate) fn read(
    expected: u64,
    allowed: &dyn Fn(&str) -> bool,
    origin: String,
) -> Option<CopyRecord> {
    autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        let current = || {
            board.changeCount() as u64 == expected
                && board.accessBehavior() != NSPasteboardAccessBehavior::AlwaysDeny
                && allowed(&origin)
        };
        if !current() {
            return None;
        }
        // Check all advertised types before asking any provider for content.
        let mut types = board.types();
        if types.as_ref().is_none_or(|t| t.is_empty()) {
            // Some owners declare their formats shortly after clearing the board.
            std::thread::sleep(Duration::from_millis(40));
            if !current() {
                return None;
            }
            types = board.types();
        }
        let types = types?;
        if types.is_empty() || types.iter().any(|ty| sensitive(&ty)) {
            return None;
        }
        let items = board.pasteboardItems()?;
        if !(1..=MAX_ITEMS).contains(&items.len())
            || items
                .iter()
                .any(|i| i.types().iter().any(|ty| sensitive(&ty)))
        {
            return None;
        }

        let marker = ns_string!("org.nspasteboard.source");
        let file = ns_string!("public.file-url");
        let mut source = None;
        let mut files = false;
        for item in items.iter() {
            let kinds = item.types();
            files |= kinds.containsObject(file);
            if kinds.containsObject(marker) {
                let id = item.stringForType(marker)?;
                let name = id.to_string();
                if name.is_empty()
                    || name.len() > 255
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
                    || Some(id) == NSRunningApplication::currentApplication().bundleIdentifier()
                    || !allowed(&name)
                    || source.as_ref().is_some_and(|prior| prior != &name)
                {
                    return None;
                }
                source = Some(name);
            }
        }
        if !current() || (types.containsObject(marker) && source.is_none()) {
            return None;
        }
        // A URL representation belongs to one item. Do not infer a page
        // from plain text, anchors in HTML, or an unrelated browser tab.
        let url_type = ns_string!("public.url");
        let url = if !files && items.len() == 1 && types.containsObject(url_type) {
            items
                .firstObject()?
                .stringForType(url_type)
                .filter(|s| s.length() <= 8192)
                .and_then(|s| crate::clipboard::source_url(&s.to_string()))
        } else {
            None
        };
        if !current() {
            return None;
        }
        let mut copy = CopyRecord {
            parts: Vec::with_capacity(items.len()),
            ..Default::default()
        };
        let mut remaining = MAX_BYTES;
        for item in items.iter() {
            if files {
                let path = file_path(&*item.stringForType(file)?)?;
                copy.parts.push(Content::Path(path));
            } else {
                let part = extract(&item, &mut remaining, Some(&mut copy))?;
                copy.parts.push(part);
            }
        }
        if !current() {
            return None;
        }
        copy.source = Source {
            app: Some(source.unwrap_or(origin)),
            url,
        };
        Some(copy)
    })
}

fn file_path(raw: &NSString) -> Option<PathBuf> {
    let url = NSURL::URLWithString_encodingInvalidCharacters(raw, false)?;
    let encoded = raw.to_string().to_ascii_lowercase();
    if !url.isFileURL()
        || encoded.contains("%00")
        || encoded.contains("%2f")
        || url
            .host()
            .is_some_and(|h| !h.is_empty() && !h.to_string().eq_ignore_ascii_case("localhost"))
        || url.user().is_some()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.to_file_path().filter(|p| p.is_absolute())
}

fn extract(
    item: &NSPasteboardItem,
    remaining: &mut usize,
    history: Option<&mut CopyRecord>,
) -> Option<Content> {
    let recording = history.is_some();
    let max_text = if recording { MAX_TEXT } else { PIN_BYTES };
    let types = item.types();
    let mut bytes = |kind: &NSString, limit: usize| {
        let data = item.dataForType(kind)?;
        if data.len() > limit {
            return None;
        }
        *remaining = remaining.checked_sub(data.len())?;
        Some(data.to_vec())
    };
    let plain = ns_string!("public.utf8-plain-text");
    let rtf = ns_string!("public.rtf");
    let html = ns_string!("public.html");
    // Reading the raw UTF-8 preserves a leading U+FEFF.
    let text = if types.containsObject(plain) {
        match bytes(plain, max_text).and_then(|v| String::from_utf8(v).ok()) {
            Some(text) => text,
            None if recording => return None,
            None => String::new(),
        }
    } else {
        String::new()
    };
    if text.is_empty() {
        for (name, mime) in image_types() {
            if types.containsObject(name)
                && let Some(bytes) = bytes(name, if recording { MAX_BYTES } else { PIN_BYTES })
                && !bytes.is_empty()
            {
                return Some(Content::Image {
                    mime,
                    bytes: bytes.into(),
                });
            }
        }
    }
    let rtf = ((recording || text.is_empty()) && types.containsObject(rtf))
        .then(|| bytes(rtf, max_text))
        .flatten();
    let html = (recording && types.containsObject(html))
        .then(|| bytes(html, MAX_TEXT))
        .flatten();
    let text = if text.is_empty() && types.containsObject(ns_string!("public.url")) && rtf.is_none()
    {
        // Some applications supply only the native URL representation.
        String::from_utf8(bytes(ns_string!("public.url"), max_text)?).ok()?
    } else if text.is_empty() {
        // Only use the local RTF reader. Never render HTML or fetch resources.
        let data = rtf.as_ref().filter(|b| b.starts_with(br"{\rtf"))?;
        let attributed = unsafe {
            NSAttributedString::initWithRTF_documentAttributes(
                NSAttributedString::alloc(),
                &NSData::with_bytes(data),
                None,
            )
        }?;
        attributed.string().to_string()
    } else {
        text
    };
    if !(1..=max_text).contains(&text.len()) || text.contains('\0') {
        return None;
    }
    if let Some(copy) = history
        && let Some(format) = RichText::from_bytes(copy.parts.len(), rtf, html)
    {
        copy.formats.push(format);
    }
    Some(Content::Text(text.into()))
}
