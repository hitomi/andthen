use super::native_window;
use gpui::{App, Bounds, Pixels, Task, Window};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn configure(window: &Window, passive: bool) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    unsafe {
        let mut flags = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 | WS_EX_NOACTIVATE;
        if passive {
            flags |= WS_EX_LAYERED | WS_EX_TRANSPARENT;
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, flags as _);
        if passive {
            SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        }
    }
}

pub fn place(window: &Window, bounds: Option<Bounds<Pixels>>, cx: &App) -> Option<Task<()>> {
    let hwnd = native_window(window)?;
    // Native resizing can call back into GPUI synchronously.
    Some(cx.foreground_executor().spawn(async move {
        unsafe {
            let Some(bounds) = bounds else {
                ShowWindow(hwnd, SW_HIDE);
                return;
            };
            let b = bounds.to_device_pixels(1.);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                b.origin.x.0,
                b.origin.y.0,
                b.size.width.0,
                b.size.height.0,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }))
}
