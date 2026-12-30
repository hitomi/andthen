use super::{monitor, native_window};
use gpui::{App, Bounds, Pixels, PlatformDisplay, Window};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{Dwm::*, Gdi::ClientToScreen},
    UI::{Controls::MARGINS, Shell::*, WindowsAndMessaging::*},
};

// Keep the DWM frame for its shadow. The pin owns its entire surface, including
// the resize grip and the 48 pt folded tile.
unsafe extern "system" fn pin_frame(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE => return 0,
            WM_NCHITTEST => return HTCLIENT as LRESULT,
            WM_GETMINMAXINFO => {
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 1, y: 1 };
                return 0;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(pin_frame), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

pub fn configure(window: &Window, shadow: bool) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    // Preserve the client rectangle in screen pixels when removing the caption.
    unsafe {
        let mut rect = RECT::default();
        let mut origin = POINT::default();
        if GetClientRect(hwnd, &mut rect) == 0
            || ClientToScreen(hwnd, &mut origin) == 0
            || SetWindowSubclass(hwnd, Some(pin_frame), 1, 0) == 0
        {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let style = (style & !WS_CAPTION) | WS_POPUP | WS_THICKFRAME;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as _);
        SetWindowPos(
            hwnd,
            null_mut(),
            origin.x,
            origin.y,
            rect.right,
            rect.bottom,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        // Windows 11 can suppress the outline independently of the DWM shadow.
        let border = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            (&raw const border).cast(),
            size_of_val(&border) as u32,
        );
        DwmExtendFrameIntoClientArea(
            hwnd,
            &MARGINS {
                cxLeftWidth: 1,
                cxRightWidth: 1,
                cyTopHeight: 1,
                cyBottomHeight: 1,
            },
        );
    }
    set_shadow(window, shadow);
}

pub fn set_shadow(window: &Window, enabled: bool) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    let policy = if enabled {
        DWMNCRP_ENABLED
    } else {
        DWMNCRP_DISABLED
    };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY as u32,
            (&raw const policy).cast(),
            size_of_val(&policy) as u32,
        );
    }
}

pub fn set_visible(window: &Window, visible: bool) {
    if let Some(hwnd) = native_window(window) {
        unsafe {
            ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

pub fn display_scale(display: &dyn PlatformDisplay) -> Option<f32> {
    let rect = monitor(display.id())?;
    Some((rect.right - rect.left) as f32 / display.bounds().size.width.as_f32())
}

pub fn set_bounds(
    window: &Window,
    display: &dyn PlatformDisplay,
    bounds: Bounds<Pixels>,
    cx: &App,
) {
    let Some(hwnd) = native_window(window) else {
        return;
    };
    // On a cross-monitor move the window still reports the previous DPI.
    let Some(scale) = display_scale(display) else {
        return;
    };
    let bounds = bounds.to_device_pixels(scale);
    cx.foreground_executor()
        .spawn(async move {
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    bounds.origin.x.0,
                    bounds.origin.y.0,
                    bounds.size.width.0,
                    bounds.size.height.0,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        })
        .detach();
}

pub fn set_on_top(window: &Window, on_top: bool) {
    if let Some(hwnd) = native_window(window) {
        unsafe {
            SetWindowPos(
                hwnd,
                if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}
