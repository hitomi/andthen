//! Win32 physical pixels at the device boundary. A continuous y-up desktop
//! uses one coordinate unit across monitors, independent of the GPUI HWND DPI.
use super::{
    super::{pin_panel, recording},
    Screen,
};
use andthen_application::capture::region::Display;
use andthen_core::Rect;
use windows_capture::monitor::Monitor;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFOEXW};

pub(super) fn physical(r: Rect) -> Rect {
    let k = pin_panel::scale();
    let x = (r.x * k).round();
    let y = (r.y * k).round();
    Rect::new(x, y, (r.right() * k).round() - x, (r.top() * k).round() - y)
}

pub(super) fn logical(r: Rect) -> Rect {
    let k = pin_panel::scale();
    Rect::new(r.x / k, r.y / k, r.width / k, r.height / k)
}

pub(super) struct MonitorInfo {
    pub display: Display,
    pub screen: Screen,
    work: Rect,
}

pub(super) fn monitors() -> Vec<MonitorInfo> {
    let Ok(list) = Monitor::enumerate() else {
        return Vec::new();
    };
    let mut screens = Vec::with_capacity(list.len());
    for m in list {
        let mut data = MONITORINFOEXW::default();
        data.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: The HMONITOR remains borrowed for this synchronous query.
        if unsafe { GetMonitorInfoW(m.as_raw_hmonitor() as _, &mut data.monitorInfo) } == 0 {
            return Vec::new();
        }
        let Some(screen) = Screen::from_info(&data) else {
            return Vec::new();
        };
        let r = logical(screen.bounds());
        let display = Display {
            frame: [r.x, r.y, r.width, r.height],
            scale: pin_panel::scale(),
            rotation: 0.,
            identity: screen.identity,
        };
        screens.push(MonitorInfo {
            screen,
            display,
            work: pin_panel::bounds(data.monitorInfo.rcWork),
        });
    }
    screens
}
pub(crate) fn displays() -> Vec<(Rect, Rect)> {
    monitors()
        .into_iter()
        .map(|m| (logical(m.screen.bounds()), m.work))
        .collect()
}
pub(crate) fn current(_: f64) -> Vec<(u32, i32, Rect, String, bool)> {
    recording::source::windows()
        .unwrap_or_default()
        .into_iter()
        .map(|w| (w.id, w.owner, logical(w.frame), w.name, false))
        .collect()
}
