//! GPUI owns every HWND. Use a single, y-up desktop coordinate space across
//! monitors. Scaling absolute coordinates by the target monitor's DPI would
//! introduce discontinuities along the boundary between two displays.
use andthen_application::pins::registry::managed::Monitor;
use andthen_core::{Point, Rect};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::*,
    UI::{HiDpi::GetDpiForSystem, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// SAFETY: callers borrow a live GPUI popup on the window thread.
pub(super) unsafe fn frameless(hwnd: HWND) {
    unsafe {
        // GPUI creates popups with style zero. Win32 adds a caption to
        // overlapped windows, reducing the usable area of narrow strips.
        let native = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if native & WS_THICKFRAME == 0 {
            SetWindowLongPtrW(
                hwnd,
                GWL_STYLE,
                ((native & !WS_CAPTION) | WS_POPUP) as isize,
            );
        }
    }
}

// GPUI answers WM_MOUSEACTIVATE with MA_ACTIVATE even for a passive
// popup. Deliver the click without moving focus away from the source.
unsafe extern "system" fn passive_input(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    unsafe {
        if msg == WM_MOUSEACTIVATE
            && GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE as isize != 0
        {
            return MA_NOACTIVATE as isize;
        }
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(passive_input), id);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe fn render_shadow(hwnd: HWND, enabled: bool) {
    use windows_sys::Win32::Graphics::Dwm::*;
    // SAFETY: DWM reads the policy synchronously on the window thread.
    unsafe {
        let policy = if enabled {
            DWMNCRP_ENABLED
        } else {
            DWMNCRP_DISABLED
        };
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY as u32,
            (&raw const policy).cast(),
            size_of_val(&policy) as u32,
        );
    }
}

// Keep the DWM sizing frame for its shadow, but give GPUI the entire
// rectangle. Resizing and hit testing belong to the pin canvas.
unsafe extern "system" fn pin_frame(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    unsafe {
        // Use a window-local timer distinct from GPUI's own timers.
        let timer = pin_frame as *const () as usize;
        match msg {
            WM_WINDOWPOSCHANGING => {
                // Win32 supplies a writable WINDOWPOS for this message.
                let pos = &mut *(lp as *mut WINDOWPOS);
                let mut old = RECT::default();
                if pos.flags & SWP_NOSIZE == 0
                    && GetWindowRect(hwnd, &mut old) != 0
                    && (old.right - old.left, old.bottom - old.top) != (pos.cx, pos.cy)
                {
                    // The GPUI surface catches up after WM_SIZE. Do not copy
                    // the old pixels or outline the intermediate rectangle.
                    pos.flags |= SWP_NOCOPYBITS;
                    if IsWindowVisible(hwnd) != 0 && SetTimer(hwnd, timer, 120, None) != 0 {
                        render_shadow(hwnd, false);
                    }
                }
            }
            WM_TIMER if wp == timer => {
                KillTimer(hwnd, timer);
                render_shadow(hwnd, true);
                return 0;
            }
            WM_NCCALCSIZE => return 0,
            WM_NCHITTEST => return HTCLIENT as isize,
            WM_NCDESTROY => {
                KillTimer(hwnd, timer);
                RemoveWindowSubclass(hwnd, Some(pin_frame), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe fn pin_shadow(hwnd: HWND) {
    use windows_sys::Win32::{
        Graphics::Dwm::*,
        UI::{Controls::MARGINS, Shell::SetWindowSubclass},
    };
    // SAFETY: installed on the owning thread, without borrowed callback data.
    unsafe {
        if SetWindowSubclass(hwnd, Some(pin_frame), 1, 0) == 0 {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_THICKFRAME as isize);
        render_shadow(hwnd, true);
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
}

pub(super) unsafe fn notify_size(hwnd: HWND) {
    unsafe {
        // SetWindowPos synchronously calls GPUI while it is already
        // updating the window. Deliver the client extent after return.
        let mut client = RECT::default();
        if GetClientRect(hwnd, &mut client) != 0 {
            let size = client.right as isize | ((client.bottom as isize) << 16);
            PostMessageW(hwnd, WM_SIZE, SIZE_RESTORED as usize, size);
        }
    }
}

pub(crate) fn scale() -> f64 {
    // SAFETY: no handles, returns system DPI, independent of current monitor.
    f64::from(unsafe { GetDpiForSystem() }.max(96)) / 96.
}
pub(super) fn bounds(r: RECT) -> Rect {
    let k = scale();
    Rect::new(
        f64::from(r.left) / k,
        -f64::from(r.bottom) / k,
        f64::from(r.right - r.left) / k,
        f64::from(r.bottom - r.top) / k,
    )
}
pub(crate) fn screens() -> Vec<Monitor> {
    unsafe extern "system" fn visit(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: EnumDisplayMonitors borrows a live HMONITOR. The callback
        // receives the only mutable reference to the local vector.
        if unsafe { GetMonitorInfoW(h, &mut info.monitorInfo) } != 0 {
            let n = info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len());
            let id = String::from_utf16_lossy(&info.szDevice[..n]);
            let r = bounds(info.monitorInfo.rcWork);
            let view = Rect::new(r.x + 6., r.y + 6., r.width - 12., r.height - 12.);
            unsafe { &mut *(data as *mut Vec<Monitor>) }.push(Monitor::new(
                id,
                view,
                bounds(info.monitorInfo.rcMonitor),
            ));
        }
        1
    }
    let mut screens = Vec::new();
    // SAFETY: enumeration is synchronous, with no concurrent vector access.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(visit),
            (&raw mut screens) as LPARAM,
        )
    };
    screens
}
pub(crate) fn mouse() -> Point {
    let mut p = POINT::default();
    // SAFETY: caller owns writable point storage.
    unsafe { GetCursorPos(&mut p) };
    Point::new(f64::from(p.x) / scale(), -f64::from(p.y) / scale())
}
fn down(key: u16) -> bool {
    // SAFETY: only the virtual key pressed-state bit is read.
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}
pub(crate) fn pressed() -> bool {
    down(VK_LBUTTON)
}
pub(crate) fn modifiers() -> u8 {
    [
        down(VK_LWIN) || down(VK_RWIN),
        down(VK_SHIFT),
        down(VK_MENU),
        down(VK_CONTROL),
    ]
    .into_iter()
    .enumerate()
    .fold(0, |bits, (i, active)| bits | (u8::from(active) << i))
}
pub(crate) fn foreground() -> isize {
    // SAFETY: borrow the current HWND without ownership or truncation.
    unsafe { GetForegroundWindow() as isize }
}
pub(crate) fn copy_pin(
    parent: gpui::AnyWindowHandle,
    owner: &str,
    image: &andthen_application::pins::registry::managed::ImageSource,
) -> bool {
    super::enqueue_copy(
        parent,
        super::clipboard_image::Source::Pin(owner.to_owned(), image.clone()),
        crate::platform::copy_intent(),
    )
    .is_ok()
}
pub(crate) fn output(
    owner: gpui::AnyWindowHandle,
    image: Vec<u8>,
    copy: Option<super::CopyIntent>,
) -> bool {
    if let Some(intent) = copy {
        super::enqueue_copy(
            owner,
            super::clipboard_image::Source::Generated(image),
            intent,
        )
        .is_ok()
    } else {
        super::enqueue_save(owner, None, image).is_ok()
    }
}
// Win32 has only one topmost band. Activating a frozen display can
// otherwise cover its passive toolbar, even after both are visible.
struct Layer {
    hwnd: HWND,
    order: isize,
}

thread_local! {
    static LAYERS: std::cell::RefCell<Vec<std::rc::Weak<Layer>>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl Layer {
    fn register(hwnd: HWND, order: isize) -> std::rc::Rc<Self> {
        let layer = std::rc::Rc::new(Self { hwnd, order });
        LAYERS.with_borrow_mut(|layers| {
            layers.retain(|entry| entry.strong_count() != 0);
            layers.push(std::rc::Rc::downgrade(&layer));
        });
        layer
    }

    fn restore_above(&self) {
        let mut above = LAYERS.with_borrow(|layers| {
            layers
                .iter()
                .filter_map(std::rc::Weak::upgrade)
                .filter(|other| other.order > self.order)
                .collect::<Vec<_>>()
        });
        above.sort_by_key(|item| item.order);
        // SAFETY: weak registrations follow GPUI panel lifetimes on the UI
        // thread. Never hold the registry borrow across Win32 callbacks.
        for item in above {
            unsafe {
                if IsWindowVisible(item.hwnd) != 0 {
                    SetWindowPos(
                        item.hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                    );
                }
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Panel {
    hwnd: HWND,
    instance: u32,
    layer: Option<std::rc::Rc<Layer>>,
    _pin: Option<std::rc::Rc<super::pin_visibility::Member>>,
}
impl Panel {
    /// Identity for comparing visible pins within a frozen acquisition.
    /// Never reinterpret these numbers as native HWND or WGC window IDs.
    pub(crate) fn capture_id(&self) -> Option<u32> {
        self.screen_id().map(|_| self.instance)
    }
    fn next_id() -> Option<u32> {
        thread_local! { static ID:std::cell::Cell<u32>=const{std::cell::Cell::new(0)}; }
        let next = ID.get().checked_add(1)?;
        ID.set(next);
        Some(next)
    }
    pub(crate) fn attach(w: &gpui::Window, layer: isize) -> Option<Self> {
        let hwnd = super::hwnd(w)?;
        // SAFETY: GPUI supplied this live HWND and owns its lifetime.
        unsafe {
            frameless(hwnd);
            if layer == 0 {
                pin_shadow(hwnd);
            }
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_TOOLWINDOW as isize);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
            );
        }
        // The managed pin family occupies the local body/toolbar layers.
        // Other transient panels also use this adapter at higher levels.
        let pin = if (0..=4).contains(&layer) {
            Some(super::pin_visibility::Member::register(hwnd, layer == 0)?)
        } else {
            None
        };
        Some(Self {
            hwnd,
            instance: Self::next_id()?,
            layer: (layer >= 24).then(|| Layer::register(hwnd, layer)),
            _pin: pin,
        })
    }
    pub(crate) fn screen_id(&self) -> Option<i64> {
        // SAFETY: synchronous query for a GPUI-owned HWND. Quick overlays
        // compare against native click targets, so retain the full pointer.
        (unsafe { IsWindowVisible(self.hwnd) } != 0).then_some(self.hwnd as isize as i64)
    }
    pub(crate) fn scale(&self) -> f64 {
        scale()
    }
    pub(crate) fn dpi_ratio(&self) -> f64 {
        // SAFETY: this is the borrowed, live HWND attached to this panel.
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) };
        if dpi == 0 {
            1.
        } else {
            f64::from(dpi) / (96. * scale())
        }
    }
    pub(crate) fn area(&self) -> Option<Rect> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: monitor and window are borrowed for this call only.
        let ok = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                &mut info,
            )
        };
        (ok != 0).then(|| bounds(info.rcWork))
    }
    pub(crate) fn frame(&self) -> Rect {
        let mut r = RECT::default();
        // SAFETY: r is a writable buffer owned by this stack frame.
        unsafe { GetWindowRect(self.hwnd, &mut r) };
        bounds(r)
    }
    pub(crate) fn place(&self, r: Rect) {
        let k = scale();
        let px = |v: f64| (v * k).round() as i32;
        let (x, y, w, h) = (
            px(r.x),
            px(-r.y - r.height),
            px(r.width).max(1),
            px(r.height).max(1),
        );
        // SAFETY: retain focus, owner and z-order during drag and animation.
        unsafe {
            let mut prev = RECT::default();
            if GetWindowRect(self.hwnd, &mut prev) != 0
                && (
                    prev.left,
                    prev.top,
                    prev.right - prev.left,
                    prev.bottom - prev.top,
                ) != (x, y, w, h)
            {
                let resize = (prev.right - prev.left, prev.bottom - prev.top) != (w, h);
                let mut flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
                if !resize {
                    flags |= SWP_NOSIZE;
                }
                SetWindowPos(self.hwnd, std::ptr::null_mut(), x, y, w, h, flags);
                if resize {
                    notify_size(self.hwnd);
                }
            }
        }
    }
    pub(crate) fn input_panel(&self, key: bool) {
        // Keep passive toolbars from stealing focus from the source editor.
        // SAFETY: installed on the GPUI thread without borrowed data.
        unsafe {
            if !key {
                windows_sys::Win32::UI::Shell::SetWindowSubclass(
                    self.hwnd,
                    Some(passive_input),
                    1,
                    0,
                );
            }
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let style = if key {
                style & !WS_EX_NOACTIVATE
            } else {
                style | WS_EX_NOACTIVATE
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style as isize);
        }
    }
    pub(crate) fn show(&self, visible: bool, opacity: f64, transparent: bool, editing: bool) {
        // SAFETY: change only extended styles affecting mouse hit-testing
        // and alpha. Never activate a hover accessory on show.
        unsafe {
            if IsWindow(self.hwnd) == 0 {
                return;
            }
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let bits = if transparent {
                WS_EX_LAYERED | WS_EX_TRANSPARENT
            } else if opacity < 1. {
                WS_EX_LAYERED
            } else {
                0
            };
            let next = (style & !(WS_EX_TRANSPARENT | WS_EX_LAYERED)) | bits;
            if next != style {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next as isize);
            }
            if bits != 0 {
                SetLayeredWindowAttributes(self.hwnd, 0, (opacity * 255.).round() as u8, LWA_ALPHA);
            }
            let changed = (IsWindowVisible(self.hwnd) != 0) != visible;
            if changed {
                ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if editing && visible {
                SetForegroundWindow(self.hwnd);
                // A popup first shown without activation can be foreground
                // while keyboard focus still belongs to another HWND.
                if GetForegroundWindow() == self.hwnd
                    && GetFocus() != self.hwnd
                    && next & WS_EX_NOACTIVATE == 0
                {
                    SetFocus(self.hwnd);
                }
            }
            if visible
                && (changed || editing)
                && let Some(layer) = &self.layer
            {
                layer.restore_above();
            }
        }
    }
}

pub(crate) fn drawing_displays() -> Vec<(Rect, Rect, f64)> {
    super::capture::windows::displays()
        .into_iter()
        .map(|(full, work)| (full, work, scale()))
        .collect()
}

impl Panel {
    pub(crate) fn borrowed(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn for_tooltip(w: &gpui::Window) -> Option<Self> {
        Self::editor(w)
    }
    pub(crate) fn editor(w: &gpui::Window) -> Option<Self> {
        Some(Self {
            hwnd: super::hwnd(w)?,
            instance: Self::next_id()?,
            layer: None,
            _pin: None,
        })
    }

    pub(crate) fn bring_forward(&self) {
        // SAFETY: activation never transfers ownership of the GPUI HWND.
        unsafe {
            // Editors are created hidden until their first image is ready.
            if IsWindowVisible(self.hwnd) == 0 {
                ShowWindow(self.hwnd, SW_SHOW);
            }
            SetForegroundWindow(self.hwnd);
        }
    }

    pub(crate) fn screen_rect(&self, r: Rect) -> Rect {
        let mut origin = POINT::default();
        let mut client = RECT::default();
        // SAFETY: both structures are writable stack locals for this HWND.
        unsafe {
            GetClientRect(self.hwnd, &mut client);
            origin.y = client.bottom;
            ClientToScreen(self.hwnd, &mut origin);
        }
        Rect::new(
            r.x + f64::from(origin.x) / scale(),
            r.y - f64::from(origin.y) / scale(),
            r.width,
            r.height,
        )
    }

    pub(crate) fn precise(&self, r: Rect) {
        self.place(r);
    }

    pub(crate) fn level(&self) -> isize {
        // Win32 has two z-order bands. Editor fields belong above the
        // editor via an owned HWND, outside the managed-pin layers.
        if unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) } & WS_EX_TOPMOST as isize != 0 {
            27
        } else {
            10
        }
    }

    pub(crate) fn capture(&self, key: bool, _shadow: bool, screen: bool) {
        self.input_panel(key || screen);
    }
    pub(crate) fn mount(&self, child: &Self) {
        // SAFETY: set the owner, not the parent, of a top-level GPUI popup.
        unsafe {
            SetWindowLongPtrW(child.hwnd, GWLP_HWNDPARENT, self.hwnd as isize);
        }
    }
    pub(crate) fn detach(&self, child: &Self) {
        // SAFETY: detach only if this panel still owns the borrowed window.
        unsafe {
            if GetWindowLongPtrW(child.hwnd, GWLP_HWNDPARENT) == self.hwnd as isize {
                SetWindowLongPtrW(child.hwnd, GWLP_HWNDPARENT, 0);
            }
        }
    }
}
