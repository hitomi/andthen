use super::native_window;
use gpui::{App, Bounds, Pixels, Task, Window};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn configure(window: &Window, passive: bool) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    unsafe {
        let flags = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 | WS_EX_NOACTIVATE;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, flags as _);
    }
    if passive {
        set_passive(window, true);
    }
}

// Keep these controls out of display capture, including simultaneous recordings.
pub fn configure_viewfinder<T: 'static>(
    window: &Window,
    _toolbar: bool,
    _cx: &mut gpui::Context<T>,
) {
    if let Some(hwnd) = native_window(window)
        && !super::capture::exclude_window(hwnd)
    {
        eprintln!(
            "Could not exclude viewfinder from capture: {}",
            std::io::Error::last_os_error()
        );
    }
}

pub fn set_passive(window: &Window, passive: bool) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    unsafe {
        let mut flags = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if passive {
            flags |= WS_EX_LAYERED | WS_EX_TRANSPARENT;
        } else {
            flags &= !(WS_EX_LAYERED | WS_EX_TRANSPARENT);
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

pub fn pointer() -> gpui::Point<Pixels> {
    let mut p = windows_sys::Win32::Foundation::POINT::default();
    unsafe { GetCursorPos(&mut p) };
    gpui::point(gpui::px(p.x as f32), gpui::px(p.y as f32))
}

pub fn observe_displays(cx: &mut App, changed: impl Fn(&mut App) + 'static) -> gpui::Subscription {
    cx.observe_displays(move |_, cx| changed(cx))
}
