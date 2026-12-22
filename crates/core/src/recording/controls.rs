//! Placement of controls around the active capture.
use crate::{Point, Rect, input::placement::andthen_input_fit as fit};

pub fn andthen_recording_outline(b: Rect, screen: Rect) -> Rect {
    Rect::new(b.x - 3., b.y - 3., b.width + 6., b.height + 6.)
        .intersection(screen)
        .unwrap_or_default()
}

pub fn andthen_recording_toolbar(size: Point, b: Rect, area: Rect) -> Rect {
    let pad = 10.;
    let x = b.x + (b.width - size.x) / 2.;
    let y = b.y + (b.height - size.y) / 2.;
    let avoid = Rect::new(b.x - 5., b.y - 5., b.width + 10., b.height + 10.);
    let place = |x, y| fit(Rect::new(x, y, size.x, size.y), area);
    [
        (x, b.y - pad - size.y),
        (x, b.top() + pad),
        (b.right() + pad, y),
        (b.x - pad - size.x, y),
    ]
    .into_iter()
    .map(|(x, y)| place(x, y))
    .find(|r| r.intersection(avoid).is_none())
    .unwrap_or_else(|| place(x, area.y + pad))
}

pub fn bar_size(available: f64, window: bool, recording: bool) -> Point {
    if recording {
        return Point::new(available.min(318.), 44.);
    }
    let full = if window { 612. } else { 506. };
    if available < full {
        Point::new(available.min(336.), 80.)
    } else {
        Point::new(full, 44.)
    }
}
