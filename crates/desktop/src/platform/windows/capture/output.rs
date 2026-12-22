//! Platform services used by the single capture delivery transaction.
use super::report;
use crate::library::label;
use crate::platform::windows::{self as win, System};
use andthen_application::{
    capture::delivery::{PngChooser, PngWriter},
    input::output::Write,
};
use gpui::AsyncApp;
use windows_sys::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::GetActiveWindow};

pub(crate) fn decode_full(bytes: &[u8]) -> Option<image::RgbaImage> {
    crate::conversation::decode_image(bytes)
        .ok()
        .map(|v| v.into_rgba8())
}
pub(crate) fn capture_saved() {
    report(label("已存入资料库", "Saved to Library").into())
}
pub(crate) fn window_thumbnail(image: &[u8]) -> Option<(String, Vec<u8>)> {
    let data = crate::platform::raster(image, true)?;
    Some((
        format!("{} × {} px", data.width, data.height),
        data.thumbnail,
    ))
}
pub(crate) async fn choose_watermark(cx: &mut AsyncApp) -> Result<Option<Vec<u8>>, ()> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .add_filter("PNG", &["png"])
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    cx.background_executor()
        .spawn(async move {
            use std::io::Read;
            const LIMIT: u64 = 16 * 1024 * 1024;
            let mut bytes = Vec::new();
            std::fs::File::open(file.path())
                .map_err(|_| ())?
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| ())?;
            if bytes.len() as u64 > LIMIT
                || image::guess_format(&bytes).ok() != Some(image::ImageFormat::Png)
            {
                return Err(());
            }
            decode_full(&bytes).ok_or(())?;
            Ok(Some(bytes))
        })
        .await
}
pub(crate) fn choose_capture() -> PngChooser {
    Box::pin(async {
        let file = rfd::AsyncFileDialog::new()
            .set_file_name(crate::platform::output_name(false))
            .add_filter("PNG", &["png"])
            .save_file()
            .await?;
        let writer: PngWriter = Box::new(move |png| {
            use std::io::Write;
            let Ok(mut out) = std::fs::File::create_new(file.path()) else {
                return false;
            };
            out.write_all(png).and_then(|_| out.sync_all()).is_ok()
        });
        Some(writer)
    })
}

// Acquire the active window on this GUI thread. A job may finish after its
// source overlay was suspended, so use a temporary message-only owner then.
fn with_owner(f: impl FnOnce(HWND) -> Write) -> Write {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    // SAFETY: STATIC is a system class. The temporary window is created,
    // used and destroyed synchronously on the GPUI thread.
    unsafe {
        let hwnd = GetActiveWindow();
        if !hwnd.is_null() {
            return f(hwnd);
        }
        let hwnd = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Write::Failed;
        }
        let receipt = f(hwnd);
        DestroyWindow(hwnd);
        receipt
    }
}
pub(crate) fn publish_readout(
    text: &str,
    intent: andthen_application::input::output::CopyIntent,
) -> Write {
    with_owner(|hwnd| {
        if intent.current(&System) {
            win::publish_text_checked(hwnd, text, intent.sequence())
        } else {
            Write::Failed
        }
    })
}
pub(crate) fn publish_text(text: &str) -> Write {
    with_owner(|hwnd| win::publish_text(hwnd, text))
}
