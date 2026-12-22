//! A chooser has one GPUI window. Inline setup and live controls own two:
//! a click-through border and an independently positioned transport bar.
//! Do not start SCK until both native windows exist and can be excluded.
use super::*;
use andthen_application::recording::panel::Screen;
use andthen_core::{
    Point, Rect,
    graphics::desktop::andthen_capture_align as align,
    input::placement::andthen_input_fit as fit,
    recording::controls::{
        andthen_recording_outline as outline, andthen_recording_toolbar as toolbar, bar_size,
    },
};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSFloatingWindowLevel, NSPanel, NSPopUpMenuWindowLevel, NSScreen, NSStatusWindowLevel,
    NSWindow, NSWindowCollectionBehavior as Behavior,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};

#[derive(Clone)]
struct Surface {
    token: u64,
    frame: Rect,
    native: Option<Retained<NSWindow>>,
}
impl Surface {
    fn new(frame: Rect) -> Self {
        Self {
            frame,
            native: None,
            token: overlay::reserve(),
        }
    }
    fn launch(&self, chooser: bool) -> bool {
        overlay::recording(
            self.token,
            chooser,
            self.frame.width as f32,
            self.frame.height as f32,
        )
    }
    fn place(&self) {
        if let Some(w) = &self.native {
            let frame = NSRect::new(
                NSPoint::new(self.frame.x, self.frame.y),
                NSSize::new(self.frame.width, self.frame.height),
            );
            if w.frame() != frame {
                w.setFrame_display(frame, true)
            }
        }
    }
    fn configure(&self, chooser: bool, edge: bool, live: bool) {
        let Some(w) = &self.native else { return };
        if !chooser {
            w.setCanHide(false);
            w.setHidesOnDeactivate(false);
            w.setOpaque(false);
            w.setMovable(live && !edge);
            w.setMovableByWindowBackground(live && !edge);
            w.setCollectionBehavior(
                Behavior::CanJoinAllSpaces | Behavior::FullScreenAuxiliary | Behavior::Transient,
            );
            if let Some(p) = w.downcast_ref::<NSPanel>() {
                p.setBecomesKeyOnlyIfNeeded(live || edge)
            }
        }
        w.setHasShadow(!edge);
        w.setIgnoresMouseEvents(edge);
        w.setLevel(if edge {
            NSStatusWindowLevel + 1
        } else if chooser {
            NSFloatingWindowLevel
        } else {
            NSPopUpMenuWindowLevel
        });
        self.place();
        w.orderFrontRegardless();
        if !edge && !live {
            w.makeKeyWindow()
        }
    }
    fn close(self) {
        if let Some(w) = self.native {
            w.orderOut(None)
        }
        overlay::close(self.token)
    }
}

fn visible(screen: Screen) -> Rect {
    let Some(mtm) = MainThreadMarker::new() else {
        return screen.frame;
    };
    let rect = |r: NSRect| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height);
    NSScreen::screens(mtm)
        .iter()
        .find(|s| rect(s.frame()) == screen.frame)
        .map(|s| rect(s.visibleFrame()))
        .unwrap_or(screen.frame)
}

pub(super) struct Windows {
    screen: Screen,
    target: Option<Rect>,
    bar: Surface,
    border: Option<Surface>,
    live: bool,
    opened: bool,
    awaiting: bool,
}
impl Windows {
    fn new(screen: Screen, target: Option<Rect>, window: bool, live: bool) -> Self {
        let area = visible(screen);
        let (frame, border) = if let Some(bounds) = target {
            let rect = align(screen.frame, screen.scale, bounds);
            let size = bar_size(area.width, window, live);
            (
                toolbar(size, rect, area),
                Some(Surface::new(outline(rect, screen.frame))),
            )
        } else {
            (
                fit(
                    Rect::new(
                        (area.x + area.width / 2. - 340.).floor(),
                        (area.y + area.height / 2. - 252.).floor(),
                        680.,
                        505.,
                    ),
                    area,
                ),
                None,
            )
        };
        Self {
            screen,
            target,
            bar: Surface::new(frame),
            border,
            live,
            opened: false,
            awaiting: false,
        }
    }
    fn owns(&self, id: u64) -> bool {
        self.bar.token == id || self.border.as_ref().is_some_and(|w| w.token == id)
    }
    fn launch(&self) -> bool {
        self.border.as_ref().is_none_or(|s| s.launch(false))
            && self.bar.launch(self.border.is_none())
    }
    fn close(self) {
        self.bar.close();
        if let Some(s) = self.border {
            s.close()
        }
    }
    fn control(&self) -> Option<u32> {
        u32::try_from(self.bar.native.as_ref()?.windowNumber())
            .ok()
            .filter(|id| *id > 0)
    }
}
impl Driver {
    pub(super) fn show(&self, plan: Option<Plan>, live: bool) -> bool {
        self.hide();
        let windows = {
            let view = self.panel.borrow();
            let Some(p) = view.as_ref() else { return false };
            Windows::new(
                p.screen(),
                plan.map(|p| p.bounds),
                plan.is_some_and(|p| p.has_window),
                live,
            )
        };
        self.token.set(windows.bar.token);
        let ok = windows.launch();
        self.device.tools.replace(Some(windows));
        ok
    }
    pub(super) fn hide(&self) {
        self.token.set(0);
        self.new_frame.set(false);
        if let Some(s) = self.device.tools.take() {
            s.close()
        }
    }
    fn attach(self: &Rc<Self>, token: u64, native: Retained<NSWindow>) {
        let (surface, chooser, edge, live) = {
            let mut state = self.device.tools.borrow_mut();
            let Some(s) = state.as_mut().filter(|s| s.owns(token)) else {
                return;
            };
            let chooser = s.border.is_none();
            let edge = s.bar.token != token;
            let surface = if edge {
                s.border.as_mut().unwrap()
            } else {
                &mut s.bar
            };
            surface.native = Some(native);
            (surface.clone(), chooser, edge, s.live)
        };
        // Positioning may reenter AppKit. Do not hold any driver borrow.
        surface.configure(chooser, edge, live);
        let waiting = {
            let mut state = self.device.tools.borrow_mut();
            let Some(s) = state.as_mut().filter(|s| s.owns(token)) else {
                return;
            };
            if s.opened
                || s.bar.native.is_none()
                || s.border.as_ref().is_some_and(|b| b.native.is_none())
            {
                return;
            }
            s.opened = true;
            s.awaiting
        };
        if self.control().is_none() {
            self.lost();
            return;
        }
        if live {
            if waiting {
                self.await_controls()
            }
        } else {
            self.preview_ready()
        }
    }
    pub(crate) fn await_controls(self: &Rc<Self>) {
        let opened = {
            let mut state = self.device.tools.borrow_mut();
            let Some(s) = state.as_mut() else { return };
            s.awaiting = true;
            s.opened
        };
        if opened {
            self.drive(Signal::Controls, "", 0);
        }
    }
    pub(super) fn control(&self) -> Option<u32> {
        self.device.tools.borrow().as_ref()?.control()
    }
    pub(super) fn focus(&self) {
        let native = self
            .device
            .tools
            .borrow()
            .as_ref()
            .and_then(|s| s.bar.native.clone());
        if let Some(w) = native {
            w.makeKeyAndOrderFront(None)
        }
    }
    pub(super) fn follow(&self, bounds: Rect) {
        let (border, bar) = {
            let mut state = self.device.tools.borrow_mut();
            let Some(s) = state
                .as_mut()
                .filter(|s| s.live && s.target != Some(bounds))
            else {
                return;
            };
            let Some(border) = s.border.as_mut() else {
                return;
            };
            s.target = Some(bounds);
            let rect = align(s.screen.frame, s.screen.scale, bounds);
            border.frame = outline(rect, s.screen.frame);
            s.bar.frame = toolbar(
                Point::new(s.bar.frame.width, s.bar.frame.height),
                rect,
                visible(s.screen),
            );
            (border.clone(), s.bar.clone())
        };
        border.place();
        bar.place();
    }
    pub(super) fn lost(self: &Rc<Self>) {
        if self.take.display() == Display::Preview {
            if !self.ready.get() {
                toast(label("无法预览录屏范围。", "Unable to preview recording.").into())
            }
            self.retire(Exit::Return);
        } else {
            self.drive(
                Signal::TargetLost,
                label(
                    "录屏工具栏已关闭，已停止录制。",
                    "Recording stopped because the toolbar closed.",
                ),
                0,
            );
        }
    }
}
fn owner(token: u64) -> Option<Rc<Driver>> {
    current().filter(|d| {
        d.device
            .tools
            .borrow()
            .as_ref()
            .is_some_and(|s| s.owns(token))
    })
}
pub(crate) fn ready(token: u64, w: &gpui::Window) -> bool {
    let Some(native) = super::super::popup::native(w) else {
        return false;
    };
    later(0, move || {
        if let Some(d) = owner(token) {
            d.attach(token, native)
        }
    });
    true
}
pub(crate) fn activated(token: u64) {
    later(0, move || {
        if let Some(d) = bar(token).filter(|d| d.take.display() == Display::Preview) {
            d.mic(super::microphone());
        }
    })
}
pub(crate) fn closed(token: u64) {
    later(0, move || {
        if let Some(d) = owner(token) {
            d.lost()
        }
    })
}
pub(crate) fn border(token: u64) -> Option<Snapshot> {
    let d = owner(token)?;
    let live = d.device.tools.borrow().as_ref()?.live;
    Some(Snapshot {
        surface: PanelSurface::Outline { live },
        ..Default::default()
    })
}
