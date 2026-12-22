//! Border and controls must both opt out of desktop capture *before* WGC
//! starts. The transparent border never participates in hit-testing.
use super::super::pin_panel::{frameless, notify_size};
use super::*;
use andthen_core::{
    Rect,
    recording::controls::{
        andthen_recording_outline as outline, andthen_recording_toolbar as toolbar, bar_size,
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

#[derive(Default)]
pub(super) struct Surface {
    chooser: Cell<HWND>,
    pub(super) border: Cell<HWND>,
    bar: Cell<HWND>,
    last: Cell<Option<Rect>>,
    display: Cell<Rect>,
}
fn place(hwnd: HWND, r: Rect) {
    // SAFETY: only live GPUI windows are positioned on the foreground thread.
    unsafe {
        let mut previous = windows_sys::Win32::Foundation::RECT::default();
        GetClientRect(hwnd, &mut previous);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            r.x.round() as i32,
            (-r.top()).round() as i32,
            r.width.round() as i32,
            r.height.round() as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED,
        );
        if previous.right != r.width.round() as i32 || previous.bottom != r.height.round() as i32 {
            notify_size(hwnd);
        }
    }
}
impl Surface {
    pub(super) fn enabled(&self) -> bool {
        let bar = self.bar.get();
        let window = if bar.is_null() {
            self.chooser.get()
        } else {
            bar
        };
        // SAFETY: handle borrowed from GPUI's active recording controls.
        !window.is_null()
            && unsafe {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(window) != 0
            }
    }

    pub(super) fn focus(&self) {
        let w = if self.bar.get().is_null() {
            self.chooser.get()
        } else {
            self.bar.get()
        };
        if !w.is_null() {
            unsafe {
                SetForegroundWindow(w);
            }
        }
    }
    pub(super) fn position(&self, r: Rect) {
        if self.last.replace(Some(r)) == Some(r) {
            return;
        }
        let area = self.display.get();
        let edge = self.border.get();
        let bar = self.bar.get();
        if edge.is_null() || bar.is_null() {
            return;
        }
        place(edge, outline(r, area));
        // Send a first position in physical coordinates to select the correct
        // DPI, then size the toolbar using the DPI of the target display.
        let size = bar_size(area.width, false, true);
        place(bar, toolbar(size, r, area));
        let scale = f64::from(unsafe { GetDpiForWindow(bar) }.max(96)) / 96.;
        let size = andthen_core::Point::new((size.x * scale).min(area.width), size.y * scale);
        place(bar, toolbar(size, r, area))
    }
}
pub(crate) fn ready(token: u64, w: &mut gpui::Window) -> bool {
    let Some(d) = current() else { return false };
    let Some(hwnd) = super::super::hwnd(w) else {
        return false;
    };
    let ui = &d.device.surface;
    let chooser = token == d.device.chooser;
    let border = token == d.device.border.get();
    if !chooser && !border && token != d.token.get() {
        return false;
    }
    // SAFETY: all handles were supplied by GPUI on the window thread.
    unsafe {
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
            d.later(0, |d| d.fail());
            return false;
        }
        if !chooser || d.device.inherited.is_some() {
            frameless(hwnd);
        }
        if chooser {
            ui.chooser.set(hwnd);
        } else if border {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            SetWindowLongW(
                hwnd,
                GWL_EXSTYLE,
                (ex | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_LAYERED) as _,
            );
            // A newly layered window needs an explicit opacity before
            // Windows will composite its GPUI surface.
            if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0 {
                d.later(0, |d| d.fail());
                return false;
            }
            ui.border.set(hwnd);
        } else {
            ui.bar.set(hwnd);
        }
    }
    if d.token.get() == d.device.chooser {
        let controls = ui.chooser.get();
        if controls.is_null() {
            return true;
        }
        if let Some((r, window)) = d.device.inherited {
            let edge = ui.border.get();
            if edge.is_null() {
                return true;
            }
            let area = d
                .panel
                .borrow()
                .as_ref()
                .expect("Win32 chooser installed")
                .screen()
                .frame;
            place(edge, outline(r, area));
            place(
                controls,
                toolbar(bar_size(area.width, window, false), r, area),
            );
            // SAFETY: GPUI owns the chooser on this thread.
            let scale = f64::from(unsafe { GetDpiForWindow(controls) }.max(96)) / 96.;
            let size = bar_size(area.width / scale, window, false);
            let size = andthen_core::Point::new(size.x * scale, size.y * scale);
            place(controls, toolbar(size, r, area));
        }
        // SAFETY: activate only the chooser, never the click-through outline.
        unsafe {
            ShowWindow(controls, SW_SHOW);
            SetForegroundWindow(controls);
        }
        d.later(0, |d| d.preview_ready());
        return true;
    }
    if !ui.bar.get().is_null() && !ui.border.get().is_null() {
        ui.display.set(
            d.panel
                .borrow()
                .as_ref()
                .expect("Win32 chooser installed")
                .screen()
                .frame,
        );
        d.later(0, |d| {
            let Some(src) = d.device.source.get() else {
                return d.fail();
            };
            d.device.surface.position(src.bounds());
            d.device.surface.chooser.set(std::ptr::null_mut());
            overlay::close(d.device.chooser);
            d.drive(Signal::Controls, "", 0)
        });
    }
    true
}
