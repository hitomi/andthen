//! Color inspection reads the same unpremultiplied sRGB pixels as the GPUI
//! stage. The editor supplies one full-size export instead of sampling its
//! zoomed preview. No pointer motion needs a native crop or a bitmap copy.
use super::{Action, Content, STAGES, Stage, finish, overlay, present, refresh, screens, windows};
use crate::{
    capture::{canvas, host},
    library::label,
    platform::pin_panel,
    raster,
};
use andthen_application::{capture::scene::Lease, markup::viewport, workspace::DesktopWorkspace};
use andthen_core::{
    Point, Rect,
    graphics::{
        desktop::{Raster, andthen_capture_pixel},
        selection::andthen_capture_loupe,
    },
};
use gpui::RenderImage;
use std::{cell::RefCell, collections::HashMap, sync::Arc};

#[derive(Default)]
struct Lens {
    token: u64,
    image: Option<Arc<RenderImage>>,
    pending: Option<Point>,
}
thread_local! {
    static LENSES:RefCell<HashMap<u64,Lens>> = RefCell::default();
}

pub(in crate::capture) fn end(id: u64) {
    if let Some(lens) = LENSES.with_borrow_mut(|m| m.remove(&id)) {
        finish(lens.token, None);
    }
}

pub(in crate::capture) fn hide(id: u64) {
    let token = LENSES.with_borrow_mut(|m| m.get_mut(&id).map(|v| std::mem::take(&mut v.token)));
    if let Some(token) = token {
        finish(token, None)
    }
}

fn magnify(id: u64, frame: Rect, pixels: Vec<u32>) {
    let next = LENSES.with_borrow_mut(|lenses| {
        let lens = lenses.get_mut(&id)?;
        let mut fresh = false;
        STAGES.with_borrow_mut(|stages| {
            if let Some(s) = stages.get_mut(&lens.token) {
                s.content = Content::Loupe(pixels);
                s.frame = frame;
            } else {
                fresh = true;
                lens.token = overlay::reserve();
                stages.insert(lens.token, Stage::new(frame, Content::Loupe(pixels), false));
            }
        });
        Some((lens.token, fresh))
    });
    let Some((token, fresh)) = next else { return };
    if !fresh {
        present(token, false)
    }
    if !refresh(token) {
        finish(token, None)
    }
}

fn owner(id: u64) -> Option<(u64, Lease, Option<crate::platform::pin_panel::Panel>)> {
    if let Some((palette, scene)) = screens::picker(id) {
        Some((palette, scene, None))
    } else {
        let (scene, window) = host::picker_editor(id)?;
        Some((id, scene, Some(window)))
    }
}

pub(in crate::capture) fn frame(id: u64) -> bool {
    let Some(image) = raster::take(id, 2) else {
        return false;
    };
    // A delayed render must not reopen a retired editor or keep its
    // full-size pixels alive after the picker has been cancelled.
    if !owner(id).is_some_and(|(_, scene, _)| scene.read().picking()) {
        return true;
    }
    let pending = LENSES.with_borrow_mut(|m| {
        let lens = m.entry(id).or_default();
        lens.image = Some(image);
        lens.pending.take()
    });
    if let Some(pixel) = pending {
        inspect(id, pin_panel::mouse(), true, Some(pixel));
        return true;
    }
    track(id, pin_panel::mouse(), false);
    true
}

pub(in crate::capture) fn track(id: u64, p: Point, pressed: bool) {
    inspect(id, p, pressed, None);
}
fn feedback(message: String) {
    overlay::defer_stage(Action::Feedback(message))
}
fn missing(id: u64, pressed: bool) {
    hide(id);
    if pressed {
        feedback(
            label(
                "该位置没有可采样的像素。",
                "There is no pixel to sample here.",
            )
            .into(),
        );
    }
}

fn inspect(id: u64, p: Point, pressed: bool, delayed: Option<Point>) {
    let Some((palette, scene, editor)) = owner(id) else {
        return;
    };
    if !scene.read().picking() {
        return;
    }
    let prepared = LENSES.with_borrow_mut(|m| m.entry(id).or_default().image.clone());
    // A desktop click before the annotated texture arrives must never read
    // through a mask into the frozen display. Store the original screen point.
    if editor.is_none() && prepared.is_none() && canvas::current(&scene).is_some() {
        if pressed {
            LENSES.with_borrow_mut(|m| m.entry(id).or_default().pending = Some(p));
        }
        return;
    }
    let (image, pixel, bounds) = if let Some(window) = editor {
        let origin = window.screen_rect(Rect::default());
        let pixel = delayed
            .unwrap_or_else(|| viewport::sample(id, Point::new(p.x - origin.x, p.y - origin.y)));
        if pixel.x < 0. || pixel.y < 0. {
            return missing(id, pressed);
        }
        let Some(image) = prepared else {
            // A click during the decorative background pass applies to the
            // exact output pixel picked then, even if the window moves.
            if pressed {
                LENSES.with_borrow_mut(|m| m.entry(id).or_default().pending = Some(pixel));
            }
            return;
        };
        (
            image,
            pixel,
            windows::displays()
                .into_iter()
                .find(|(b, _)| b.contains(p))
                .map(|s| s.0),
        )
    } else {
        let p = delayed.unwrap_or(p);
        let Some((surface, screen)) = screens::under(id, p) else {
            return missing(id, pressed);
        };
        let (image, area) = if let Some(image) = prepared {
            let live = scene.read();
            let size = image.size(0);
            let area = if live.historical() {
                live.selection()
            } else {
                andthen_core::graphics::desktop::canvas_at(
                    live.rasters(),
                    live.selection(),
                    Point::new(size.width.0.into(), size.height.0.into()),
                    p,
                )
                .0
            };
            (image, area)
        } else {
            let Some(image) = STAGES.with_borrow(|m| m.get(&surface)?.base.upgrade()) else {
                return missing(id, pressed);
            };
            (image, screen)
        };
        let size = image.size(0);
        let pixel = andthen_capture_pixel(
            Raster {
                frame: area,
                scale: 1.,
                width: size.width.0 as f64,
                height: size.height.0 as f64,
            },
            p,
        );
        (image, pixel, Some(screen))
    };
    let Some(rgb) = sample(&image, pixel) else {
        return missing(id, pressed);
    };
    if pressed {
        commit(palette, &scene, rgb);
    } else if let Some(screen) = bounds {
        let frame = andthen_capture_loupe(
            p,
            screen,
            host::frame(palette).unwrap_or_default(),
            Point::new(131., 175.),
        );
        if frame.width <= 0. {
            return hide(id);
        }
        magnify(id, frame, tile(&image, pixel));
    } else {
        hide(id)
    }
}

fn tile(image: &RenderImage, center: Point) -> Vec<u32> {
    (0..121)
        .map(|index| {
            let dx = f64::from(index % 11 - 5);
            let dy = f64::from(index / 11 - 5);
            sample(image, Point::new(center.x + dx, center.y + dy)).unwrap_or_default()
        })
        .collect()
}

fn sample(image: &RenderImage, p: Point) -> Option<u32> {
    let size = image.size(0);
    if !(0. ..size.width.0 as f64).contains(&p.x) || !(0. ..size.height.0 as f64).contains(&p.y) {
        return None;
    }
    let offset = (p.y as usize * usize::from(size.width) + p.x as usize) * 4;
    let [b, g, r, a] = image
        .as_bytes(0)?
        .get(offset..offset + 4)?
        .try_into()
        .ok()?;
    (a != 0).then(|| u32::from_be_bytes([0, r, g, b]))
}

fn commit(palette: u64, scene: &Lease, color: u32) {
    let text = format!("#{color:06X}");
    let intent = scene.read().edit().map(|edit| edit.read_intent());
    use andthen_application::delivery::Outcome;
    let outcome = DesktopWorkspace::application().map(|app| {
        #[cfg(windows)]
        use crate::platform::capture::publish_text;
        #[cfg(target_os = "macos")]
        use crate::platform::publish_text;
        app.copy_temporary(&text, publish_text).outcome()
    });
    if outcome == Some(Outcome::Unknown) {
        feedback(format!(
            "{}{}",
            label("复制结果未知，颜色为 ", "Copy outcome unknown. Color is "),
            text
        ));
    } else if outcome == Some(Outcome::Confirmed) {
        if let Some(intent) = intent {
            intent.copied()
        }
        let selected = scene.read().selection().width > 0.;
        if scene.read().picking() {
            host::picked(palette, selected)
        }
        feedback(format!("{}{}", label("已复制 ", "Copied "), text));
    } else {
        feedback(format!(
            "{}{}",
            label(
                "未能写入剪贴板。颜色为 ",
                "Could not copy the color. Color: "
            ),
            text
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texture() -> Arc<RenderImage> {
        // Same straight-alpha BGRA order as raster::take.
        let image = image::RgbaImage::from_raw(
            2,
            2,
            vec![
                0x43, 0x32, 0x21, 0x80, 255, 0, 0, 0, 0, 0, 255, 255, 0, 255, 0, 255,
            ],
        )
        .unwrap();
        Arc::new(RenderImage::new([image::Frame::new(image)]))
    }

    #[test]
    fn lens_center_matches_copy_on_negative_origin_and_does_not_wrap_row_edges() {
        let image = texture();
        let raster = Raster {
            frame: Rect::new(-5., -7., 1., 1.),
            scale: 2.,
            width: 2.,
            height: 2.,
        };
        let p = andthen_capture_pixel(raster, Point::new(-5., -6.5));
        let view = tile(&image, p);
        assert_eq!(view[60], 0x213243);
        assert_eq!(sample(&image, p), Some(view[60]));
        assert_eq!(view[59], 0);
        assert_eq!(view[71], 0xff0000);
        assert_eq!(view[72], 0x00ff00);
        assert_eq!(sample(&image, Point::new(1., 0.)), None);
        assert_eq!(sample(&image, Point::new(-0.1, 1.)), None);
    }

    #[test]
    fn closed_editor_drops_late_full_resolution_sample() {
        let image = texture();
        let id = 17;
        raster::put(id, 2, image.clone());
        assert!(frame(id));
        assert_eq!(Arc::strong_count(&image), 1);
        assert!(LENSES.with_borrow(|m| !m.contains_key(&id)));
    }
}
