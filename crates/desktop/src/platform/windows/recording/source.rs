//! Windows Graphics Capture. A window target is always a real HWND capture,
//! never a crop of whatever happens to cover that window on the desktop.
mod targets;
use andthen_application::recording::{
    feed::{Feed, Observation, Phase},
    panel::{Scene, Screen, Window},
};
use andthen_core::{Point, Rect, recording::draft::Plan};
use std::{
    sync::{Arc, LazyLock, RwLock, mpsc},
    time::{Duration, Instant},
};
use targets::{Identity, Registry};
use windows::Win32::Graphics::{Direct3D11::*, Dxgi::Common::*};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::*,
    window::Window as NativeWindow,
};
use windows_sys::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITORINFO},
    UI::WindowsAndMessaging::{
        GCW_ATOM, GetClassLongW, GetCursorPos, GetWindowThreadProcessId, IsIconic,
    },
};

fn screen(id: usize) -> Option<Rect> {
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    // SAFETY: monitor is only borrowed. A removed display fails the query.
    if unsafe { GetMonitorInfoW(id as _, &mut m) } == 0 {
        return None;
    }
    Some(bounds(m.rcMonitor))
}
fn bounds(r: RECT) -> Rect {
    Rect::new(
        r.left.into(),
        -f64::from(r.bottom),
        f64::from(r.right - r.left),
        f64::from(r.bottom - r.top),
    )
}
static TARGETS: LazyLock<RwLock<Registry>> = LazyLock::new(Default::default);

fn identity(w: &NativeWindow) -> Option<Identity> {
    let handle = w.as_raw_hwnd();
    let mut pid = 0;
    // SAFETY: Win32 validates the borrowed handle. No pointer to our
    // registry escapes, and no registry lock spans a native call.
    let (thread, class, minimized) = unsafe {
        (
            GetWindowThreadProcessId(handle, &mut pid),
            GetClassLongW(handle, GCW_ATOM),
            IsIconic(handle),
        )
    };
    if thread == 0
        || class == 0
        || pid == 0
        || pid == std::process::id()
        || minimized != 0
        || !w.is_valid()
    {
        return None;
    }
    Some(Identity {
        handle: handle as usize,
        owner: i32::try_from(pid).ok()?,
        thread,
        class,
    })
}

fn resolve(id: u32, owner: i32) -> Option<NativeWindow> {
    let key = TARGETS.read().ok()?.resolve(id, owner)?;
    let window = NativeWindow::from_raw_hwnd(key.handle as _);
    (identity(&window)? == key).then_some(window)
}

fn frame(w: &NativeWindow) -> Option<Rect> {
    let r = w.rect().ok()?;
    Some(bounds(RECT {
        left: r.left,
        right: r.right,
        top: r.top,
        bottom: r.bottom,
    }))
}

#[derive(Clone, Copy)]
pub struct Source {
    monitor: usize,
    display: Rect,
    plan: Plan,
    standalone: bool,
    local: Rect,
}

pub fn windows() -> Option<Vec<Window>> {
    // One foreground inventory feeds the screenshot picker and recorder.
    // Failure retires the inventory rather than reviving a stale token.
    let Ok(windows) = NativeWindow::enumerate() else {
        TARGETS.write().ok()?.publish(Vec::<(Identity, ())>::new());
        return None;
    };
    let rows = windows
        .into_iter()
        .filter_map(|w| {
            let key = identity(&w)?;
            let frame = frame(&w)?;
            let name = w.title().ok()?;
            Some((key, (key.owner, frame, name)))
        })
        .collect();
    let rows = TARGETS.write().ok()?.publish(rows);
    Some(
        rows.into_iter()
            .map(|(id, (owner, frame, name))| Window {
                id,
                owner,
                captured: Some(owner),
                frame,
                name,
            })
            .collect(),
    )
}
fn monitors() -> Option<Vec<Source>> {
    let sources: Vec<_> = Monitor::enumerate()
        .ok()?
        .into_iter()
        .filter_map(|m| {
            let monitor = m.as_raw_hmonitor() as usize;
            let display = screen(monitor)?;
            valid(display).then_some(Source {
                monitor,
                display,
                plan: Plan {
                    bounds: display,
                    ..Default::default()
                },
                local: Rect::new(0., 0., display.width, display.height),
                standalone: false,
            })
        })
        .collect();
    Some(sources)
}
pub fn scene() -> Option<(Scene, Vec<Source>)> {
    let sources = monitors()?;
    let screens = sources.iter().map(Source::screen).collect();
    let windows = windows()?;
    let mut p = POINT::default();
    // SAFETY: writable local POINT, no retained pointer.
    unsafe {
        GetCursorPos(&mut p);
    }
    Some((
        Scene {
            screens,
            windows,
            cursor: Point {
                x: p.x.into(),
                y: -f64::from(p.y),
            },
            inherit: None,
            pins_available: true,
            hevc: false,
        },
        sources,
    ))
}
fn valid(r: Rect) -> bool {
    r.width >= 2.
        && r.height >= 2.
        && r.width.max(r.height) <= 16384.
        && r.width * r.height <= 40_000_000.
}
impl Source {
    // Window-only WGC stills are not cropped to a display. Resizable frames
    // often extend outside a monitor. Recordings retain their stricter policy.
    pub fn photo(display: Rect, id: u32, owner: i32, rect: Rect) -> Option<Self> {
        let sources = monitors()?;
        let mut src = sources.into_iter().find(|s| s.display == display)?;
        src.standalone = true;
        src.select(Plan {
            bounds: rect,
            window: id,
            owner,
            has_window: true,
            has_owner: true,
            ..Default::default()
        })
    }
    fn screen(&self) -> Screen {
        Screen {
            frame: self.display,
            scale: 1.,
            width: self.display.width as _,
            height: self.display.height as _,
            valid: true,
        }
    }
    pub fn visibility(
        self,
    ) -> Result<Option<std::rc::Rc<super::super::pin_visibility::Scope>>, &'static str> {
        (!self.plan.has_window)
            .then(|| super::super::pin_visibility::Scope::acquire(self.plan.options.pins))
            .transpose()
    }
    pub fn bounds(self) -> Rect {
        self.plan.bounds
    }
    fn feed(&self) -> Option<Feed> {
        Feed::new(
            self.screen(),
            self.plan,
            false,
            std::process::id() as i32,
            0,
        )
        .ok()
    }
    pub fn select(mut self, mut plan: Plan) -> Option<Self> {
        if !valid(plan.bounds) {
            return None;
        }
        // A WGC window stream always isolates the HWND (no pin composition).
        if plan.has_window {
            plan.options.pins = false;
        }
        self.plan = plan;
        if !self.standalone {
            self.local = self.feed()?.settings().source;
        }
        self.observe(Phase::Start)?;
        Some(self)
    }
    pub fn current(&self) -> Option<Rect> {
        self.observe(Phase::Live)
    }
    fn observe(&self, phase: Phase) -> Option<Rect> {
        if screen(self.monitor)? != self.display {
            return None;
        }
        let p = self.plan;
        let bounds = if p.has_window {
            frame(&resolve(p.window, p.owner)?)?
        } else {
            p.bounds
        };
        if self.standalone {
            // Standalone photos keep the actual invisible WGC resize margins.
            return (self.display.intersection(bounds).is_some()
                && (phase != Phase::Start || bounds == p.bounds)
                && (bounds.width, bounds.height) == (p.bounds.width, p.bounds.height))
                .then_some(bounds);
        }
        // The encoder and crop are fixed at start. Reject size changes while
        // allowing isolated windows to move within the selected display.
        self.feed()?
            .inspect(
                Observation {
                    bounds,
                    window: p.window,
                    owner: p.owner,
                    visible: true,
                    matches: true,
                    // WASAPI access is verified when opening the audio client.
                    microphone: true,
                },
                phase,
                Some(p.bounds),
            )
            .ok()
    }
    fn crop(&self, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
        if self.plan.has_window {
            // WGC excludes invisible resize margins. Take the real content
            // dimensions from the first frame, never include a neighbour.
            return valid(Rect::new(0., 0., w.into(), h.into())).then_some((0, 0, w, h));
        }
        if (w, h) != (self.display.width as u32, self.display.height as u32) {
            return None;
        }
        let x = self.local.x as u32;
        let y = self.local.y as u32;
        let (cw, ch) = (self.local.width as u32, self.local.height as u32);
        (x + cw <= w && y + ch <= h).then_some((x, y, cw, ch))
    }
}

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}
pub struct FrameSource {
    pub rx: mpsc::Receiver<Arc<Pixels>>,
    pool: mpsc::SyncSender<Vec<u8>>,
    capture: Option<CaptureControl<Frames, ()>>,
}
impl FrameSource {
    pub fn open(src: Source) -> Option<Self> {
        if src.current()? != src.bounds() {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (pool, free) = mpsc::sync_channel(2);
        let flags = (src, tx, free);
        let cursor = if src.plan.options.cursor {
            CursorCaptureSettings::WithCursor
        } else {
            CursorCaptureSettings::WithoutCursor
        };
        fn run<T: TryIntoCaptureItemWithType + Send + 'static>(
            item: T,
            flags: Flags,
            cursor: CursorCaptureSettings,
        ) -> Option<CaptureControl<Frames, ()>> {
            let settings = Settings::new(
                item,
                cursor,
                DrawBorderSettings::Default,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                flags,
            );
            Frames::start_free_threaded(settings).ok()
        }
        let capture = if src.plan.has_window {
            let window = resolve(src.plan.window, src.plan.owner)?;
            let capture = run(window, flags, cursor)?;
            // Creating a WGC item is asynchronous. A removed or reused
            // target must stop before its first frame reaches the caller.
            if src.current() != Some(src.bounds()) {
                let _ = capture.stop();
                return None;
            }
            capture
        } else {
            run(Monitor::from_raw_hmonitor(src.monitor as _), flags, cursor)?
        };
        Some(Self {
            rx,
            pool,
            capture: Some(capture),
        })
    }
    pub fn recycle(&self, pixels: Arc<Pixels>) {
        if let Some(p) = Arc::into_inner(pixels) {
            let _ = self.pool.try_send(p.bgra);
        }
    }
    pub fn ended(&self) -> bool {
        self.capture
            .as_ref()
            .is_none_or(CaptureControl::is_finished)
    }
}
impl Drop for FrameSource {
    fn drop(&mut self) {
        if let Some(c) = self.capture.take() {
            let _ = c.stop();
        }
    }
}
type Flags = (
    Source,
    mpsc::SyncSender<Arc<Pixels>>,
    mpsc::Receiver<Vec<u8>>,
);
struct Frames {
    flags: Flags,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    last: Option<Instant>,
    spare: Option<Vec<u8>>,
}
impl GraphicsCaptureApiHandler for Frames {
    type Flags = Flags;
    type Error = ();
    fn new(ctx: Context<Flags>) -> Result<Self, ()> {
        Ok(Self {
            flags: ctx.flags,
            device: ctx.device,
            context: ctx.device_context,
            staging: None,
            last: None,
            spare: None,
        })
    }
    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        ctl: InternalCaptureControl,
    ) -> Result<(), ()> {
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_millis(30))
        {
            return Ok(());
        }
        self.last = Some(Instant::now());
        let (x, y, width, height) = self.flags.0.crop(frame.width(), frame.height()).ok_or(())?;
        if self.staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _,
                ..Default::default()
            };
            let mut dst = None;
            // SAFETY: WGC returns a BGRA8 texture on this device; every
            // subsequent access stays inside this serialized frame callback.
            unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut dst)) }.map_err(|_| ())?;
            self.staging = Some((width, height, dst.ok_or(())?))
        }
        let Some((w, h, texture)) = &self.staging else {
            return Err(());
        };
        if (*w, *h) != (width, height) {
            return Err(());
        }
        let area = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + width,
            bottom: y + height,
            back: 1,
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let stride = width as usize * 4;
        let mut bgra = self
            .spare
            .take()
            .or_else(|| self.flags.2.try_recv().ok())
            .unwrap_or_else(|| vec![0; stride * height as usize]);
        // SAFETY: crop was validated against the source dimensions. The
        // staging texture stays alive and mapped only across this row copy.
        unsafe {
            self.context.CopySubresourceRegion(
                texture,
                0,
                0,
                0,
                0,
                frame.as_raw_texture(),
                0,
                Some(&area),
            );
            self.context
                .Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|_| ())?;
            if mapped.pData.is_null() || (mapped.RowPitch as usize) < stride {
                self.context.Unmap(texture, 0);
                return Err(());
            }
            for (y, row) in bgra.chunks_exact_mut(stride).enumerate() {
                std::ptr::copy_nonoverlapping(
                    mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize),
                    row.as_mut_ptr(),
                    stride,
                )
            }
            self.context.Unmap(texture, 0);
        }
        match self.flags.1.try_send(Arc::new(Pixels {
            width,
            height,
            bgra,
        })) {
            Ok(()) => (),
            Err(mpsc::TrySendError::Full(frame)) => {
                self.spare = Arc::into_inner(frame).map(|p| p.bgra)
            }
            Err(mpsc::TrySendError::Disconnected(_)) => ctl.stop(),
        }
        Ok(())
    }
}
