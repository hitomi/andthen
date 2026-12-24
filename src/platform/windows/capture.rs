mod target;
use gpui::{DisplayId, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ptr::null_mut;
pub use target::{capture_window, desktop, targets};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::*,
};

pub fn show_cursor(visible: bool) {
    // ShowCursor adjusts the calling UI thread's cursor display count.
    unsafe { ShowCursor(visible.into()) };
}

fn monitor(id: DisplayId) -> Option<RECT> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(u64::from(id) as HMONITOR, &mut info) };
    (ok != 0).then_some(info.rcMonitor)
}

pub fn overlay(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get() as HWND)
}

// Keep the overlay on the UI thread and restore it even if F5 is cancelled.
struct ExcludedOverlay(HWND);

impl Drop for ExcludedOverlay {
    fn drop(&mut self) {
        // Only our own screenshot panel, which normally uses WDA_NONE.
        unsafe { SetWindowDisplayAffinity(self.0, WDA_NONE) };
    }
}

pub async fn freeze(
    displays: &[(DisplayId, Option<HWND>)],
    cx: &gpui::AsyncApp,
) -> Option<Vec<image::RgbaImage>> {
    let mut excluded = Vec::new();
    for &(_, overlay) in displays {
        if let Some(hwnd) = overlay {
            if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0 {
                return None;
            }
            excluded.push(ExcludedOverlay(hwnd));
        }
    }

    // Acquire, use and release all GDI resources on the same worker thread.
    let mut tasks = Vec::new();
    for &(id, _) in displays {
        tasks.push(cx.background_executor().spawn(async move { bitmap(id) }));
    }
    let mut frames = Vec::new();
    for task in tasks {
        frames.push(task.await?);
    }
    Some(frames)
}

fn bitmap(id: DisplayId) -> Option<image::RgbaImage> {
    let r = monitor(id)?;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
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
                && BitBlt(dc, 0, 0, w, h, screen, r.left, r.top, SRCCOPY | CAPTUREBLT) != 0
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
