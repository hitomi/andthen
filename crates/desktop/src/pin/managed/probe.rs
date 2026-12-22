//! Exercise the real image pin in editor_interaction's private workspace.
use super::{Display, Rect, displays, get, overlay, picture, pins};
use crate::capture::host::interaction::until;
use gpui::{AsyncApp, KeyDownEvent, Keystroke, PlatformInput};

pub(super) fn pixels() -> image::RgbaImage {
    image::RgbaImage::from_pixel(512, 256, image::Rgba([41, 127, 196, 255]))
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
    if d.transition.get().is_some() {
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

pub(crate) async fn exercise(cx: &AsyncApp) {
    let _colors = picture::probe_colors();
    assert!(pins::restore_workspace());
    let before = displays().iter().map(|d| d.main).collect::<Vec<_>>();
    let mut png = std::io::Cursor::new(Vec::new());
    pixels()
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    assert!(pins::image(png.into_inner().into()));
    let d = displays()
        .into_iter()
        .find(|d| !before.contains(&d.main))
        .unwrap();
    let expanded = pins::view(&d.owner).unwrap().frame;
    until(cx, "image pin first frame", || {
        settled(cx, &d, false, expanded)
    })
    .await;
    overlay::send(d.main, "fold", "", "");
    until(cx, "image pin folded", || settled(cx, &d, true, expanded)).await;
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
    until(cx, "image pin expanded", || {
        settled(cx, &d, false, expanded)
    })
    .await;
    assert!(matches_size(
        d.panel().unwrap().frame(),
        expanded.width,
        expanded.height
    ));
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
