//! Win32 monitor inventory, GDI frames and WGC window capture.
//! The shared GPUI workbench owns all selection and editor behavior.
mod deadline;
mod frozen;
mod output;
pub(crate) mod stamp;
pub(crate) mod windows;
pub(crate) use super::scan::read_canvas;
use super::{GetCursorPos, POINT};
pub(crate) use crate::capture::freeze::{previous_region, recompose_pixels, select_pixels};
use deadline::Deadline;
pub(crate) use output::*;
use std::{mem::size_of, ptr::null_mut, time::Instant};
use windows_sys::Win32::Graphics::Gdi::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Screen {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    identity: [u8; 16],
}
impl Screen {
    pub(super) fn at_pointer() -> Option<Self> {
        let mut point = POINT::default();
        // SAFETY: point is writable for the duration of the call.
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return None;
        }
        Self::at_point(point, MONITOR_DEFAULTTONEAREST)
    }
    fn at_point(point: POINT, fallback: MONITOR_FROM_FLAGS) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: writable buffers are caller-owned. HMONITOR is borrowed only
        // during this synchronous query, never passed to a background task.
        unsafe {
            let monitor = MonitorFromPoint(point, fallback);
            if monitor.is_null() || GetMonitorInfoW(monitor, &mut info.monitorInfo) == 0 {
                return None;
            }
        }
        Self::from_info(&info)
    }
    fn from_info(info: &MONITORINFOEXW) -> Option<Self> {
        let rect = info.monitorInfo.rcMonitor;
        let mut identity = [0u8; 16];
        let name = String::from_utf16_lossy(&info.szDevice);
        for (slot, byte) in identity.iter_mut().zip(name.bytes()) {
            *slot = byte;
        }
        let width = rect.right.checked_sub(rect.left)?;
        let height = rect.bottom.checked_sub(rect.top)?;
        if !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || width * height > 40_000_000
        {
            return None;
        }
        Some(Self {
            x: rect.left,
            y: rect.top,
            width,
            height,
            identity,
        })
    }

    fn bounds(self) -> andthen_core::Rect {
        andthen_core::Rect::new(
            self.x.into(),
            -f64::from(self.y + self.height),
            self.width.into(),
            self.height.into(),
        )
    }
    fn pixels(self, deadline: Deadline) -> Result<image::RgbaImage, &'static str> {
        deadline.check()?;
        let unavailable = label("无法截取屏幕。", "Could not capture this display.");
        let Self {
            x,
            y,
            width,
            height,
            ..
        } = self;
        let mut bytes = vec![0u8; (width * height * 4) as usize];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: bounds above imply a DWORD-aligned buffer of exactly the
        // requested size. Restore the old bitmap before GetDIBits. Every native
        // handle is released here on the thread that acquired it.
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err(unavailable);
            }
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, width, height);
            let mut ok = Some(false);
            if !memory.is_null() && !bitmap.is_null() {
                let old = SelectObject(memory, bitmap);
                if !old.is_null() {
                    // Check after all GDI allocation, immediately before
                    // each read. Even on expiry, restore and free the handles.
                    let copied = deadline.read_at(Instant::now(), || {
                        BitBlt(
                            memory,
                            0,
                            0,
                            width,
                            height,
                            screen,
                            x,
                            y,
                            SRCCOPY | CAPTUREBLT,
                        )
                    });
                    let restored = SelectObject(memory, old);
                    ok = copied.map(|copied| {
                        copied != 0
                            && !restored.is_null()
                            && GetDIBits(
                                memory,
                                bitmap,
                                0,
                                height as u32,
                                bytes.as_mut_ptr().cast(),
                                &mut info,
                                DIB_RGB_COLORS,
                            ) == height
                    });
                }
            }
            if !memory.is_null() {
                DeleteDC(memory);
            }
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            ReleaseDC(null_mut(), screen);
            if !ok.ok_or_else(expired)? {
                return Err(unavailable);
            }
        }
        for p in bytes.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        image::RgbaImage::from_raw(width as u32, height as u32, bytes).ok_or(unavailable)
    }
}

// Invert pin_panel::mouse using the desktop's single scale. Let Win32 resolve
// monitor seams in physical, y-down coordinates, including the top pixel row.
fn desktop_pixel(point: Point, scale: f64) -> Option<POINT> {
    let x = (point.x * scale).round();
    let y = (-point.y * scale).round();
    let valid = f64::from(i32::MIN)..=f64::from(i32::MAX);
    (valid.contains(&x) && valid.contains(&y)).then_some(POINT {
        x: x as i32,
        y: y as i32,
    })
}

pub(crate) async fn snapshot_ui(
    point: Point,
    cx: &AsyncApp,
) -> Option<crate::platform::DisplayCopy> {
    let deadline = Deadline::Triggered(Instant::now());
    let pixel = desktop_pixel(point, pin_panel::scale())?;
    let screen = Screen::at_point(pixel, MONITOR_DEFAULTTONULL)?;
    cx.background_executor()
        .spawn(async move {
            // Read the visible desktop directly without changing any window's capture affinity.
            let image = screen.pixels(deadline).ok()?;
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).ok()?;
            let png = png.into_inner();
            let bitmap = Some(super::payload::rgba_dib(&image));
            Some(crate::platform::DisplayCopy { png, bitmap })
        })
        .await
}

fn expired() -> &'static str {
    label(
        "无法及时截取当前屏幕，请重试。",
        "Could not capture the screen in time. Try again.",
    )
}

impl Deadline {
    fn check(self) -> Result<(), &'static str> {
        self.valid_at(Instant::now())
            .then_some(())
            .ok_or_else(expired)
    }
}

pub(super) fn snipping_tool() -> bool {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut path = [0u16; 32768];
    // SAFETY: pass the writable WCHAR capacity, not the byte count.
    let n = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if n == 0 || n >= path.len() {
        return false;
    }
    let Ok(root) = String::from_utf16(&path[..n]) else {
        return false;
    };
    std::process::Command::new(std::path::Path::new(&root).join("SnippingTool.exe"))
        .spawn()
        .is_ok()
}

use super::{pin_panel, recording};
use crate::{
    capture::{
        freeze::{DESKTOP, Desktop, FrozenDesktop, RECOVERED, camera},
        stage,
    },
    library::label,
};
use andthen_application::{
    capture::{
        region::Display,
        scene::{
            Lease, RecordingTarget,
            freeze::{Camera, Freeze, Mode, window::WindowShot},
        },
    },
    workspace::DesktopWorkspace,
};
use andthen_core::{Point, Rect};
use gpui::{AsyncApp, RenderImage};
use std::{cell::Cell, rc::Rc, sync::Arc};

thread_local! {
    static RETURN_TO:Cell<isize>=const{Cell::new(0)};
}

pub(crate) fn report(text: String) {
    super::workspace::feedback(text);
}
pub(crate) fn async_app() -> Option<AsyncApp> {
    super::scan::context()
}
pub(crate) fn scene() -> Option<Lease> {
    Some(DesktopWorkspace::application()?.editors.desktop())
}
pub(super) fn active() -> bool {
    andthen_application::capture::scene::capturing()
}
pub(super) fn focus() -> bool {
    if let Some(s) = scene().filter(stage::mounted) {
        stage::show(&s)
    }
    active()
}
pub(super) fn record_region() -> bool {
    let Some(s) = scene().filter(stage::mounted) else {
        return false;
    };
    recording::inherit(Some(&s));
    true
}
pub(super) fn close_thumbnail() -> bool {
    let visible = stage::thumbnail_rect().width > 0.;
    stage::dismiss_thumbnail();
    visible
}

fn inventory(monitors: &[windows::MonitorInfo]) -> Vec<(u32, Display)> {
    monitors
        .iter()
        .enumerate()
        .map(|(i, m)| (i as u32 + 1, m.display))
        .collect()
}
pub(crate) fn screens() -> Vec<(u32, Display)> {
    inventory(&windows::monitors())
}

pub(crate) fn stale() -> bool {
    let now = screens();
    if let Some(changed) = RECOVERED.with_borrow(|s| s.as_ref().map(|s| *s != now)) {
        return changed;
    }
    DESKTOP.with_borrow(|d| d.as_ref().is_some_and(|d| d.displays != now))
}
pub(crate) fn layout_changed() {
    if let Some(s) = scene()
        && stale()
    {
        s.displays_changed(&Desktop(s.clone()), refreeze)
    }
}
pub(crate) fn recover_desktop(scene: &Lease) -> bool {
    let Some(device) = camera(scene) else {
        return false;
    };
    if stale() {
        scene.displays_changed(&device, refreeze);
    } else if !stage::mounted(scene) {
        device.present()
    } else {
        return false;
    }
    true
}
pub(crate) fn record_target(
    scene: &Lease,
    target: RecordingTarget,
) -> Option<(Rect, Option<(u32, i32)>)> {
    camera(scene)?;
    (!stale() && !scene.read().historical())
        .then(|| (windows::physical(target.bounds), target.window))
}
pub(crate) fn frames(scene: &Lease, pins: bool) -> Vec<Arc<RenderImage>> {
    if camera(scene).is_none() {
        return vec![];
    }
    DESKTOP.with_borrow(|d| d.as_ref().map(|d| d.frames(pins)).unwrap_or_default())
}
pub(crate) fn retain_focus() {
    RETURN_TO.set(0);
}
pub(crate) fn dismiss(scene: &Lease) {
    if camera(scene).is_none() {
        return;
    }
    DESKTOP.take();
    RECOVERED.take();
    let prev = RETURN_TO.take();
    if prev != 0 {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: only reactivate while our capture still owns focus. Never
        // override a user's switch to a different application during capture.
        unsafe {
            let current = GetForegroundWindow();
            let mut pid = 0;
            GetWindowThreadProcessId(current, &mut pid);
            if pid == std::process::id() && IsWindow(prev as _) != 0 {
                SetForegroundWindow(prev as _);
            }
        }
    }
}
/// Apply the same temporary exclusion as pin controls, for both GDI
/// reads. The scope restores the windows even on cancellation or failure.
pub(crate) async fn retake(
    panels: &[pin_panel::Panel],
    cx: &AsyncApp,
) -> Option<Rc<FrozenDesktop>> {
    if panels.is_empty() {
        return None;
    }
    let pins = crate::pin::managed::window_ids(false);
    let _controls = panels
        .iter()
        .map(|panel| super::pin_visibility::Member::register(panel.borrowed(), false))
        .collect::<Option<Vec<_>>>()?;
    let frame = frozen::acquire(cx, Deadline::Triggered(Instant::now()))
        .await
        .ok()?;
    (pins == crate::pin::managed::window_ids(false)).then(|| Rc::new(frame))
}

fn refreeze() {
    if let Some(cx) = async_app() {
        launch(Mode::LayoutChanged, Deadline::LayoutChanged, &cx)
    }
}
pub(super) fn open(screen: Screen, repeat: bool, pressed: Instant, cx: &AsyncApp) {
    if focus() {
        return;
    }
    if Screen::at_pointer() != Some(screen) {
        report(
            label(
                "显示器已变化，请重新截图。",
                "Display changed. Capture again.",
            )
            .into(),
        );
        return;
    }
    launch(
        if repeat { Mode::Previous } else { Mode::Select },
        Deadline::Triggered(pressed),
        cx,
    )
}
fn option() -> bool {
    pin_panel::modifiers() & 4 != 0
}
fn launch(mode: Mode, deadline: Deadline, cx: &AsyncApp) {
    let (Some(scene), Some(app)) = (scene(), DesktopWorkspace::application()) else {
        report(label("截图尚未就绪，请重试。", "Capture is not ready. Try again.").into());
        return;
    };
    // SAFETY: sample borrowed foreground HWND for focus restoration only.
    let prev =
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() } as isize;
    let Some(job) = Freeze::begin(
        scene.clone(),
        mode,
        None,
        option(),
        crate::pin::managed::window_ids(false),
    ) else {
        report(
            label(
                "无法开始截图，请重试。",
                "Could not start capture. Try again.",
            )
            .into(),
        );
        return;
    };
    RETURN_TO.set(prev);
    let app = Rc::downgrade(&app);
    cx.spawn(async move |cx| {
        let frame = frozen::acquire(cx, deadline).await;
        if !job.pending() {
            return;
        }
        let device = Desktop(scene.clone());
        let Some(app) = app
            .upgrade()
            .filter(|w| DesktopWorkspace::application().is_some_and(|a| Rc::ptr_eq(&a, w)))
        else {
            return;
        };
        let previous = app
            .preferences
            .get()
            .filter(|_| job.previous())
            .and_then(|p| p.last_region());
        let mut error = label(
            "显示器或贴窗发生变化，请重新截图。",
            "Displays or pins changed. Capture again.",
        );
        let pins = match frame {
            Ok(d) => {
                DESKTOP.replace(Some(Rc::new(d)));
                Some(crate::pin::managed::window_ids(false))
            }
            Err(reason) => {
                error = reason;
                None
            }
        };
        if job
            .receive(
                &device,
                pins,
                pin_panel::mouse(),
                option(),
                previous.as_ref(),
            )
            .is_err()
        {
            report(error.into());
        }
    })
    .detach();
}
pub(crate) fn capture_window(scene: &Lease) {
    let (Some(cx), Some(app)) = (async_app(), DesktopWorkspace::application()) else {
        return;
    };
    if !app.editors.desktop().same(scene) {
        return;
    }
    let Some(shot) = WindowShot::begin(scene, crate::platform::copy_intent) else {
        return;
    };
    let shot = Rc::new(shot);
    let workspace = Rc::downgrade(&app);
    let (display, id, owner, bounds) = (
        windows::physical(shot.display),
        shot.id,
        shot.owner,
        windows::physical(shot.source),
    );
    let weak = Rc::downgrade(&shot);
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(WindowShot::PROGRESS_AFTER)
            .await;
        if let Some(job) = weak.upgrade().filter(|s| s.pending()) {
            stage::feedback(
                job.scene(),
                Some(label(
                    "正在截取实时窗口… 按 Esc 取消",
                    "Capturing window… Press Esc to cancel",
                )),
                true,
            );
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let frame = cx
            .background_executor()
            .spawn(async move {
                let source = recording::source::Source::photo(display, id, owner, bounds)?;
                let pixels = recording::still(source)?;
                let (w, h) = (pixels.width, pixels.height);
                let mut img = image::RgbaImage::from_raw(w, h, Arc::into_inner(pixels)?.bgra)?;
                for p in img.pixels_mut() {
                    p.0.swap(0, 2);
                    let alpha = u16::from(p[3]);
                    if alpha == 0 {
                        p.0 = [0; 4]
                    } else if alpha != 255 {
                        for c in &mut p.0[..3] {
                            *c = ((u16::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
                        }
                    }
                }
                let mut png = std::io::Cursor::new(Vec::new());
                img.write_to(&mut png, image::ImageFormat::Png).ok()?;
                Some((w, h, png.into_inner()))
            })
            .await;
        if !shot.pending() {
            return;
        }
        if !workspace
            .upgrade()
            .is_some_and(|w| DesktopWorkspace::application().is_some_and(|a| Rc::ptr_eq(&w, &a)))
        {
            stage::close(shot.scene());
            return;
        }
        let Some((w, h, png)) = frame.filter(|_| !stale()) else {
            if shot.recover() {
                if stale() {
                    layout_changed()
                } else {
                    stage::recover_window(shot.scene());
                    stage::feedback(
                        shot.scene(),
                        Some(label(
                            "窗口已变化或无法截取，请重试。",
                            "The window changed or could not be captured. Try again.",
                        )),
                        false,
                    );
                }
            }
            return;
        };
        if !shot.acquired() {
            return;
        }
        let Some(publication) = shot.encoded() else {
            return;
        };
        let visible = stage::thumbnail_visible(shot.display);
        stage::pause(shot.scene());
        let thumbnail = stage::Thumbnail {
            visible,
            display: shot.display,
            source: shot.source,
            pixels: Point::new(w.into(), h.into()),
            seconds: 5.,
            motion: cx.update(|cx| !cx.reduce_motion()),
        };
        if !stage::publish(shot, publication, thumbnail, png.into()) {
            report(label("未连接资料库。", "The library isn’t connected.").into());
        }
    })
    .detach()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_point_preserves_negative_origins_and_monitor_edges() {
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            for (x, y) in [(-2160, -3840), (-1, 0), (0, -1), (0, 0), (2559, 1439)] {
                let point = Point::new(f64::from(x) / scale, -f64::from(y) / scale);
                let pixel = desktop_pixel(point, scale).unwrap();
                assert_eq!((pixel.x, pixel.y), (x, y));
            }
        }
        assert!(desktop_pixel(Point::new(f64::NAN, 0.), 1.).is_none());
    }
}
