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
    route::{Event, KEY},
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

pub(in crate::capture) async fn exercise_retake(cx: &gpui::AsyncApp) {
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
    crate::capture::host::interaction::exercise_templates(target.palette, cx).await;
    let next = synthetic(100);
    let refresh = Retake::begin(&scene).unwrap();
    replace_desktop(scene.clone(), refresh, Some(next.clone()), cx).await;
    until(cx, "refreshed desktop texture", || showing(&next)).await;
    let after = scene.editor().unwrap();
    assert_eq!(after.base.get_pixel(0, 0)[0], 100);
    assert!(before.art.same(&after.art));
    assert_eq!(scene.read().selection(), frame);

    let refresh = Retake::begin(&scene).unwrap();
    replace_desktop(scene.clone(), refresh, None, cx).await;
    assert!(!scene.read().refreshing() && showing(&next));
    assert!(Rc::ptr_eq(&scene.editor().unwrap(), &after));
    stage::close(&scene);
    until(cx, "retired desktop", || {
        crate::overlay::probe_window(token).is_none()
    })
    .await;
}
