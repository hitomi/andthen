mod target;
use super::monitor;
pub use super::native_window as overlay;
use gpui::{Bounds, DisplayId, Pixels, Window};
use std::ptr::null_mut;
pub use target::{capture_window, desktop, targets};
use windows_sys::Win32::{Foundation::HWND, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub fn show_cursor(visible: bool) {
    // ShowCursor adjusts the calling UI thread's cursor display count.
    unsafe { ShowCursor(visible.into()) };
}

pub fn density(_id: DisplayId) -> f32 {
    1.
}

pub(super) fn exclude_window(hwnd: HWND) -> bool {
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 }
}

// Keep the overlay on the UI thread and restore it even if capture is cancelled.
struct ExcludedOverlay(HWND);

impl Drop for ExcludedOverlay {
    fn drop(&mut self) {
        // Only our own screenshot panel, which normally uses WDA_NONE.
        unsafe { SetWindowDisplayAffinity(self.0, WDA_NONE) };
    }
}

pub async fn freeze(
    regions: &[(DisplayId, Bounds<Pixels>)],
    windows: &[HWND],
    cx: &gpui::AsyncApp,
) -> Option<Vec<image::RgbaImage>> {
    // Display affinity is per window. One capture must not restore it during another.
    static SNAPSHOT: futures_util::lock::Mutex<()> = futures_util::lock::Mutex::new(());
    let _guard = SNAPSHOT.lock().await;
    let mut excluded = Vec::new();
    for &hwnd in windows {
        // The panel may have closed while this request waited for the lock.
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != std::process::id() {
            continue;
        }
        if !exclude_window(hwnd) {
            return None;
        }
        excluded.push(ExcludedOverlay(hwnd));
    }

    // Acquire, use and release all GDI resources on the same worker thread.
    let mut tasks = Vec::new();
    for &(id, region) in regions {
        tasks.push(
            cx.background_executor()
                .spawn(async move { bitmap(id, region) }),
        );
    }
    let mut frames = Vec::new();
    for task in tasks {
        frames.push(task.await?);
    }
    Some(frames)
}

fn bitmap(id: DisplayId, region: Bounds<Pixels>) -> Option<image::RgbaImage> {
    if region.is_empty() || desktop(id).intersect(&region) != region {
        return None;
    }
    let r = region.to_device_pixels(1.);
    let (x, y) = (r.origin.x.0, r.origin.y.0);
    let (w, h) = (r.size.width.0, r.size.height.0);
    // A negative DIB height gives GPUI top-down BGRA rows at native resolution.
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(screen);
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut frame = None;
        if !dc.is_null() && !bitmap.is_null() {
            let previous = SelectObject(dc, bitmap);
            if !previous.is_null()
                && BitBlt(dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0
            {
                GdiFlush();
                let mut bytes =
                    std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4)
                        .to_vec();
                for alpha in bytes.iter_mut().skip(3).step_by(4) {
                    *alpha = 255;
                }
                frame = image::RgbaImage::from_raw(w as u32, h as u32, bytes);
            }
            SelectObject(dc, previous);
        }
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        ReleaseDC(null_mut(), screen);
        frame
    }
}

pub fn place(window: &Window, id: DisplayId) {
    let Some(hwnd) = overlay(window) else { return };
    let Some(r) = monitor(id) else { return };
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE,
        );
    }
}
