//! Transient GPUI panels do not take key status. Losing focus is therefore
//! insufficient to detect clicks on another app, another tip or the desktop.
use block2::RcBlock;
use gpui::{App, DisplayId, Pixels, Point, Window, point, px};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSPanel, NSView, NSWindow, NSWindowStyleMask};
use objc2_core_graphics::{CGDisplayBounds, CGMainDisplayID};
use objc2_foundation::{NSPoint, NSRect};
use std::{cell::RefCell, collections::HashMap, ptr::NonNull};

pub(super) fn native(w: &Window) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    // SAFETY: the AppKit raw-window-handle is the live view of this GPUI
    // window. Only retain its owning NSWindow for the duration of this call.
    let view = unsafe { super::view(w).cast::<NSView>().as_ref()? };
    view.window()
}

struct Monitor(Retained<AnyObject>);

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: only the tokens returned by the two AppKit registrations
        // below are stored here. Both are removed exactly once on main.
        unsafe { NSEvent::removeMonitor(&self.0) };
    }
}

struct Listeners {
    windows: HashMap<u64, isize>,
    _local: Monitor,
    _global: Monitor,
}

thread_local! {
    static ACTIVE: RefCell<Option<Listeners>> = const { RefCell::new(None) };
}

impl Listeners {
    fn install() -> Option<Self> {
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        let local = RcBlock::new(|event: NonNull<NSEvent>| {
            // SAFETY: AppKit lends a valid event during this handler.
            notify(unsafe { event.as_ref() }.windowNumber());
            event.as_ptr()
        });
        // SAFETY: always return the same live event so the destination
        // receives the original click, even if the tip is dismissed.
        let local = Monitor(unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local)
        }?);
        // Global monitors only see events destined for other applications.
        // No key events, cursor tracking, accessibility or event tap.
        let global = RcBlock::new(|_: NonNull<NSEvent>| notify(0));
        let global = Monitor(NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
            mask, &global,
        )?);
        Some(Self {
            windows: HashMap::new(),
            _local: local,
            _global: global,
        })
    }
}

fn notify(target: isize) {
    // Window identity works even with overlapped windows, shadows and
    // multiple screens. outside() only enqueues a message on the GPUI loop.
    ACTIVE.with_borrow(|active| {
        if let Some(listeners) = active {
            for (&token, &number) in &listeners.windows {
                if target != number
                    && !crate::quick::active::menu_hit(token, target)
                    && !crate::pin::managed::outside(token, target)
                {
                    crate::overlay::outside(token);
                }
            }
        }
    });
}

pub(crate) fn watch_outside(token: u64, w: &Window) -> bool {
    let Some(window) = native(w) else {
        return false;
    };
    let number = window.windowNumber();
    if number <= 0 {
        return false;
    }
    if window
        .styleMask()
        .contains(NSWindowStyleMask::NonactivatingPanel)
        && let Some(panel) = window.downcast_ref::<NSPanel>()
    {
        panel.setHidesOnDeactivate(false);
        panel.setBecomesKeyOnlyIfNeeded(true);
    }
    if ACTIVE.with_borrow(Option::is_none) {
        let Some(pair) = Listeners::install() else {
            return false;
        };
        ACTIVE.set(Some(pair));
    }
    ACTIVE.with_borrow_mut(|active| {
        if let Some(listeners) = active {
            listeners.windows.insert(token, number);
            true
        } else {
            false
        }
    })
}

pub(crate) fn stop_watching(token: u64) {
    // Drop outside the RefCell borrow. AppKit may dispatch pending events.
    let removed = ACTIVE.with_borrow_mut(|active| {
        let listeners = active.as_mut()?;
        listeners.windows.remove(&token);
        active.take_if(|pair| pair.windows.is_empty())
    });
    drop(removed);
}

pub(super) fn shutdown() {
    drop(ACTIVE.take());
}

fn local_point(bounds: NSRect, global: NSPoint) -> Option<Point<Pixels>> {
    let x = global.x - bounds.origin.x;
    let y = global.y - bounds.origin.y;
    ((0.0..bounds.size.width).contains(&x) && (0.0..bounds.size.height).contains(&y))
        .then(|| point(px(x as f32), px(y as f32)))
}

fn quartz(anchor: [f64; 4], primary_height: f64) -> NSPoint {
    let [x, y, width, height] = anchor;
    NSPoint::new(x + width, primary_height - (y + height / 2.))
}

/// GPUI 0.3's MacDisplay and visible_bounds are local to a single display.
/// Both AppKit and Quartz use logical points here, even across Retina seams.
pub(crate) fn pointer_display(
    cx: &App,
    anchor: Option<[f64; 4]>,
) -> Option<(DisplayId, Point<Pixels>)> {
    let rect = anchor
        .filter(|r| r.iter().all(|n| n.is_finite()))
        .unwrap_or_else(|| {
            let p = NSEvent::mouseLocation();
            [p.x, p.y, 0., 0.]
        });
    let target = quartz(rect, CGDisplayBounds(CGMainDisplayID()).size.height);
    let mut edge = None;
    for display in cx.displays() {
        let Ok(id) = u32::try_from(u64::from(display.id())) else {
            continue;
        };
        let bounds = CGDisplayBounds(id);
        if let Some(origin) = local_point(bounds, target) {
            return Some((display.id(), origin));
        }
        // A selection can end exactly on the outside edge of its monitor.
        if rect[2] > 0. && target.x == bounds.origin.x + bounds.size.width {
            edge = local_point(bounds, NSPoint::new(target.x - 1., target.y))
                .map(|p| (display.id(), p))
                .or(edge);
        }
    }
    edge
}

fn fitted(mut frame: NSRect, visible: NSRect) -> NSRect {
    if visible.size.width <= 0. || visible.size.height <= 0. {
        return frame;
    }
    frame.size.width = frame.size.width.min(visible.size.width);
    frame.size.height = frame.size.height.min(visible.size.height);
    frame.origin.x = frame.origin.x.clamp(
        visible.origin.x,
        visible.origin.x + (visible.size.width - frame.size.width),
    );
    frame.origin.y = frame.origin.y.clamp(
        visible.origin.y,
        visible.origin.y + (visible.size.height - frame.size.height),
    );
    frame
}

pub(crate) fn fit_popup(w: &Window) {
    // macOS GPUI queues setContentSize on its foreground executor. Remember
    // the original monitor before an expansion can straddle two displays.
    let screen = native(w).and_then(|window| window.screen());
    w.on_next_frame(move |w, cx| {
        let Some(window) = native(w) else { return };
        // AppKit can synchronously deliver bounds notifications, so perform
        // the adjustment after releasing the GPUI window borrow.
        cx.spawn(async move |_| {
            if !window.isVisible() {
                return;
            }
            let Some(screen) = screen.or_else(|| window.screen()) else {
                return;
            };
            let frame = window.frame();
            let next = fitted(frame, screen.visibleFrame());
            if next != frame {
                window.setFrame_display(next, true);
            }
        })
        .detach();
    });
}

pub(crate) fn input_area(point: andthen_core::Point) -> Option<andthen_core::Rect> {
    let main = MainThreadMarker::new()?;
    let screens = objc2_app_kit::NSScreen::screens(main);
    let screen = screens.iter().min_by(|a, b| {
        let distance = |r: NSRect| {
            let dx = point.x - point.x.clamp(r.origin.x, r.origin.x + r.size.width);
            let dy = point.y - point.y.clamp(r.origin.y, r.origin.y + r.size.height);
            dx * dx + dy * dy
        };
        distance(a.frame()).total_cmp(&distance(b.frame()))
    })?;
    let r = screen.visibleFrame();
    Some(andthen_core::Rect::new(
        r.origin.x,
        r.origin.y,
        r.size.width,
        r.size.height,
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSSize;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
    }

    #[test]
    fn appkit_anchor_and_mouse_resolve_in_display_points() {
        let left = rect(-900., -300., 900., 1600.);
        let below = rect(0., 1080., 1400., 780.);
        assert_eq!(
            local_point(left, quartz([-810., 1200., 90., 20.], 1080.)),
            Some(point(px(180.), px(170.)))
        );
        let mouse = quartz([0., -125., 0., 0.], 1080.);
        assert_eq!(local_point(left, mouse), None);
        assert_eq!(local_point(below, mouse), Some(point(px(0.), px(125.))));
        assert_eq!(local_point(left, quartz([0., 0., 0., 0.], 1080.)), None);
    }

    #[test]
    fn expanded_tip_stays_on_original_monitor_and_clear_of_dock() {
        let area = rect(-860., -278., 860., 1500.);
        assert_eq!(
            fitted(rect(-80., -550., 320., 500.), area),
            rect(-320., -278., 320., 500.)
        );
        assert_eq!(fitted(rect(-820., 1000., 1500., 1600.), area), area);
        let inside = rect(-600., 100., 300., 90.);
        assert_eq!(fitted(inside, area), inside);
    }
}
