use super::monitor;
use crate::platform::WindowTarget;
use gpui::{Bounds, DisplayId, Pixels, point, px};
use image::RgbaImage;
use std::{sync::mpsc, time::Duration};
use windows_capture::{
    capture::{Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    settings::*,
    window::Window,
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM},
    Graphics::Dwm::*,
    UI::WindowsAndMessaging::*,
};

fn bounds(l: i32, t: i32, r: i32, b: i32) -> Bounds<Pixels> {
    Bounds::from_corners(
        point(px(l as f32), px(t as f32)),
        point(px(r as f32), px(b as f32)),
    )
}

pub fn desktop(id: DisplayId) -> Bounds<Pixels> {
    let r = monitor(id).unwrap_or_default();
    bounds(r.left, r.top, r.right, r.bottom)
}

pub fn targets() -> Vec<WindowTarget> {
    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0
                || IsIconic(hwnd) != 0
                || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW != 0
            {
                return 1;
            }
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as _, (&raw mut cloaked).cast(), 4);
            if cloaked != 0 {
                return 1;
            }
            let mut r = windows_sys::Win32::Foundation::RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as _,
                (&raw mut r).cast(),
                size_of_val(&r) as u32,
            ) < 0
                && GetWindowRect(hwnd, &mut r) == 0
            {
                return 1;
            }
            if r.right - r.left < 12 || r.bottom - r.top < 12 || hwnd == GetShellWindow() {
                return 1;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let list = &mut *(data as *mut Vec<WindowTarget>);
            list.push(WindowTarget {
                id: hwnd as usize,
                pid,
                bounds: bounds(r.left, r.top, r.right, r.bottom),
            });
        }
        1
    }
    let mut list = Vec::new();
    // EnumWindows calls visit synchronously in front-to-back order.
    unsafe {
        EnumWindows(Some(visit), (&raw mut list) as LPARAM);
    }
    list
}

struct Still(mpsc::Sender<RgbaImage>);
impl GraphicsCaptureApiHandler for Still {
    type Flags = mpsc::Sender<RgbaImage>;
    type Error = windows_capture::frame::Error;
    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self(ctx.flags))
    }
    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let (w, h) = (frame.width(), frame.height());
        let mut buffer = frame.buffer()?;
        if let Some(image) = RgbaImage::from_raw(w, h, buffer.as_nopadding_buffer()?.to_vec()) {
            let _ = self.0.send(image);
        }
        control.stop();
        Ok(())
    }
}

pub async fn capture_window(target: WindowTarget) -> Option<RgbaImage> {
    let window = Window::from_raw_hwnd(target.id as _);
    if window.process_id().ok()? != target.pid {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let options = Settings::new(
        window,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        tx,
    );
    let capture = Still::start_free_threaded(options).ok()?;
    let image = rx.recv_timeout(Duration::from_secs(3)).ok();
    let _ = capture.stop();
    image
}
