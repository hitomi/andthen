//! Replace a synthetic desktop through the normal crop worker and GPUI windows.
//! No screen recording device or system clipboard is used.
use super::{route::Target, screens};
use crate::capture::host::interaction::until;
use crate::capture::{
    freeze::{DESKTOP, Desktop, FrozenDesktop, Plane, crop_frame, replace_desktop, texture},
    stage,
};
use andthen_application::capture::scene::freeze::{Freeze, Mode};
use andthen_application::capture::scene::{
    Retake,
    route::{Event, HOVER, KEY},
};
use andthen_core::{Point, Rect, graphics::desktop::Raster};
use image::RgbaImage;
use std::{rc::Rc, sync::Arc};

fn synthetic(value: u8) -> Rc<FrozenDesktop> {
    let displays = crate::platform::freeze::screens();
    let mut rasters = Vec::new();
    let mut planes = Vec::new();
    for (_, display) in &displays {
        let [x, y, w, h] = display.frame;
        rasters.push(Raster {
            frame: Rect::new(x, y, w, h),
            scale: display.scale,
            width: 512.,
            height: 256.,
        });
        let plain = texture(RgbaImage::from_pixel(
            512,
            256,
            image::Rgba([value, value, value, 255]),
        ));
        planes.push(Plane {
            pinned: plain.clone(),
            plain,
            coverage: vec![],
        });
    }
    Rc::new(FrozenDesktop {
        displays,
        rasters,
        planes,
        excluded: vec![],
        windows: vec![],
    })
}

fn loupe(cx: &gpui::AsyncApp, expected: &str) -> Option<u64> {
    let id = super::STAGES.with_borrow(|stages| {
        stages.iter().find_map(|(&id, stage)| {
            if !matches!(stage.content, super::Content::Loupe(..)) {
                return None;
            }
            let panel = stage.window.as_ref()?;
            panel.screen_id()?;
            #[cfg(target_os = "macos")]
            assert!(!panel.has_shadow(), "transparent loupe casts an OS shadow");
            Some(id)
        })
    })?;
    cx.update(|cx| {
        let view = crate::overlay::probe_view::<crate::capture::Capture>(id, cx)?;
        let capture = view.read(cx);
        (capture.state.color == expected && capture.base.is_some()).then_some(id)
    })
}

// Send moves through the real toolbar hitboxes. Encoding both axes in the
// frozen pixels catches a stale sample as well as a wrong window origin.
async fn hover_strip(cx: &gpui::AsyncApp, target: &Target, raster: Raster) {
    use crate::{capture::host, overlay};
    use gpui::{MouseMoveEvent, PlatformInput, point, px};

    let bar = host::strip_window(target.palette).unwrap().frame();
    let selection = target.scene.read().selection();
    let picking = target.scene.read().picking();
    let mut lens = None;
    for (x, y) in [(22., 14.), (bar.width - 22., 30.)] {
        let cursor = Point::new(bar.x + x, bar.top() - y);
        let pixel = andthen_core::graphics::desktop::andthen_capture_pixel(
            raster,
            super::picker::cursor(cursor),
        );
        let color = format!("#{:02X}{:02X}00", pixel.x as u32 / 2, pixel.y as u32);
        until(cx, "sample the frozen pixels beneath the toolbar", || {
            cx.update(|cx| {
                overlay::probe_window(target.palette)
                    .unwrap()
                    .update(cx, |_, w, cx| {
                        w.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position: point(px(x as f32), px(y as f32)),
                                ..Default::default()
                            }),
                            cx,
                        )
                    })
                    .unwrap()
            });
            loupe(cx, &color).is_some()
        })
        .await;
        let id = loupe(cx, &color).unwrap();
        assert_eq!(*lens.get_or_insert(id), id);
        let frame = super::STAGES.with_borrow(|m| m[&id].frame);
        assert!(frame.x <= cursor.x && cursor.x < frame.right());
        assert!(frame.intersection(bar).is_none());
        assert_eq!(target.scene.read().selection(), selection);
        assert_eq!(target.scene.read().picking(), picking);
    }
}

pub(in crate::capture) async fn exercise_retake(cx: &gpui::AsyncApp) {
    let library = || {
        cx.update(|cx| {
            crate::shell::with_library(cx, |_, w, _| {
                crate::platform::pin_panel::Panel::for_tooltip(w)
            })
            .flatten()
        })
    };
    cx.update(|cx| {
        crate::shell::install(cx);
        crate::shell::show("library", true, cx);
    });
    until(cx, "main library before capture", || {
        library().is_some_and(|p| p.is_main() && p.has_shadow())
    })
    .await;
    let scene = crate::platform::freeze::scene().unwrap();
    let first = synthetic(48);
    let screen = first.rasters[0].frame;
    let point = Point::new(screen.x + screen.width / 2., screen.y + screen.height / 2.);
    let job = Freeze::begin(scene.clone(), Mode::Select, None, false, vec![]).unwrap();
    DESKTOP.replace(Some(first.clone()));
    job.receive(&Desktop(scene.clone()), Some(vec![]), point, false, None)
        .unwrap();
    let token = stage::picker_id(&scene).unwrap();
    let showing = |desktop: &FrozenDesktop| {
        cx.update(|cx| {
            crate::overlay::probe_view::<crate::capture::Capture>(token, cx).is_some_and(|v| {
                v.read(cx)
                    .base
                    .as_ref()
                    .is_some_and(|img| Arc::ptr_eq(img, &desktop.planes[0].plain))
            })
        })
    };
    until(cx, "initial desktop texture", || showing(&first)).await;
    let panels = || {
        screens::retake_panels(token)?
            .iter()
            .map(|p| p.screen_id())
            .collect::<Option<std::collections::HashSet<_>>>()
    };
    until(cx, "display and toolbar exclusions", || {
        panels().is_some_and(|ids| ids.len() == first.displays.len() + 1)
    })
    .await;
    let panel = screens::retake_panels(token).unwrap()[0].clone();
    let target = Target::resolve(panel.borrowed()).unwrap();
    let tab = Event {
        phase: KEY,
        code: b'\t',
        point,
        ..Default::default()
    };
    until(cx, "default cursor loupe", || {
        loupe(cx, "#303030").is_some()
    })
    .await;
    let initial = loupe(cx, "#303030").unwrap();
    let main = library().unwrap();
    assert!(
        main.is_main() && main.has_shadow(),
        "capture displaced the main window"
    );
    assert!(
        screens::retake_panels(token)
            .unwrap()
            .iter()
            .any(|p| p.is_key())
    );
    assert!(!scene.read().picking());
    let move_to = |point| {
        assert!(target.route(Event {
            phase: HOVER,
            point,
            ..Default::default()
        }));
        let frame = super::STAGES
            .with_borrow(|stages| {
                let stage = &stages[&initial];
                assert!(stage.pass_through());
                stage.window.as_ref().unwrap().clone()
            })
            .frame();
        assert!(screen.encloses(frame) && !frame.contains(point));
        frame
    };
    assert_ne!(
        move_to(point),
        move_to(Point::new(screen.x + 10., screen.y + 10.))
    );
    assert!(target.route(Event { code: b'C', ..tab }));
    until(cx, "switch color without moving", || {
        loupe(cx, "rgb(48, 48, 48)") == Some(initial)
    })
    .await;
    assert!(target.route(Event { code: b'Z', ..tab }));
    until(cx, "hide cursor loupe", || {
        crate::overlay::probe_window(initial).is_none()
    })
    .await;
    assert!(target.route(Event { code: b'I', ..tab }));
    until(cx, "manual picker while cursor loupe is off", || {
        scene.read().picking() && loupe(cx, "rgb(48, 48, 48)").is_some()
    })
    .await;
    let manual = loupe(cx, "rgb(48, 48, 48)").unwrap();
    assert!(target.route(Event { code: 27, ..tab }));
    until(cx, "return to disabled cursor loupe", || {
        !scene.read().picking() && crate::overlay::probe_window(manual).is_none()
    })
    .await;
    assert!(target.route(Event { code: b'Z', ..tab }));
    until(cx, "restore cursor loupe", || {
        loupe(cx, "rgb(48, 48, 48)").is_some()
    })
    .await;
    assert!(target.route(tab));
    assert!(scene.read().display_mode());
    assert_eq!(scene.read().focus(&first.rasters, false).target, screen);
    assert!(target.route(tab));
    assert!(!scene.read().display_mode());

    let frame = Rect::new(
        screen.x + screen.width / 4.,
        screen.y + screen.height / 4.,
        screen.width / 2.,
        screen.height / 2.,
    );
    let original = crop_frame(&first, frame, false, cx).await.unwrap();
    scene.change().select_region(frame, point, false);
    stage::apply(&scene, original);
    let before = scene.editor().unwrap();
    assert_eq!(before.base.get_pixel(0, 0)[0], 48);
    let selected = Target::resolve(panel.borrowed()).unwrap();
    assert!(selected.route(Event { code: b'C', ..tab }));
    until(cx, "selected area color format", || {
        loupe(cx, "hsl(0, 0%, 19%)").is_some()
    })
    .await;
    assert!(selected.route(Event { code: b'C', ..tab }));
    assert!(!scene.read().picking());
    crate::capture::host::interaction::exercise_templates(target.palette, cx).await;
    let gradient = texture(RgbaImage::from_fn(512, 256, |x, y| {
        image::Rgba([0, y as u8, (x / 2) as u8, 255])
    }));
    crate::raster::put(token, 0, gradient);
    crate::overlay::refresh(token);
    hover_strip(cx, &selected, first.rasters[0]).await;
    // Supply the finished crop texture directly. This probe has no device
    // host, so the normal background renderer and Vision aren't installed.
    assert_eq!(scene.toggle_picker(), Some(true));
    crate::raster::put(
        token,
        2,
        crate::capture::canvas::texture((*before.base).clone()),
    );
    assert!(super::picker::frame(token));
    stage::repaint(&scene);
    hover_strip(cx, &selected, first.rasters[0]).await;
    assert!(selected.route(Event { code: 27, ..tab }));
    until(cx, "back to crop", || !scene.read().picking()).await;
    println!("GPUI toolbar hover samples the frozen display in both loupe modes");
    let next = synthetic(100);
    let refresh = Retake::begin(&scene).unwrap();
    replace_desktop(scene.clone(), refresh, Some(next.clone()), cx).await;
    until(cx, "refreshed desktop texture", || showing(&next)).await;
    until(cx, "refreshed loupe color", || {
        loupe(cx, "#646464").is_some()
    })
    .await;
    assert!(
        main.is_main() && main.has_shadow(),
        "refresh displaced the main window"
    );
    let after = scene.editor().unwrap();
    assert_eq!(after.base.get_pixel(0, 0)[0], 100);
    assert!(before.art.same(&after.art));
    assert_eq!(scene.read().selection(), frame);

    let refresh = Retake::begin(&scene).unwrap();
    replace_desktop(scene.clone(), refresh, None, cx).await;
    assert!(!scene.read().refreshing() && showing(&next));
    assert!(Rc::ptr_eq(&scene.editor().unwrap(), &after));
    let lens = loupe(cx, "#646464").unwrap();
    stage::close(&scene);
    until(cx, "retired desktop", || {
        crate::overlay::probe_window(token).is_none()
            && crate::overlay::probe_window(lens).is_none()
    })
    .await;
    let main = library().unwrap();
    assert!(main.is_main() && main.has_shadow());
    cx.update(|cx| crate::shell::with_library(cx, |_, w, _| w.remove_window()).unwrap());
    println!("GPUI cursor loupe and color format passed");
    println!("GPUI shadowless loupe and main library shadow across capture and refresh passed");
}
