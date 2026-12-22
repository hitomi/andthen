//! Translate local AppKit events once. A desktop may span several GPUI
//! windows. A floating editor owns only its own shortcuts and scroll wheel.
use super::{picker, screens};
use crate::{capture::host, platform::pin_panel};
use andthen_application::{
    capture::scene::{
        pointer,
        route::{self, Event},
    },
    markup::viewport,
};
use andthen_core::{Point, graphics::keyboard};
use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{
    NSApplication, NSCursor, NSEvent, NSEventMask as Mask, NSEventModifierFlags as Flags,
    NSEventType as Kind, NSImage, NSWorkspace,
};
use objc2_foundation::{NSPoint, ns_string};
use std::{cell::RefCell, ptr::NonNull};
thread_local! {
    static MONITOR:RefCell<Option<Retained<AnyObject>>>=const{RefCell::new(None)};
    static CAMERA:Option<Retained<NSCursor>>= {
        use objc2::AnyThread;
        NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("camera.fill"),None)
        .map(|image|NSCursor::initWithImage_hotSpot(NSCursor::alloc(),&image,NSPoint::new(image.size().width/2.,image.size().height/2.)))
    };
}
pub(super) fn cursor(live: bool) {
    if live
        && CAMERA.with(|c| {
            c.as_ref().is_some_and(|c| {
                c.set();
                true
            })
        })
    {
        return;
    }
    NSCursor::crosshairCursor().set();
}
pub(super) fn motion() -> bool {
    !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}
pub(crate) fn install() {
    let mask = Mask::LeftMouseDown
        | Mask::LeftMouseDragged
        | Mask::LeftMouseUp
        | Mask::RightMouseDown
        | Mask::MouseMoved
        | Mask::FlagsChanged
        | Mask::KeyDown
        | Mask::KeyUp
        | Mask::ScrollWheel
        | Mask::Magnify;
    let handle = block2::RcBlock::new(|raw: NonNull<NSEvent>| {
        // SAFETY: AppKit lends the event for this synchronous invocation.
        if process(unsafe { raw.as_ref() }) {
            std::ptr::null_mut()
        } else {
            raw.as_ptr()
        }
    });
    // SAFETY: Installed on the GPUI main thread until application quit.
    MONITOR
        .replace(unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handle) });
}
pub(crate) fn shutdown() {
    if let Some(m) = MONITOR.take() {
        // SAFETY: consume the registration exactly once.
        unsafe { NSEvent::removeMonitor(&m) }
    }
}
fn key(e: &NSEvent) -> u8 {
    match e.keyCode() {
        48 => b'\t',
        49 => 32,
        53 => 27,
        36 | 76 => 13,
        51 | 117 => 127,
        96 => keyboard::F5,
        123 => keyboard::LEFT,
        124 => keyboard::RIGHT,
        125 => keyboard::DOWN,
        126 => keyboard::UP,
        _ => e
            .charactersIgnoringModifiers()
            .and_then(|v| match v.to_string().as_bytes() {
                [c] => Some(c.to_ascii_uppercase()),
                _ => None,
            })
            .unwrap_or_default(),
    }
}
fn steps(e: &NSEvent) -> Option<i64> {
    let dy = e.scrollingDeltaY();
    if !e.phase().is_empty()
        || !e.momentumPhase().is_empty()
        || dy.abs() <= e.scrollingDeltaX().abs()
        || e.modifierFlags()
            .intersects(Flags::Command | Flags::Option | Flags::Control | Flags::Shift)
    {
        return None;
    }
    let lines = if e.hasPreciseScrollingDeltas() {
        dy / 12.
    } else {
        dy
    };
    let ticks = lines.abs().round().clamp(1., 4.) as i64;
    Some(if (dy < 0.) ^ e.isDirectionInvertedFromDevice() {
        -ticks
    } else {
        ticks
    })
}
fn steps_for_viewport(e: &NSEvent) -> bool {
    e.r#type() == Kind::Magnify || steps(e).is_none()
}
fn process(e: &NSEvent) -> bool {
    let Some(marker) = MainThreadMarker::new() else {
        return false;
    };
    let kind = e.r#type();
    let desktop = screens::active();
    if desktop.is_none()
        && !matches!(
            kind,
            Kind::KeyDown | Kind::KeyUp | Kind::ScrollWheel | Kind::Magnify | Kind::MouseMoved
        )
    {
        return false;
    }
    let Some(window) = e
        .window(marker)
        .or_else(|| NSApplication::sharedApplication(marker).keyWindow())
    else {
        return false;
    };
    let raw = Retained::as_ptr(&window).cast_mut().cast();
    let Some(target) = super::route::Target::resolve(raw) else {
        return false;
    };
    let (id, palette) = (target.id, target.palette);
    let p = if matches!(kind, Kind::FlagsChanged | Kind::KeyDown | Kind::KeyUp) {
        pin_panel::mouse()
    } else {
        let p = window.convertPointToScreen(e.locationInWindow());
        Point::new(p.x, p.y)
    };
    if id == 0 && kind == Kind::MouseMoved {
        if target.scene.read().picking() {
            picker::track(palette, p, false)
        }
        return false;
    }
    if id == 0 && matches!(kind, Kind::Magnify | Kind::ScrollWheel) {
        let local = e.locationInWindow();
        let anchor = Point::new(local.x, local.y);
        if !viewport::content_area(palette).is_some_and(|r| r.contains(anchor)) {
            return false;
        }
        if steps_for_viewport(e) {
            let changed = if kind == Kind::Magnify {
                viewport::control(palette, viewport::PINCH, e.magnification(), anchor)
            } else {
                viewport::control(
                    palette,
                    if e.hasPreciseScrollingDeltas() {
                        viewport::PRECISE
                    } else {
                        viewport::PAN
                    },
                    0.,
                    Point::new(e.scrollingDeltaX(), e.scrollingDeltaY()),
                )
            };
            if changed {
                host::relayout(palette)
            }
            return changed;
        }
    }
    if kind == Kind::ScrollWheel {
        return steps(e).is_some_and(|steps| target.wheel(p, steps, e.timestamp()));
    }
    let phase = match kind {
        Kind::LeftMouseDown => pointer::DOWN,
        Kind::LeftMouseDragged => pointer::MOVE_TO,
        Kind::LeftMouseUp => pointer::UP,
        Kind::RightMouseDown => route::RIGHT,
        Kind::MouseMoved => route::HOVER,
        Kind::KeyDown => route::KEY,
        Kind::KeyUp => route::RELEASE,
        Kind::FlagsChanged => route::FLAGS,
        _ => return false,
    };
    let flags = e.modifierFlags();
    let keyboard = matches!(phase, route::KEY | route::RELEASE);
    let event = Event {
        point: p,

        phase,
        code: if keyboard { key(e) } else { 0 },
        repeat: keyboard && e.isARepeat(),
        option: flags.contains(Flags::Option),
        shift: flags.contains(Flags::Shift),
        primary: flags.contains(Flags::Command),
        control: flags.contains(Flags::Control),
        clicks: if phase == pointer::DOWN {
            e.clickCount().max(0) as usize
        } else {
            0
        },
        motion: motion(),
        ..Default::default()
    };
    target.route(event)
}
