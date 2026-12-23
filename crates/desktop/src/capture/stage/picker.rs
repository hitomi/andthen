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
use gpui::{Hsla, RenderImage, rgb};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Format {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl Format {
    pub(super) fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    pub(super) fn label(self, color: u32) -> String {
        match self {
            Self::Hex => format!("#{color:06X}"),
            Self::Rgb => {
                let [_, r, g, b] = color.to_be_bytes();
                format!("rgb({r}, {g}, {b})")
            }
            Self::Hsl => {
                let c = Hsla::from(rgb(color));
                let hue = (c.h * 360.).round() as u32 % 360;
                format!("hsl({hue}, {:.0}%, {:.0}%)", c.s * 100., c.l * 100.)
            }
        }
    }
}

// Cursor coordinates include the top row. Bias exact device-pixel boundaries
// into the cell below/right, including fractional Windows desktop coordinates.
pub(super) fn cursor(p: Point) -> Point {
    Point::new(p.x + 1e-7, p.y - 1e-7)
}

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
    if let Some(token) = token.filter(|&token| token != 0) {
        finish(token, None)
    }
}

fn magnify(id: u64, frame: Rect, pixels: Vec<u32>) {
    let format = screens::format(id);
    let (token, moved, changed) = LENSES.with_borrow_mut(|lenses| {
        let lens = lenses.entry(id).or_default();
        STAGES.with_borrow_mut(|stages| {
            if let Some(s) = stages.get_mut(&lens.token) {
                let moved = s.frame != frame;
                let changed = !matches!(&s.content, Content::Loupe(old, mode)
                    if *old == pixels && *mode == format);
                if changed {
                    s.content = Content::Loupe(pixels, format);
                }
                s.frame = frame;
                (lens.token, moved, changed)
            } else {
                lens.token = overlay::reserve();
                let stage = Stage::new(frame, Content::Loupe(pixels, format), false);
                stages.insert(lens.token, stage);
                (lens.token, false, true)
            }
        })
    });
    if moved {
        present(token, false)
    }
    if changed && !refresh(token) {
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
    let picking = scene.read().picking();
    if !picking && (pressed || editor.is_some() || !screens::following(id)) {
        hide(id);
        return;
    }
    let prepared = LENSES.with_borrow(|m| m.get(&id)?.image.clone());
    // A desktop click before the annotated texture arrives must never read
    // through a mask into the frozen display. Store the original screen point.
    if picking && editor.is_none() && prepared.is_none() && canvas::current(&scene).is_some() {
        hide(id);
        if pressed {
            LENSES.with_borrow_mut(|m| m.entry(id).or_default().pending = Some(p));
        }
        return;
    }
    let p = if editor.is_some() {
        p
    } else {
        cursor(delayed.unwrap_or(p))
    };
    let mut layer = None;
    let ratio;
    let (image, pixel, bounds) = if let Some(window) = editor {
        ratio = window.dpi_ratio();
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
        let Some((surface, screen)) = screens::under(id, p) else {
            return missing(id, pressed);
        };
        let Some((base, marks, panel)) = STAGES.with_borrow(|m| {
            let s = m.get(&surface)?;
            let Content::Display {
                marks,
                scale,
                selection,
            } = &s.content
            else {
                return None;
            };
            let align =
                |r| andthen_core::graphics::desktop::andthen_capture_align(screen, *scale, r);
            let marks = marks
                .as_ref()
                .map(|(area, texture)| (align(*area), texture.clone(), align(selection.target)));
            Some((s.base.upgrade(), marks, s.window.clone()?))
        }) else {
            return missing(id, pressed);
        };
        ratio = panel.dpi_ratio();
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
            // The picker export only covers the crop. While hovering outside
            // it (including on the strip), keep the frozen desktop visible
            // and composite the edited pixels that reach into the lens.
            if !pressed && !live.historical() && !live.selection().contains(p) {
                let Some(base) = base else { return hide(id) };
                layer = Some((area, image, live.selection()));
                (base, screen)
            } else {
                (image, area)
            }
        } else {
            let Some(image) = base else {
                return missing(id, pressed);
            };
            if !picking {
                if let Some((frame, texture, clip)) = marks {
                    let Some(texture) = texture.upgrade() else {
                        return hide(id);
                    };
                    layer = Some((frame, texture, clip));
                } else if scene.read().selection().intersection(screen).is_some()
                    && canvas::current(&scene).is_some_and(|c| c.art.annotated())
                {
                    // A replacement selection has not painted its masks yet.
                    return hide(id);
                }
            }
            (image, screen)
        };
        let pixel = andthen_capture_pixel(grid(&image, area), p);
        (image, pixel, Some(screen))
    };
    let Some(rgb) = sample(&image, pixel) else {
        return missing(id, pressed);
    };
    if pressed {
        commit(palette, &scene, screens::format(id).label(rgb));
    } else if let Some(screen) = bounds {
        let frame = andthen_capture_loupe(
            p,
            screen,
            host::frame(palette).unwrap_or_default(),
            Point::new(190. * ratio, 175. * ratio),
        );
        if frame.width <= 0. {
            return hide(id);
        }
        let mut pixels = tile(&image, pixel);
        if let Some((area, texture, clip)) = layer {
            overlay_marks(
                &mut pixels,
                grid(&image, screen),
                pixel,
                &texture,
                area,
                clip,
            );
        }
        magnify(id, frame, pixels);
    } else {
        hide(id)
    }
}

fn grid(image: &RenderImage, frame: Rect) -> Raster {
    let size = image.size(0);
    Raster {
        frame,
        scale: 1.,
        width: size.width.0.into(),
        height: size.height.0.into(),
    }
}

// A first stroke may be a transparent sub-tile. Committed artwork is the
// full composite. Match the screen's selection clip in both cases.
fn overlay_marks(
    pixels: &mut [u32],
    base: Raster,
    center: Point,
    layer: &RenderImage,
    area: Rect,
    selection: Rect,
) {
    let marks = grid(layer, area);
    let dx = base.frame.width / base.width;
    let dy = base.frame.height / base.height;
    for (i, color) in pixels.iter_mut().enumerate() {
        let point = Point::new(
            base.frame.x + (center.x + (i % 11) as f64 - 4.5) * dx,
            base.frame.top() - (center.y + (i / 11) as f64 - 4.5) * dy,
        );
        if !base.frame.contains(point) || !selection.contains(point) {
            continue;
        }
        if let Some([b, g, r, a]) = bgra(layer, andthen_capture_pixel(marks, point)) {
            let blend = |src: u8, dst: u8| {
                let a = u16::from(a);
                ((u16::from(src) * a + u16::from(dst) * (255 - a) + 127) / 255) as u8
            };
            let [_, red, green, blue] = color.to_be_bytes();
            *color = u32::from_be_bytes([0, blend(r, red), blend(g, green), blend(b, blue)]);
        }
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
    let [b, g, r, a] = bgra(image, p)?;
    (a != 0).then(|| u32::from_be_bytes([0, r, g, b]))
}

fn bgra(image: &RenderImage, p: Point) -> Option<[u8; 4]> {
    let size = image.size(0);
    if !(0. ..size.width.0 as f64).contains(&p.x) || !(0. ..size.height.0 as f64).contains(&p.y) {
        return None;
    }
    let offset = (p.y as usize * usize::from(size.width) + p.x as usize) * 4;
    image.as_bytes(0)?.get(offset..offset + 4)?.try_into().ok()
}

fn commit(palette: u64, scene: &Lease, text: String) {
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
    fn cursor_follows_top_down_rows_and_respects_the_edge_of_each_display() {
        let area = Rect::new(-200., -100., 1.6, 1.6);
        let grid = grid(&texture(), area);
        let pixel = |x, y| andthen_capture_pixel(grid, cursor(Point::new(x, y)));
        assert_eq!(pixel(-200., -98.4), Point::new(0., 0.));
        assert_eq!(pixel(-199.2, -99.2), Point::new(1., 1.));
        assert_eq!(pixel(-198.4, -99.2), Point::new(-1., -1.));
        assert_eq!(pixel(-200., -100.), Point::new(-1., -1.));
    }

    #[test]
    fn lens_includes_composited_marks_and_clips_them_to_the_selection() {
        let base = Raster {
            frame: Rect::new(-2., -1., 4., 2.),
            width: 8.,
            height: 4.,
            scale: 2.,
        };
        let mut cells = vec![0xffffff; 121];
        overlay_marks(
            &mut cells,
            base,
            Point::new(2., 1.),
            &texture(),
            Rect::new(-1., -0.5, 1., 1.),
            Rect::new(-1., -0.5, 0.5, 1.),
        );
        assert_eq!(cells[60], 0x9098a1); // 50% straight-alpha BGRA over white
        assert_eq!(cells[71], 0xff0000);
        assert_eq!(cells[72], 0xffffff);
        assert_eq!(cells[59], 0xffffff);
    }

    #[test]
    fn color_format_cycles_from_hex_through_rgb_and_hsl() {
        let first = Format::default();
        assert_eq!(first.label(0x00ff00), "#00FF00");
        assert_eq!(first.next().label(0x00ff00), "rgb(0, 255, 0)");
        assert_eq!(first.next().next().label(0x00ff00), "hsl(120, 100%, 50%)");
        assert_eq!(first.next().next().next().label(0x00ff00), "#00FF00");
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
