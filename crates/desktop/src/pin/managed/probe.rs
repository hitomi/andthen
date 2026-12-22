//! Exercise the real image pin in editor_interaction's private workspace.
use super::{
    DesktopWorkspace, Display, Part, Point, Pointer, Rect, andthen_pin_gesture, displays, get,
    overlay, picture, pins,
};
use crate::capture::host::interaction::until;
use gpui::{
    AsyncApp, KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, PlatformInput, ScrollDelta,
    ScrollEvent, point, px,
};
use std::rc::Rc;

pub(super) fn pixels(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_pixel(w, h, image::Rgba([41, 127, 196, 255]))
}

fn matches_size(frame: Rect, width: f64, height: f64) -> bool {
    (frame.width - width).abs() <= 1. && (frame.height - height).abs() <= 1.
}

fn settled(cx: &AsyncApp, d: &Display, folded: bool, expanded: Rect) -> bool {
    let Some(body) = d.panel() else { return false };
    let frame = body.frame();
    // A fast system or reduced motion may skip all intermediate samples.
    // Whenever the transition is observable the native window must be large
    // enough to draw the entire image in either direction.
    if let Some(animation) = d.transition.get() {
        assert!(matches_size(
            frame,
            animation.fold.window.width,
            animation.fold.window.height
        ));
        assert!(frame.width + 1. >= expanded.width && frame.height + 1. >= expanded.height);
        return false;
    }
    let model = pins::view(&d.owner).unwrap();
    if model.folded != folded
        || !matches_size(frame, model.frame.width, model.frame.height)
        || pins::awaiting_frame(&d.owner)
        || body.screen_id().is_none()
    {
        return false;
    }
    cx.update(|cx| {
        let Some(size) = overlay::probe_viewport(d.main, cx) else {
            return false;
        };
        overlay::probe_view::<crate::pin::Pin>(d.main, cx).is_some_and(|view| {
            let pin = view.read(cx);
            pin.data.folded == folded
                && pin.data.ready
                && pin.texture.is_some()
                && matches_size(frame, size.width.into(), size.height.into())
        })
    })
}

async fn gestures(cx: &AsyncApp, d: &Rc<Display>) {
    let body = d.panel().unwrap();
    let area = body.area().unwrap();
    let half = if body.scale() > 1. { 0.5 } else { 0. };
    let r = Rect::new(
        area.x + 50. + half,
        area.top() - 195.,
        256. + half,
        128. + half,
    );
    pins::position(&d.owner, r, true);
    d.perform("hover", "1", "");
    d.draw();
    let tools_visible = || d.pane(Part::Tools).and_then(|p| p.screen_id()).is_some();
    until(cx, "pin toolbar", || {
        tools_visible() && settled(cx, d, false, r)
    })
    .await;
    let view = pins::view(&d.owner).unwrap();
    let native = body.frame();
    let start = Pointer {
        point: Point::new(r.x + 30., r.y + 50.),
        frame: view.frame,
        revision: 0,
    };
    for resize in [false, true] {
        let g = andthen_pin_gesture(d.activity(&view), start, false, resize, false);
        d.gesture.replace(Some(g));
        d.draw();
        for pressed in [true, false] {
            d.track_drag(&view, &body, start.point, pressed);
            assert_eq!(body.frame(), native);
            assert_eq!(pins::view(&d.owner).unwrap().frame, view.frame);
            assert!(tools_visible());
        }
    }

    let dispatch = |event| {
        cx.update(|cx| {
            overlay::probe_window(d.main)
                .unwrap()
                .update(cx, |_, w, cx| {
                    w.dispatch_event(event, cx);
                })
                .unwrap()
        });
    };
    let position = point(px(30.), px(35.));
    dispatch(PlatformInput::MouseDown(MouseDownEvent {
        position,
        button: MouseButton::Right,
        click_count: 1,
        ..Default::default()
    }));
    until(cx, "pin context menu", || {
        d.pane(Part::Menu).and_then(|p| p.screen_id()).is_some()
    })
    .await;
    let menu = d.pane(Part::Menu).unwrap().frame();
    assert!((menu.x - native.x - 30.).abs() <= 1.);
    assert!((menu.top() - native.top() + 35.).abs() <= 1.);
    d.perform("escape", "", "");

    let scroll = |delta| {
        dispatch(PlatformInput::Scroll(ScrollEvent {
            position,
            delta,
            ..Default::default()
        }))
    };
    scroll(ScrollDelta::Lines(point(0., 1.)));
    until(cx, "zoom around the mouse", || {
        body.frame().width > native.width
    })
    .await;
    let zoomed = pins::view(&d.owner).unwrap().frame;
    assert!((zoomed.x + 33. - native.x - 30.).abs() <= 1.);
    assert!((zoomed.top() - 38.5 - native.top() + 35.).abs() <= 1.);
    let app = DesktopWorkspace::application().unwrap();
    let prefs = app.preferences.get().unwrap();
    prefs.panel_edit("pin.wheel", "", "disabled", false);
    scroll(ScrollDelta::Lines(point(0., -1.)));
    prefs.panel_edit("pin.wheel", "", "opacity", false);
    scroll(ScrollDelta::Pixels(point(px(0.), px(-30.))));
    until(cx, "opacity wheel", || {
        pins::view(&d.owner).unwrap().opacity == 0.95
    })
    .await;
    assert_eq!(pins::view(&d.owner).unwrap().frame, zoomed);
    prefs.panel_edit("pin.wheel", "", "zoom", false);
}

pub(crate) async fn exercise(cx: &AsyncApp) {
    let _colors = picture::probe_colors();
    assert!(pins::restore_workspace());
    let before = displays().iter().map(|d| d.main).collect::<Vec<_>>();
    let mut png = std::io::Cursor::new(Vec::new());
    pixels(512, 256)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    use andthen_application::content::{
        Origin,
        access::{Intent, Policy},
    };
    let app = DesktopWorkspace::application().unwrap();
    let policy = Policy {
        authorized: true,
        same_library: true,
        current: true,
        ..Default::default()
    };
    let input = app
        .tasks
        .reader()
        .unwrap()
        .begin(Origin::Import, Intent::Preview, policy)
        .unwrap()
        .image(policy, png.into_inner().into(), None)
        .unwrap();
    let pin = app.pin_selection(input).unwrap();
    pin.mounted().await.unwrap();
    let d = displays()
        .into_iter()
        .find(|d| !before.contains(&d.main))
        .unwrap();
    let expanded = pins::view(&d.owner).unwrap().frame;
    until(cx, "image pin first frame", || {
        settled(cx, &d, false, expanded)
    })
    .await;
    gestures(cx, &d).await;
    let expanded = pins::view(&d.owner).unwrap().frame;
    let texture = || {
        cx.update(|cx| {
            let pin = overlay::probe_view::<crate::pin::Pin>(d.main, cx).unwrap();
            pin.read(cx).texture.clone().unwrap()
        })
    };
    let original = texture();
    let ready = |folded| {
        assert!(std::sync::Arc::ptr_eq(&original, &texture()));
        settled(cx, &d, folded, expanded)
    };
    for _ in 0..3 {
        overlay::send(d.main, "fold", "", "");
        until(cx, "image pin folded", || ready(true)).await;
        let icon = d.panel().unwrap().frame();
        assert!(icon.width < expanded.width && icon.height < expanded.height);

        // Drive the folded view's own Enter handler through GPUI.
        cx.update(|cx| {
            overlay::probe_window(d.main)
                .unwrap()
                .update(cx, |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse("enter").unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    )
                })
                .unwrap()
        });
        until(cx, "image pin expanded", || ready(false)).await;
        assert!(matches_size(
            d.panel().unwrap().frame(),
            expanded.width,
            expanded.height
        ));
        assert_eq!(pins::view(&d.owner).unwrap().frame, expanded);
    }
    for (action, w, h) in [("rotateRight", 256, 512), ("resetDirection", 512, 256)] {
        overlay::send(d.main, action, "", "");
        until(cx, "pin orientation and rendered texture", || {
            let state = pins::view(&d.owner).unwrap();
            if state.turning
                || state.image != Some(Point::new(w.into(), h.into()))
                || !settled(cx, &d, false, state.frame)
            {
                return false;
            }
            let size = texture().size(0);
            (size.width.0, size.height.0) == (w, h)
        })
        .await;
        let frame = d.panel().unwrap().frame();
        if w < h {
            assert!(matches_size(frame, expanded.height, expanded.width));
        } else {
            assert!(matches_size(frame, expanded.width, expanded.height));
        }
    }
    let windows = d.panels.borrow().keys().copied().collect::<Vec<_>>();
    overlay::send(d.main, "close", "", "");
    until(cx, "image pin and accessories closed", || {
        pins::view(&d.owner).is_none()
            && d.panels.borrow().is_empty()
            && windows
                .iter()
                .all(|&id| get(id).is_none() && overlay::probe_window(id).is_none())
    })
    .await;
}
