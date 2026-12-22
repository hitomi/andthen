//! Win32 needs no second window controller. GPUI emits pointer, wheel and
//! keyboard events; the target and all gestures are shared with macOS.
use super::route::Target;
use crate::{
    capture::host,
    platform::{self, pin_panel},
};
use andthen_application::{
    capture::scene::{
        pointer,
        route::{self, Event},
    },
    markup::viewport,
};
use andthen_core::{Point as Position, graphics::keyboard};
use gpui::{prelude::*, *};
use std::{sync::OnceLock, time::Instant};

fn key(k: &Keystroke) -> u8 {
    match k.key.as_str() {
        "tab" => b'\t',
        "f5" => keyboard::F5,
        "left" => keyboard::LEFT,
        "right" => keyboard::RIGHT,
        "down" => keyboard::DOWN,
        "up" => keyboard::UP,
        "escape" => 27,
        " " | "space" => 32,
        "enter" | "return" => 13,
        "delete" | "backspace" => 127,
        s => match s.as_bytes() {
            [byte] => byte.to_ascii_uppercase(),
            _ => 0,
        },
    }
}
pub(super) fn motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled = 0i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION returns a BOOL in this stack local.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) != 0
            && enabled != 0
    }
}

fn dispatch(
    w: &mut Window,
    cx: &mut App,
    phase: u8,
    code: u8,
    modifiers: Modifiers,
    clicks: usize,
    repeat: bool,
) {
    let Some(target) = platform::hwnd(w).and_then(Target::resolve) else {
        return;
    };
    let event = Event {
        phase,
        code,
        clicks,
        repeat,
        point: pin_panel::mouse(),
        option: modifiers.alt,
        shift: modifiers.shift,
        primary: modifiers.control,
        control: modifiers.platform,
        motion: !cx.reduce_motion(),
        ..Default::default()
    };
    if target.route(event) {
        w.prevent_default();
        cx.stop_propagation();
    }
    if target.scene.read().live() && phase == route::HOVER {
        w.refresh()
    }
}
fn wheel(e: &ScrollEvent, w: &mut Window, cx: &mut App) {
    static START: OnceLock<Instant> = OnceLock::new();
    let Some(t) = platform::hwnd(w).and_then(Target::resolve) else {
        return;
    };
    let d = e.delta.pixel_delta(px(24.));
    let delta = Position::new(f32::from(d.x).into(), f32::from(d.y).into());
    let anchor = Position::new(
        f32::from(e.position.x).into(),
        f32::from(w.viewport_size().height - e.position.y).into(),
    );
    if t.id == 0 && !viewport::content_area(t.palette).is_some_and(|r| r.contains(anchor)) {
        return;
    }
    let scrolling = delta.y != 0.
        && !e.modifiers.control
        && t.wheel(
            pin_panel::mouse(),
            delta.y.signum() as i64,
            START.get_or_init(Instant::now).elapsed().as_secs_f64(),
        );
    if !scrolling && t.id == 0 {
        let changed = if e.modifiers.control {
            viewport::control(
                t.palette,
                viewport::PINCH,
                (delta.y / 240.).clamp(-0.5, 0.5),
                anchor,
            )
        } else {
            viewport::control(t.palette, viewport::PRECISE, 0., delta)
        };
        if changed {
            host::relayout(t.palette)
        }
    }
    cx.stop_propagation()
}

pub(in crate::capture) fn bind(
    body: Div,
    focus: &FocusHandle,
    screen: bool,
    live: bool,
    w: &Window,
) -> Div {
    let mut root = div()
        .relative()
        .size_full()
        .track_focus(focus)
        .on_key_down(|e, w, cx| {
            dispatch(
                w,
                cx,
                route::KEY,
                key(&e.keystroke),
                e.keystroke.modifiers,
                0,
                e.is_held,
            )
        })
        .on_key_up(|e, w, cx| {
            dispatch(
                w,
                cx,
                route::RELEASE,
                key(&e.keystroke),
                e.keystroke.modifiers,
                0,
                false,
            )
        })
        .on_modifiers_changed(|_, w, cx| dispatch(w, cx, route::FLAGS, 0, w.modifiers(), 0, false))
        .on_scroll(wheel)
        .child(body);
    if screen {
        root = root
            .cursor_crosshair()
            .on_mouse_down(MouseButton::Left, |e, w, cx| {
                dispatch(w, cx, pointer::DOWN, 0, e.modifiers, e.click_count, false)
            })
            .on_mouse_down(MouseButton::Right, |e, w, cx| {
                dispatch(w, cx, route::RIGHT, 0, e.modifiers, 0, false)
            })
            .on_mouse_move(|e, w, cx| {
                dispatch(
                    w,
                    cx,
                    if e.dragging() {
                        pointer::MOVE_TO
                    } else {
                        route::HOVER
                    },
                    0,
                    e.modifiers,
                    0,
                    false,
                )
            })
            .on_mouse_up(MouseButton::Left, |e, w, cx| {
                dispatch(w, cx, pointer::UP, 0, e.modifiers, 0, false)
            })
            .on_mouse_up_out(MouseButton::Left, |e, w, cx| {
                dispatch(w, cx, pointer::UP, 0, e.modifiers, 0, false)
            });
        if live {
            let camera = w.mouse_position();
            root = root.child(
                div()
                    .absolute()
                    .left(camera.x + px(8.))
                    .top(camera.y + px(9.))
                    .p(px(6.))
                    .rounded_full()
                    .bg(black().opacity(0.65))
                    .text_color(white())
                    .child(gpui_component::Icon::new(gpui_kit_assets::IconName::Camera)),
            )
        }
    }
    root
}
