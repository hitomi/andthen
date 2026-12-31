use crate::clipboard::{MAX_BYTES, MAX_ITEMS, MAX_TEXT, PIN_BYTES};
use crate::platform::PasteAttempt;
use andthen_next::{
    Content,
    clipboard_history::{CopyRecord, RichText},
};
use anyhow::{Context, Result, ensure};
use image::{
    DynamicImage, ImageDecoder,
    codecs::{bmp::BmpDecoder, png::PngDecoder},
};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    ptr::null_mut,
    time::Duration,
};
use windows_sys::{
    Win32::{
        Foundation::{CloseHandle, GlobalFree, HGLOBAL, HWND, POINT},
        Graphics::Gdi::ClientToScreen,
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GHND, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT},
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            HiDpi::{
                LogicalToPhysicalPointForPerMonitorDPI, PhysicalToLogicalPointForPerMonitorDPI,
            },
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
                SendInput, VK_C, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RETURN, VK_RWIN,
                VK_SHIFT, VK_V,
            },
            Shell::DragQueryFileW,
            WindowsAndMessaging::{
                ES_PASSWORD, GUITHREADINFO, GWL_STYLE, GetClassNameW, GetForegroundWindow,
                GetGUIThreadInfo, GetWindowLongW, GetWindowThreadProcessId, IsChild,
                SetForegroundWindow,
            },
        },
    },
    core::{PCWSTR, w},
};

const RTF: PCWSTR = w!("Rich Text Format");
const HTML: PCWSTR = w!("HTML Format");

pub(crate) fn sequence() -> Option<u64> {
    let number = unsafe { GetClipboardSequenceNumber() };
    (number != 0).then_some(u64::from(number))
}

pub(crate) fn published(image: Option<gpui::ImageFormat>) -> bool {
    let format = match image {
        None => CF_UNICODETEXT.into(),
        Some(gpui::ImageFormat::Png) => unsafe { RegisterClipboardFormatW(w!("PNG")) },
        Some(gpui::ImageFormat::Svg) => unsafe { RegisterClipboardFormatW(w!("image/svg+xml")) },
        _ => return false,
    };
    format != 0 && available(format)
}

fn down(key: u16) -> bool {
    // Only the high bit reports whether a key is currently held.
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

pub(crate) struct Destination {
    pid: u32,
    window: usize,
}

pub(crate) fn destination() -> Option<Destination> {
    let window = unsafe { GetForegroundWindow() };
    let pid = process_id(window)?;
    (pid != std::process::id()).then_some(Destination {
        pid,
        window: window as usize,
    })
}

pub(crate) fn is_key(window: &gpui::Window) -> bool {
    super::native_window(window).is_some_and(|hwnd| unsafe { GetForegroundWindow() } == hwnd)
}

impl Destination {
    pub(crate) fn restore(&self, _: &gpui::Window) -> bool {
        let window = self.window as HWND;
        process_id(window) == Some(self.pid) && unsafe { SetForegroundWindow(window) != 0 }
    }

    pub(crate) fn copy(&self) -> bool {
        let active = unsafe { GetForegroundWindow() };
        active as usize == self.window && process_id(active) == Some(self.pid) && send_chord(VK_C)
    }

    pub(crate) fn paste(&self) -> PasteAttempt {
        use PasteAttempt::{Sent, Unavailable, Wait};

        // Custom editors may have no focused child window or system caret.
        let active = unsafe { GetForegroundWindow() };
        if active.is_null() {
            return Wait;
        }
        if active as usize != self.window || process_id(active) != Some(self.pid) {
            return Unavailable;
        }
        if chord_held(VK_V) || down(VK_RETURN) || down(VK_LBUTTON) {
            return Wait;
        }
        if !send_chord(VK_V) {
            return Unavailable;
        }
        Sent
    }
}

pub(crate) fn copy_held() -> bool {
    chord_held(VK_C)
}

fn chord_held(code: u16) -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, code]
        .into_iter()
        .any(down)
}

fn send_chord(code: u16) -> bool {
    let key = |code, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let chord = [
        key(VK_CONTROL, 0),
        key(code, 0),
        key(code, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let send = |events: &[INPUT]| unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    let sent = send(&chord);
    // Never retry a chord. Release only keys left down by a partial batch.
    if (1..4).contains(&sent) {
        let release = if sent == 2 { 2 } else { 3 };
        send(&chord[release..]);
    }
    sent == 4
}

pub(crate) fn application(path: &Path) -> Option<(String, String)> {
    if !path.is_file() {
        return None;
    }
    let name = application_name(path.file_name()?.to_str()?)?;
    Some((executable_id(path)?, name))
}

pub(crate) fn application_name(id: &str) -> Option<String> {
    let path = Path::new(id);
    if !path.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    Some(path.file_stem()?.to_str()?.to_owned())
}

pub(crate) fn source() -> Option<String> {
    let owner = process_id(unsafe { GetClipboardOwner() })?;
    if owner == std::process::id() {
        return None;
    }
    // Ignore password controls at the source. A newly foregrounded app has
    // nothing to do with the contents owned by the previous app.
    if process_id(unsafe { GetForegroundWindow() }) == Some(owner) {
        foreground()?;
    }
    executable(owner)
}

pub(crate) fn read(
    expected: u64,
    allowed: &dyn Fn(&str) -> bool,
    source: String,
) -> Option<CopyRecord> {
    if !allowed(&source) {
        return None;
    }
    let mut copy = read_board(expected, None)?;
    copy.source.app = Some(source);
    Some(copy)
}

// Explicit reads may include our own writes and ownerless clipboard data.
pub(crate) fn current(expected: u64, accepts: fn(&Content) -> bool) -> Option<Content> {
    read_board(expected, Some(accepts))?
        .parts
        .into_iter()
        .find(accepts)
}

fn read_board(expected: u64, pin: Option<fn(&Content) -> bool>) -> Option<CopyRecord> {
    // A writer may still have the clipboard open when the sequence changes.
    let board = Clipboard::open(null_mut()).or_else(|| {
        std::thread::sleep(Duration::from_millis(40));
        Clipboard::open(null_mut())
    })?;
    if sequence() != Some(expected) || (pin.is_none() && !board.permits_history()) {
        return None;
    }
    let copy = board.read(expected, pin)?;
    (sequence() == Some(expected)).then_some(copy)
}

fn process_id(window: HWND) -> Option<u32> {
    let mut pid = 0;
    if window.is_null() || unsafe { GetWindowThreadProcessId(window, &mut pid) } == 0 {
        return None;
    }
    (pid != 0).then_some(pid)
}

fn foreground() -> Option<GUITHREADINFO> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // Thread zero queries the foreground queue without fetching any field text.
    unsafe {
        if GetGUIThreadInfo(0, &mut info) == 0 || info.hwndActive != GetForegroundWindow() {
            return None;
        }
        if !info.hwndFocus.is_null() {
            let mut class = [0u16; 256];
            let len = GetClassNameW(info.hwndFocus, class.as_mut_ptr(), class.len() as i32);
            if len <= 0 {
                return None;
            }
            let class = String::from_utf16_lossy(&class[..len as usize]).to_ascii_lowercase();
            if (class == "edit" || class.starts_with("richedit"))
                && GetWindowLongW(info.hwndFocus, GWL_STYLE) & ES_PASSWORD != 0
            {
                return None;
            }
        }
        Some(info)
    }
}

pub(crate) fn caret() -> Option<gpui::Bounds<gpui::Pixels>> {
    use gpui::{Bounds, point, px};

    let info = foreground()?;
    let hwnd = info.hwndCaret;
    let rect = info.rcCaret;
    if hwnd.is_null()
        || hwnd != info.hwndFocus
        || info.hwndActive.is_null()
        || (hwnd != info.hwndActive && unsafe { IsChild(info.hwndActive, hwnd) } == 0)
        || !info.hwndMenuOwner.is_null()
        || !info.hwndMoveSize.is_null()
        || rect.bottom <= rect.top
        || rect.right < rect.left
    {
        return None;
    }
    // rcCaret uses the owner's client units. Convert the screen origin to
    // those units before adding offsets, then return physical desktop pixels.
    let mut origin = POINT::default();
    if unsafe { ClientToScreen(hwnd, &mut origin) } == 0
        || unsafe { PhysicalToLogicalPointForPerMonitorDPI(hwnd, &mut origin) } == 0
    {
        return None;
    }
    let corner = |x, y| {
        let mut p = POINT {
            x: origin.x.checked_add(x)?,
            y: origin.y.checked_add(y)?,
        };
        (unsafe { LogicalToPhysicalPointForPerMonitorDPI(hwnd, &mut p) } != 0)
            .then(|| point(px(p.x as f32), px(p.y as f32)))
    };
    Some(Bounds::from_corners(
        corner(rect.left, rect.top)?,
        corner(rect.right, rect.bottom)?,
    ))
}

fn executable(pid: u32) -> Option<String> {
    let mut name = [0u16; 32768];
    let mut len = name.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
    }
    let path = String::from_utf16(name.get(..len as usize)?).ok()?;
    executable_id(Path::new(&path))
}

fn executable_id(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_str()?.to_lowercase())
}

struct Clipboard;

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

impl Clipboard {
    fn open(owner: HWND) -> Option<Self> {
        if unsafe { OpenClipboard(owner) } == 0 {
            return None;
        }
        Some(Self)
    }

    fn permits_history(&self) -> bool {
        for name in [
            w!("ExcludeClipboardContentFromMonitorProcessing"),
            w!("Clipboard Viewer Ignore"),
            w!("org.nspasteboard.ConcealedType"),
            w!("org.nspasteboard.TransientType"),
            w!("org.nspasteboard.AutoGeneratedType"),
            w!("com.agilebits.onepassword"),
            w!("com.apple.is-remote-clipboard-sensitive"),
        ] {
            let id = unsafe { RegisterClipboardFormatW(name) };
            if id == 0 || available(id) {
                return false;
            }
        }
        let id = unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
        id != 0
            && (!available(id)
                || self
                    .bytes(id, 64)
                    .is_some_and(|b| b.starts_with(&1u32.to_le_bytes())))
    }

    fn bytes(&self, id: u32, max: usize) -> Option<Vec<u8>> {
        // These formats use clipboard-owned HGLOBALs. Copy only while locked.
        unsafe {
            let handle = GetClipboardData(id);
            if handle.is_null() {
                return None;
            }
            let len = GlobalSize(handle);
            if !(1..=max).contains(&len) {
                return None;
            }
            let ptr = GlobalLock(handle);
            if ptr.is_null() {
                return None;
            }
            let data = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
            GlobalUnlock(handle);
            Some(data)
        }
    }

    fn registered_text(&self, name: PCWSTR) -> Option<Vec<u8>> {
        let id = unsafe { RegisterClipboardFormatW(name) };
        if id == 0 || !available(id) {
            return None;
        }
        let mut data = self.bytes(id, MAX_TEXT + 64)?;
        // GlobalSize includes the terminator and may include allocation padding.
        if let Some(end) = data.iter().position(|&b| b == 0) {
            data.truncate(end);
        }
        Some(data)
    }

    fn files(&self, pin: Option<fn(&Content) -> bool>) -> Option<Vec<Content>> {
        // Keep the shell's original order and never open the referenced files.
        unsafe {
            let drop = GetClipboardData(CF_HDROP.into());
            if drop.is_null() {
                return None;
            }
            let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            if count == 0 || (pin.is_none() && count as usize > MAX_ITEMS) {
                return None;
            }
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(drop, i, null_mut(), 0);
                if !(1..=32767).contains(&len) {
                    return None;
                }
                let mut name = vec![0u16; len as usize + 1];
                if DragQueryFileW(drop, i, name.as_mut_ptr(), len + 1) != len {
                    return None;
                }
                let path = String::from_utf16(&name[..len as usize]).ok()?;
                if path.contains('\0') || !Path::new(&path).is_absolute() {
                    return None;
                }
                let part = Content::Path(PathBuf::from(path));
                if let Some(accepts) = pin {
                    if accepts(&part) {
                        return Some(vec![part]);
                    }
                } else {
                    paths.push(part);
                }
            }
            (!paths.is_empty()).then_some(paths)
        }
    }

    fn read(mut self, expected: u64, pin: Option<fn(&Content) -> bool>) -> Option<CopyRecord> {
        let mut copy = CopyRecord::default();
        let recording = pin.is_none();
        let max_bytes = if recording { MAX_BYTES } else { PIN_BYTES };
        let max_text = if recording { MAX_TEXT } else { PIN_BYTES };
        if available(CF_HDROP.into()) {
            if let Some(paths) = self.files(pin) {
                copy.parts = paths;
                return Some(copy);
            }
            if recording {
                return None;
            }
        }
        let html = recording.then(|| self.registered_text(HTML)).flatten();
        let png = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        for id in [png, CF_DIBV5.into(), CF_DIB.into()] {
            if id != 0
                && available(id)
                && let Some(data) = self.bytes(id, max_bytes)
            {
                drop(self);
                let data = Cursor::new(data);
                let part = if id == png {
                    PngDecoder::new(data).ok().and_then(|d| image(d, max_bytes))
                } else {
                    BmpDecoder::new_without_file_header(data)
                        .ok()
                        .and_then(|d| image(d, max_bytes))
                };
                if let Some(part) = part {
                    copy.parts.push(part);
                    copy.source.url = html.as_deref().and_then(|data| html_header(data)?.1);
                    return Some(copy);
                }
                // Decode outside the clipboard lock. Try the next representation
                // only if the same copy is still on the clipboard.
                self = Self::open(null_mut())?;
                if sequence() != Some(expected) {
                    return None;
                }
            }
        }
        if !available(CF_UNICODETEXT.into()) {
            let svg = unsafe { RegisterClipboardFormatW(w!("image/svg+xml")) };
            if svg != 0 && available(svg) {
                let mut bytes = self.bytes(svg, max_bytes)?;
                if let Some(end) = bytes.iter().position(|&b| b == 0) {
                    bytes.truncate(end);
                }
                if !bytes.is_empty() {
                    copy.parts.push(Content::Image {
                        mime: "image/svg+xml",
                        bytes: bytes.into(),
                    });
                    return Some(copy);
                }
            }
            return None;
        }
        let bytes = self.bytes(CF_UNICODETEXT.into(), 2 * max_text + 64)?;
        let rtf = recording.then(|| self.registered_text(RTF)).flatten();
        drop(self);
        let words = bytes.as_chunks::<2>().0;
        let end = words.iter().position(|word| *word == [0, 0])?;
        let units: Vec<_> = words[..end]
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let text = String::from_utf16(&units).ok()?;
        if !(1..=max_text).contains(&text.len()) {
            return None;
        }
        let rtf = rtf.filter(|data| valid_rtf(data));
        let html = html.and_then(|mut data| {
            let (start, source) = html_header(&data)?;
            copy.source.url = source;
            // SourceURL may contain private query parameters or a local file
            // path. Blank the value in place to preserve all byte offsets.
            for line in data[..start].split_mut(|&b| b == b'\r' || b == b'\n') {
                if let Some((name, value)) = line.split_at_mut_checked(b"SourceURL:".len())
                    && name.eq_ignore_ascii_case(b"SourceURL:")
                {
                    value.fill(b' ');
                }
            }
            Some(data)
        });
        if let Some(format) = RichText::from_bytes(0, rtf, html) {
            copy.formats.push(format);
        }
        copy.parts.push(Content::Text(text.into()));
        Some(copy)
    }
}

fn rich_text(data: &[u8]) -> Option<&str> {
    if !(1..=MAX_TEXT).contains(&data.len()) || data.contains(&0) {
        return None;
    }
    std::str::from_utf8(data).ok()
}

fn valid_rtf(data: &[u8]) -> bool {
    let Some(text) = rich_text(data) else {
        return false;
    };
    let Some(body) = text
        .trim_ascii_end()
        .strip_prefix(r"{\rtf1")
        .and_then(|s| s.strip_suffix('}'))
    else {
        return false;
    };
    if body.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let mut depth = 0;
    let mut bytes = body.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if bytes.next().is_none() => return false,
            b'{' => depth += 1,
            b'}' if depth == 0 => return false,
            b'}' => depth -= 1,
            _ => {}
        }
    }
    depth == 0
}

// CF_HTML offsets count UTF-8 bytes from the start of the entire clipboard
// payload. Accept only a complete HTML context and a nonempty fragment in it.
fn html_header(data: &[u8]) -> Option<(usize, Option<String>)> {
    let text = rich_text(data)?;
    let mut lines = text.lines();
    if !matches!(
        lines.next()?.strip_prefix("Version:")?.trim(),
        "0.9" | "1.0"
    ) {
        return None;
    }
    let mut offset = |name: &str| {
        let value = lines.next()?.strip_prefix(name)?;
        value.trim().parse::<usize>().ok()
    };
    let start = offset("StartHTML:")?;
    let end = offset("EndHTML:")?;
    let first = offset("StartFragment:")?;
    let last = offset("EndFragment:")?;
    let header = text.get(..start)?;
    if !header.ends_with('\n')
        || !text.get(start..end)?.trim_start().starts_with('<')
        || !text[end..].trim().is_empty()
        || first < start
        || first >= last
        || last > end
        || text.get(first..last).is_none()
    {
        return None;
    }
    // Only accept the optional selection pair and source URL.
    let (mut selection, mut selection_end) = (None, None);
    let mut source = None;
    for line in header.lines().skip(5) {
        let (key, value) = line.split_once(':')?;
        if key.eq_ignore_ascii_case("SourceURL") && !value.contains('\r') {
            if source.replace(value).is_some() {
                return None;
            }
            continue;
        }
        let pos = value.trim().parse::<usize>().ok()?;
        if !(start..=end).contains(&pos) || !text.is_char_boundary(pos) {
            return None;
        }
        match key {
            "StartSelection" if selection.is_none() => selection = Some(pos),
            "EndSelection" if selection_end.is_none() => selection_end = Some(pos),
            _ => return None,
        }
    }
    match (selection, selection_end) {
        (None, None) => {}
        (Some(from), Some(to)) if from <= to => {}
        _ => return None,
    }
    Some((start, source.and_then(crate::clipboard::source_url)))
}

// Keep ownership until SetClipboardData succeeds, including on early returns.
struct Block(HGLOBAL);

impl Drop for Block {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.0) };
    }
}

impl Block {
    fn new(bytes: &[u8]) -> Result<Self> {
        // GHND is movable and zero-initialized. Reserve a UTF-16 terminator
        // (also sufficient for the byte-oriented registered formats).
        unsafe {
            let handle = GlobalAlloc(GHND, bytes.len() + 2);
            ensure!(!handle.is_null(), "Clipboard allocation failed");
            let block = Self(handle);
            let dst = GlobalLock(handle);
            ensure!(!dst.is_null(), "Clipboard lock failed");
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
            GlobalUnlock(handle);
            Ok(block)
        }
    }

    fn publish(self, id: u32) -> bool {
        if unsafe { SetClipboardData(id, self.0) }.is_null() {
            return false;
        }
        std::mem::forget(self);
        true
    }
}

pub(crate) fn write_items(copy: &CopyRecord, cx: &gpui::App) -> Result<()> {
    let ([Content::Text(text)], [format]) = (copy.parts.as_slice(), copy.formats.as_slice()) else {
        anyhow::bail!("Expected one rich text item");
    };
    ensure!(
        format.part() == 0 && (1..=MAX_TEXT).contains(&text.len()) && !text.contains('\0'),
        "Invalid clipboard text"
    );
    let mut rich = Vec::new();
    let rtf = format.rtf().map(str::as_bytes);
    let html = format.html().map(str::as_bytes);
    for (name, data) in [
        (RTF, rtf.filter(|b| valid_rtf(b))),
        (HTML, html.filter(|b| html_header(b).is_some())),
    ] {
        if let Some(data) = data {
            let id = unsafe { RegisterClipboardFormatW(name) };
            if id != 0 {
                rich.push((id, Block::new(data)?));
            }
        }
    }
    ensure!(!rich.is_empty(), "Missing valid rich text");
    let plain = Block::new(
        &text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    // The tray HWND outlives the picker even if focus changed during preparation.
    let owner = cx
        .try_global::<super::Tray>()
        .context("Missing clipboard owner")?
        .hwnd;
    let _board = Clipboard::open(owner).context("Clipboard busy")?;
    ensure!(unsafe { EmptyClipboard() } != 0, "Clipboard clear failed");
    // Windows enumerates formats in insertion order. Offer rich text first,
    // and always attempt plain text even if an optional format fails.
    let mut published = false;
    for (id, block) in rich {
        published |= block.publish(id);
    }
    ensure!(
        plain.publish(CF_UNICODETEXT.into()) && published,
        "Clipboard write failed"
    );
    Ok(())
}

fn available(id: u32) -> bool {
    unsafe { IsClipboardFormatAvailable(id) != 0 }
}

fn image(decoder: impl ImageDecoder, limit: usize) -> Option<Content> {
    let (w, h) = decoder.dimensions();
    if (limit == MAX_BYTES && (w > 16384 || h > 16384))
        || u64::from(w) * u64::from(h) > (limit / 4) as u64
        || decoder.total_bytes() > limit as u64
    {
        return None;
    }
    // Re-encoding drops HGLOBAL allocation padding and trailing bytes.
    let pixels = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    let bytes = image_processing::encode_png(&pixels).ok()?;
    (bytes.len() <= limit).then_some(Content::Image {
        mime: "image/png",
        bytes: bytes.into(),
    })
}
