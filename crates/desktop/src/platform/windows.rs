//! Windows owns the clipboard, save dialog and native drag loop. UI work is
//! queued outside the generator's render/update borrow, including modal dialogs.
use super::{
    ImageOutput,
    input::{ClipboardSource, Sequence},
};
pub(crate) mod capture;
pub(crate) use capture as freeze;
pub(crate) use capture::{
    async_app, capture_saved, capture_window, choose_capture, choose_watermark, decode_full,
    previous_region, publish_readout, read_canvas, recompose_pixels, recover_desktop,
    select_pixels, window_thumbnail,
};
mod pin_visibility;
pub(crate) mod tips;
pub(crate) mod tray;

pub(crate) fn recognize_image(id: uuid::Uuid, version: i64, digest: &str, markup: Option<&[u8]>) {
    use andthen_application::images::vision;
    let subject = vision::Subject::new(id, version, digest, markup);
    vision::start(
        std::sync::Arc::new(subject),
        false,
        scan::read,
        crate::english(),
        None,
    );
}
use andthen_application::pages::preview::Pixels as Bitmap;

pub(crate) fn preview_pixels(input: &[u8], limit: u32, _: bool) -> Option<Bitmap> {
    let mut image = crate::conversation::decode_image(input).ok()?;
    if image.width().max(image.height()) > limit {
        image = image.thumbnail(limit, limit);
    }
    let mut data = image.into_rgba8();
    for pixel in data.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Bitmap {
        width: data.width(),
        height: data.height(),
        bgra: data.into_vec(),
    })
}

pub(crate) mod scan;
pub(crate) use scan::{probe_image, read as read_image, read_codes};
pub(crate) fn manage_follow_ups() {
    andthen_application::dispatch(
        &System,
        andthen_application::Surface::Library,
        "followUps",
        "",
        "",
    );
}
mod bubbles;
pub(super) use bubbles::NativeBoard;
pub(crate) mod clipboard;
pub(crate) use bubbles::{input_area, input_delay, pin_clipboard_video, processing_escape};
pub(crate) mod quick_paste;
pub(crate) mod recording;
mod startup;
pub(crate) mod video;
pub(crate) use startup::{movies_directory, recording_picker};
mod workspace;
pub(crate) use workspace::{
    apply_filter, attached, closed, refresh_library, request_library_close, services_changed,
    show_conversation,
};
mod commands;
mod hotkey;
pub(crate) use hotkey::listen_shortcut;
mod clipboard_image;
pub(crate) mod management;
pub(crate) use management as storage_dialog;
mod payload;
pub(crate) mod pin_panel;
mod services;
use andthen_application::workspace::{Application as Workspace, DesktopWorkspace};
use gpui::*;
use gpui_component::{WindowExt, notification::Notification};
use raw_window_handle::RawWindowHandle;
pub(crate) use services::{bind_services, clipboard_text, credential};
use std::{
    cell::{Cell, OnceCell},
    rc::{Rc, Weak},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HGLOBAL, HWND, POINT},
    Globalization::GetUserDefaultUILanguage,
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_DIB,
    },
    UI::WindowsAndMessaging::GetCursorPos,
};

pub(crate) fn accent() -> u32 {
    use windows_sys::Win32::Graphics::Gdi::{COLOR_HIGHLIGHT, GetSysColor};
    // SAFETY: the predefined index returns a COLORREF with the red byte first.
    let color = unsafe { GetSysColor(COLOR_HIGHLIGHT) };
    (color & 255) << 16 | (color & 0xff00) | (color >> 16 & 255)
}

pub fn english_locale() -> bool {
    // SAFETY: no arguments. The primary language is the low 10 bits of LANGID.
    startup::language().english(unsafe { GetUserDefaultUILanguage() & 0x3ff != 0x04 })
}

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

pub(crate) fn hwnd(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(raw) = raw_window_handle::HasWindowHandle::window_handle(window)
        .ok()?
        .as_raw()
    else {
        return None;
    };
    Some(raw.hwnd.get() as HWND)
}

thread_local! {
    static COMPOSER: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
    static PASTE: Cell<Option<u64>> = const { Cell::new(None) };
    static QR_REVISION: Cell<u64> = const { Cell::new(0) };
}

pub fn qr_window(w: &Window) {
    COMPOSER.set(Some(w.window_handle()));
}
pub fn qr_state(token: Option<u64>, revision: u64) {
    PASTE.set(token);
    QR_REVISION.set(revision);
    if revision == 0 {
        COMPOSER.set(None);
    }
}

use andthen_application::input::output::CopyIntent;
enum ImageAction {
    Copy(clipboard_image::Source, CopyIntent),
    Save(Vec<u8>),
}
struct Delivery {
    owner: AnyWindowHandle,
    // Pinned images outlive the composer and carry their own immutable bytes.
    revision: Option<u64>,
    action: ImageAction,
}
type Pending = (Weak<Workspace>, Delivery);
thread_local! {
    static REQUESTS: OnceCell<async_channel::Sender<Pending>> = const {OnceCell::new()};
}

pub(crate) struct System;
impl ImageOutput for System {
    fn save(&self, image: Vec<u8>) -> Result<(), String> {
        let owner = COMPOSER
            .get()
            .ok_or_else(|| label("窗口已关闭。", "Window closed."))?;
        enqueue_save(owner, Some(QR_REVISION.get()), image)
    }
}

fn enqueue_save(
    owner: AnyWindowHandle,
    revision: Option<u64>,
    image: Vec<u8>,
) -> Result<(), String> {
    submit(Delivery {
        owner,
        revision,
        action: ImageAction::Save(image),
    })
}

fn enqueue_copy(
    owner: AnyWindowHandle,
    source: clipboard_image::Source,
    ticket: CopyIntent,
) -> Result<(), String> {
    submit(Delivery {
        owner,
        revision: None,
        action: ImageAction::Copy(source, ticket),
    })
}

fn submit(request: Delivery) -> Result<(), String> {
    let session = DesktopWorkspace::application()
        .ok_or_else(|| label("资料库已关闭。", "Library closed."))?;
    REQUESTS
        .with(|slot| {
            slot.get()
                .and_then(|sender| sender.try_send((Rc::downgrade(&session), request)).ok())
        })
        .ok_or_else(|| {
            label(
                "正在处理其他图片，请稍后重试。",
                "Busy processing images. Try again shortly.",
            )
            .into()
        })
}

pub fn start(cx: &mut App) {
    workspace::start(cx);
    let (tx, rx) = async_channel::bounded(8);
    if REQUESTS.with(|slot| slot.set(tx)).is_err() {
        return;
    }
    cx.spawn(async move |cx| {
        while let Ok((
            session,
            Delivery {
                owner,
                revision,
                action,
            },
        )) = rx.recv().await
        {
            let current = || {
                DesktopWorkspace::application()
                    .is_some_and(|active| Weak::ptr_eq(&session, &Rc::downgrade(&active)))
                    && revision.is_none_or(|id| {
                        id != 0 && COMPOSER.get() == Some(owner) && QR_REVISION.get() == id
                    })
            };
            if !current() {
                continue;
            }
            let result = match action {
                ImageAction::Save(image) => {
                    let Ok(dialog) = owner.update(cx, |_, w, _| {
                        rfd::AsyncFileDialog::new()
                            .set_parent(w)
                            .add_filter("PNG", &["png"])
                            .set_file_name(super::output_name(revision.is_some()))
                    }) else {
                        continue;
                    };
                    let Some(file) = dialog.save_file().await else {
                        continue;
                    };
                    if !current() {
                        continue;
                    }
                    file.write(&image)
                        .await
                        .map_err(|_| label("无法保存图片。", "Could not save image."))
                }
                ImageAction::Copy(source, ticket) => {
                    let en = crate::english();
                    let prepared = cx
                        .background_executor()
                        .spawn(async move { source.prepare(en) })
                        .await;
                    if !current() {
                        continue;
                    }
                    let (output, bitmap) = match prepared.and_then(|work| work.finish(en)) {
                        Ok(pair) => pair,
                        Err(error) => {
                            workspace::feedback(error);
                            continue;
                        }
                    };
                    if owner.update(cx, |_, _, _| ()).is_err() {
                        continue;
                    }
                    if !ticket.current(&System) {
                        workspace::feedback(
                            label(
                                "剪贴板已更新，未覆盖新内容。",
                                "Clipboard changed. Kept the newer contents.",
                            )
                            .into(),
                        );
                        continue;
                    }
                    let receipt = andthen_application::input::paste::native::copy_temporary_image(
                        output,
                        Some(&bitmap),
                        ticket,
                    );
                    let _ = owner.update(cx, |_, w, cx| super::show_copy(Some(receipt), w, cx));
                    continue;
                }
            };
            let notice = match result {
                Err(error) => Notification::error(error),
                Ok(()) => continue,
            };
            let _ = owner.update(cx, |_, w, cx| {
                w.push_notification(notice, cx);
            });
        }
    })
    .detach();
}

struct Block(HGLOBAL);
impl Block {
    fn new(bytes: &[u8]) -> Option<Self> {
        // SAFETY: the allocated block has bytes.len() writable bytes. A failed
        // lock keeps ownership with this RAII guard.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if memory.is_null() {
                return None;
            }
            let block = Self(memory);
            let target = GlobalLock(memory);
            if target.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast(), bytes.len());
            GlobalUnlock(memory);
            Some(block)
        }
    }

    fn submit(self, format: u32) -> Option<()> {
        // SAFETY: callers hold the clipboard open. Win32 assumes ownership
        // only on success. Failed transfers remain ours to free.
        if unsafe { SetClipboardData(format, self.0) }.is_null() {
            return None;
        }
        std::mem::forget(self);
        Some(())
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: only unsubmitted, unlocked allocations reach here.
        unsafe {
            GlobalFree(self.0);
        }
    }
}

pub(crate) fn publish_output(
    window: &Window,
    text: &str,
) -> andthen_application::input::output::Write {
    use andthen_application::input::output::Write;
    let Some(owner) = hwnd(window) else {
        return Write::Failed;
    };
    publish_text(owner, text)
}

pub(crate) fn publish_output_checked(
    window: &Window,
    text: &str,
    intent: CopyIntent,
) -> andthen_application::input::output::Write {
    let Some(owner) = hwnd(window).filter(|_| intent.current(&System)) else {
        return andthen_application::input::output::Write::Failed;
    };
    publish_text_checked(owner, text, intent.sequence())
}
fn copy_files(
    window: HWND,
    bytes: &[u8],
    expected: Option<Sequence>,
) -> andthen_application::input::output::Write {
    use andthen_application::input::output::Write;
    let Some(block) = Block::new(bytes) else {
        return Write::Failed;
    };
    publish(window, expected, || {
        block
            .submit(windows_sys::Win32::System::Ole::CF_HDROP.into())
            .is_some()
    })
}
fn publish_text(owner: HWND, text: &str) -> andthen_application::input::output::Write {
    publish_text_checked(owner, text, crate::platform::copy_intent().sequence())
}
fn publish_text_checked(
    owner: HWND,
    text: &str,
    expected: Option<Sequence>,
) -> andthen_application::input::output::Write {
    use andthen_application::input::output::Write;
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    if text.contains('\0') {
        return Write::Unsupported;
    }
    // Prepare the entire Unicode payload before claiming clipboard ownership.
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let Some(data) = Block::new(&bytes) else {
        return Write::Failed;
    };
    publish(owner, expected, || {
        data.submit(CF_UNICODETEXT as u32).is_some()
    })
}

fn copy(
    owner: HWND,
    png: &[u8],
    bitmap: &[u8],
    expected: Option<Sequence>,
) -> andthen_application::input::output::Write {
    use andthen_application::input::output::Write;
    // Prepare all formats before replacing anything on the clipboard.
    let (Some(encoded), Some(pixels)) = (Block::new(png), Block::new(bitmap)) else {
        return Write::Failed;
    };
    // SAFETY: this is a static NUL-terminated UTF-16 literal.
    let format = unsafe { RegisterClipboardFormatW(windows_sys::w!("PNG")) };
    if format == 0 {
        return Write::Failed;
    }
    let mut partial = false;
    let result = publish(owner, expected, || {
        // The journal's protection key names the exact published PNG. Never
        // claim success after falling back to an untracked, alpha-less DIB.
        if encoded.submit(format).is_none() {
            return false;
        }
        partial = pixels.submit(CF_DIB as u32).is_none();
        !partial
    });
    match result {
        Write::Cleared(generation) if partial => Write::Unknown(generation),
        result => result,
    }
}

fn publish(
    owner: HWND,
    expected: Option<Sequence>,
    write: impl FnOnce() -> bool,
) -> andthen_application::input::output::Write {
    use andthen_application::input::output::Write;
    use windows_sys::Win32::System::DataExchange::{GetClipboardOwner, GetClipboardSequenceNumber};
    // Probe clicks must use their synthetic board, even if hit testing
    // accidentally lands on a neighbouring copy button.
    if cfg!(any(feature = "operation-probe", feature = "editor-probe")) {
        panic!("a GPUI probe tried to write to the system clipboard");
    }
    // SAFETY: the owner is borrowed during this GPUI callback. No other
    // process can replace the sequence between a successful open and close.
    unsafe {
        if OpenClipboard(owner) == 0 {
            return Write::Failed;
        }
        if expected.is_some_and(|s| System.sequence() != Ok(s)) || EmptyClipboard() == 0 {
            CloseClipboard();
            return Write::Failed;
        }
        let complete = write();
        let locked = GetClipboardSequenceNumber();
        if CloseClipboard() == 0 {
            return Write::Unknown(-1);
        }
        // Windows can synthesize additional formats on close. Sample the
        // finalized sequence before checking ownership so a racing writer
        // cannot have its newer sequence credited to this publication.
        let finalized = GetClipboardSequenceNumber();
        let generation = if finalized != 0 && GetClipboardOwner() == owner {
            finalized
        } else {
            // Keep only the sequence observed under the lock. The paste
            // gate will reject a replacement before sending any keys.
            locked
        };
        if generation == 0 {
            return Write::Unknown(-1);
        }
        if complete {
            Write::Published {
                generation: i64::from(generation),
                application: self_id(),
            }
        } else {
            Write::Cleared(i64::from(generation))
        }
    }
}

/// Get the same identifier for a file picked in privacy settings and an
/// executable discovered at copy time, even if their casing differs.
fn executable_id(path: &std::path::Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    Some(name.to_lowercase())
}

pub(super) fn self_id() -> Option<String> {
    static ID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|path| executable_id(&path))
    })
    .clone()
}

pub(crate) fn notify(message: &str) {
    workspace::feedback(message.to_owned())
}
