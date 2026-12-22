//! Place menus in a desktop with arbitrary gaps and mixed orientations.
//! Coordinates are display points, not backing-store pixels.
use crate::{Point, Rect};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Metrics {
    pub chrome: f64,
    pub row_height: f64,
}

pub fn andthen_input_fit(panel: Rect, area: Rect) -> Rect {
    let width = panel.width.min(area.width);
    let height = panel.height.min(area.height);
    Rect::new(
        panel.x.min(area.right() - width).max(area.x),
        panel.y.min(area.top() - height).max(area.y),
        width,
        height,
    )
}

pub fn visible_caret(caret: Rect, window: Option<Rect>, visible: &[Rect]) -> Option<Rect> {
    if ![caret.x, caret.y, caret.width, caret.height]
        .into_iter()
        .all(f64::is_finite)
        || caret.width < 0.
        || caret.height <= 0.
    {
        return None;
    }
    let mut best = None::<Rect>;
    for &frame in visible {
        let Some(area) = window.unwrap_or(frame).intersection(frame) else {
            continue;
        };
        let x = area.x.max(caret.x);
        let y = area.y.max(caret.y);
        let right = area.right().min(caret.right());
        let top = area.top().min(caret.top());
        if top <= y || right < x || (right == x && caret.width != 0.) {
            continue;
        }
        // Zero-width insertion points on an exclusive right edge still
        // belong to that display when there is no visible adjoining screen.
        let rect = Rect::new(
            if x == frame.right() { x - 0.5 } else { x },
            y,
            right - x,
            top - y,
        );
        if best
            .is_none_or(|b| b.right() < rect.right() || (b.right() == rect.right() && b.y > rect.y))
        {
            best = Some(rect)
        }
    }
    best
}

pub fn anchor(
    caret: Option<Rect>,
    window: Option<Rect>,
    mouse: Point,
    screens: &[Rect],
    visible: &[Rect],
) -> Rect {
    let pointer = Rect::new(mouse.x, mouse.y, 0., 0.);
    if let Some(r) = caret.and_then(|r| visible_caret(r, window, visible)) {
        return r;
    }
    let Some(window) = window else {
        return pointer;
    };
    let mut best = None::<(usize, Rect)>;
    for (i, &frame) in visible.iter().enumerate() {
        let Some(r) = frame.intersection(window) else {
            continue;
        };
        if r.contains(mouse) {
            return pointer;
        }
        if best.is_none_or(|(_, b)| b.width * b.height < r.width * r.height) {
            best = Some((i, r))
        }
    }
    if let Some((i, r)) = best
        && screens.get(i).is_some_and(|s| !s.contains(mouse))
    {
        return Rect::new(r.x + r.width * 0.5, r.y + r.height * 0.5, 0., 0.);
    }
    pointer
}

pub fn andthen_input_menu_height(height: f64, anchor: Rect, frame: Rect, metrics: Metrics) -> f64 {
    let space = (anchor.y - frame.y).max(frame.top() - anchor.top()) - 14.;
    let rows = ((space - metrics.chrome) / metrics.row_height).floor();
    height.min(metrics.chrome + rows.max(2.) * metrics.row_height)
}

pub fn andthen_input_side(width: f64, anchor: Rect, area: Rect, minimum: f64) -> f64 {
    let reserved = width.max(minimum);
    if anchor.right() + 8. + reserved <= area.right() {
        anchor.right() + 8.
    } else if anchor.x - 8. - reserved >= area.x {
        anchor.x - 8. - width
    } else {
        f64::NAN
    }
}

pub fn andthen_input_panel(
    width: f64,
    height: f64,
    anchor: Rect,
    frame: Rect,
    metrics: Metrics,
    centered: bool,
    prefer_more_room: bool,
) -> Rect {
    let area = Rect::new(
        frame.x + 6.,
        frame.y + 6.,
        frame.width - 12.,
        frame.height - 12.,
    );
    let lower = anchor.y - 8. - area.y;
    let upper = area.top() - anchor.top() - 8.;
    if centered && lower.max(upper) < height {
        let x = andthen_input_side(width, anchor, area, 0.);
        if x.is_finite() {
            return andthen_input_fit(
                Rect::new(x, anchor.y + (anchor.height - height) * 0.5, width, height),
                area,
            );
        }
    }
    let above = upper > lower && (prefer_more_room || lower < height);
    let height = if centered {
        height
    } else {
        andthen_input_menu_height(height, anchor, frame, metrics)
    };
    let x = anchor.right() - if centered { width * 0.5 } else { 0. };
    let y = if above {
        anchor.top() + 8.
    } else {
        anchor.y - 8. - height
    };
    andthen_input_fit(Rect::new(x, y, width, height), area)
}
