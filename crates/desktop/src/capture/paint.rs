//! GPUI uses one full-resolution source for hit testing, drag previews,
//! recognition and export. Platform fonts only draw shaped text runs.

use andthen_application::markup::{Artwork, portable::Snapshot, viewport};

use andthen_core::{Point, Rect};

use image::RgbaImage;

#[cfg(target_os = "macos")]
pub(crate) use crate::platform::library::metrics::{measure, stamp};

#[cfg(windows)]
pub(crate) use crate::platform::capture::stamp::{measure, paint as stamp};

pub(crate) fn blank(base: &RgbaImage) -> Option<Artwork> {
    Artwork::restore(
        Point::new(base.width().into(), base.height().into()),
        None,
        measure,
    )
}

/// A simple first stroke can be painted into a small transparent tile. Once
/// there are committed layers, the desktop background lacks those layers and
/// must receive the entire current selection, in the original paint order.
pub(crate) fn tile(
    art: &Artwork,
    base: std::sync::Arc<RgbaImage>,
) -> Option<impl FnOnce() -> Option<(RgbaImage, Rect)> + Send + 'static + use<>> {
    let draft = (!art.annotated()).then(|| art.preview_tile()).flatten();
    let (plan, tile) = match draft {
        Some((plan, bounds)) => (plan, Some(bounds)),
        None => (art.snapshot(true, false)?, None),
    };
    Some(move || {
        if let Some(bounds) = tile {
            return Some((plan.paint_tile(stamp)?, bounds));
        }
        let mut image = (*base).clone();
        if !plan.paint(&mut image, stamp) {
            return None;
        }
        let rect = Rect::new(0., 0., image.width().into(), image.height().into());
        Some((image, rect))
    })
}

/// A successful layout with no pixels reuses the existing GPU texture.
pub(crate) fn viewport(
    art: &Artwork,
    id: u64,
    size: Point,
    backing: f64,
    generation: u64,
    pin: bool,
) -> Option<Option<(Snapshot, u64)>> {
    let ticket = viewport::prepare(art, id, size, backing, generation, pin)?;
    if ticket == 0 {
        return Some(None);
    }
    let plan = art.snapshot(true, viewport::cropping(id))?;
    Some(Some((plan, ticket)))
}
