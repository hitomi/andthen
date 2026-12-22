//! GDI delivers a clean image and optional disjoint pin regions.
//! Each texture owns its tightly packed top-down sRGB bytes.
use super::super::pin_visibility::{self, Scope};
use super::{Deadline, Screen, windows};
use crate::capture::freeze::{FrozenDesktop, Plane, texture};
use crate::library::label;
use andthen_core::{Rect as R, graphics::desktop::Raster};
use gpui::AsyncApp;
use image::RgbaImage;
pub(super) struct Patch {
    x: u32,
    y: u32,
    pixels: RgbaImage,
}

fn swap(scene: &mut RgbaImage, patches: &mut [Patch]) {
    let stride = scene.width() as usize * 4;
    let bytes: &mut [u8] = scene;
    for patch in patches {
        let length = patch.pixels.width() as usize * 4;
        let mut start = patch.y as usize * stride + patch.x as usize * 4;
        for row in patch.pixels.chunks_exact_mut(length) {
            bytes[start..start + length].swap_with_slice(row);
            start += stride;
        }
    }
}

/// Partition overlapping pins into disjoint native scan bands. The sum of
/// patch sizes cannot exceed a display even with a large stack of pins.
fn bands(areas: &[R]) -> Vec<R> {
    let mut xs = areas
        .iter()
        .flat_map(|a| [a.x, a.right()])
        .collect::<Vec<_>>();
    xs.sort_unstable_by(f64::total_cmp);
    xs.dedup();
    let mut result: Vec<R> = Vec::new();
    for pair in xs.windows(2) {
        let mut ys = areas
            .iter()
            .filter(|a| a.x <= pair[0] && pair[1] <= a.right())
            .map(|a| (a.y, a.top()))
            .collect::<Vec<_>>();
        ys.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        for (bottom, top) in ys {
            if let Some(prev) = result.last_mut()
                && prev.x == pair[0]
                && prev.top() >= bottom
            {
                prev.height = prev.top().max(top) - prev.y;
            } else {
                result.push(R::new(pair[0], bottom, pair[1] - pair[0], top - bottom))
            }
        }
    }
    result
}

fn patches(screen: Screen, visible: &[R], deadline: Deadline) -> Result<Vec<Patch>, &'static str> {
    bands(visible)
        .into_iter()
        .map(|area| {
            let rect = Screen {
                x: area.x as _,
                y: (-area.top()) as _,
                width: area.width as _,
                height: area.height as _,
                ..screen
            };
            Ok(Patch {
                x: (rect.x - screen.x) as _,
                y: (rect.y - screen.y) as _,
                pixels: rect.pixels(deadline)?,
            })
        })
        .collect()
}

pub(super) async fn acquire(
    cx: &AsyncApp,
    deadline: Deadline,
) -> Result<FrozenDesktop, &'static str> {
    deadline.check()?;
    let unavailable = label("无法截取屏幕。", "Could not capture this display.");
    let monitors = windows::monitors();
    if monitors.is_empty() {
        return Err(unavailable);
    }
    let displays = super::inventory(&monitors);
    let windows = windows::current(0.);
    let screens: Vec<_> = monitors.iter().map(|m| m.screen).collect();
    deadline.check()?;
    let clean = Scope::acquire(false)?;
    let mut bases = cx
        .background_executor()
        .spawn(async move {
            screens
                .into_iter()
                .map(|screen| screen.pixels(deadline))
                .collect::<Result<Vec<_>, _>>()
        })
        .await?;
    drop(clean);
    let covered: Vec<_> = monitors
        .iter()
        .map(|m| (m.screen, pin_visibility::coverage(m.screen.bounds())))
        .collect();
    let visible = covered.iter().any(|(_, areas)| !areas.is_empty());
    let include = if visible {
        deadline.check()?;
        Some(Scope::acquire(true)?)
    } else {
        None
    };
    let pins = cx
        .background_executor()
        .spawn(async move {
            covered
                .into_iter()
                .map(|(s, areas)| patches(s, &areas, deadline))
                .collect::<Result<Vec<_>, _>>()
        })
        .await?;
    drop(include);
    let (rasters, planes) = cx
        .background_executor()
        .spawn(async move {
            bases
                .drain(..)
                .zip(monitors)
                .zip(pins)
                .map(|((mut base, m), mut parts)| {
                    let [x, y, w, h] = m.display.frame;
                    let raster = Raster {
                        frame: R::new(x, y, w, h),
                        width: base.width().into(),
                        height: base.height().into(),
                        scale: m.display.scale,
                    };
                    let coverage = parts
                        .iter()
                        .map(|p| {
                            R::new(
                                p.x.into(),
                                raster.height - f64::from(p.y + p.pixels.height()),
                                p.pixels.width().into(),
                                p.pixels.height().into(),
                            )
                        })
                        .collect();
                    let convert = |mut img: RgbaImage| {
                        for p in img.pixels_mut() {
                            p.0.swap(0, 2);
                        }
                        texture(img)
                    };
                    let (plain, pinned) = if parts.is_empty() {
                        let frame = convert(base);
                        (frame.clone(), frame)
                    } else {
                        let plain = convert(base.clone());
                        swap(&mut base, &mut parts);
                        (plain, convert(base))
                    };
                    (
                        raster,
                        Plane {
                            plain,
                            pinned,
                            coverage,
                        },
                    )
                })
                .unzip()
        })
        .await;
    if displays != super::screens() {
        return Err(unavailable);
    }
    Ok(FrozenDesktop {
        displays,
        windows,
        rasters,
        planes,
    })
}

#[cfg(test)]
mod tests {
    use super::{Patch, R, RgbaImage, bands, swap};
    #[test]
    fn overlapping_pins_do_not_double_toggle_or_overwrite_uncovered_pixels() {
        let regions = bands(&[R::new(0., 1., 3., 2.), R::new(2., 0., 2., 2.)]);
        let mut parts = regions
            .iter()
            .map(|r| Patch {
                x: r.x as _,
                y: r.y as _,
                pixels: RgbaImage::from_pixel(r.width as _, r.height as _, image::Rgba([9; 4])),
            })
            .collect::<Vec<_>>();
        let mut screen = RgbaImage::new(5, 3);
        let original = screen.clone();
        swap(&mut screen, &mut parts);
        assert_eq!(screen.pixels().filter(|p| p.0[0] == 9).count(), 9);
        assert_eq!(screen.get_pixel(4, 1).0, [0; 4]);
        swap(&mut screen, &mut parts);
        assert_eq!(original, screen);
    }
}
