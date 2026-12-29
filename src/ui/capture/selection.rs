use super::screen::{self, Screen};
use crate::ui::theme::{self, Typography, overlay};
use gpui::{ResizeEdge::*, prelude::*, *};
use gpui_component::ActiveTheme;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

pub(super) const HANDLE: Pixels = px(7.);

pub(super) fn handles(r: Rect) -> [(ResizeEdge, Pos); 8] {
    let c = r.center();
    [
        (TopLeft, r.origin),
        (TopRight, r.top_right()),
        (BottomLeft, r.bottom_left()),
        (BottomRight, r.bottom_right()),
        (Left, point(r.left(), c.y)),
        (Right, point(r.right(), c.y)),
        (Top, point(c.x, r.top())),
        (Bottom, point(c.x, r.bottom())),
    ]
}

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Draw(Pos),
    Move(Rect, Pos),
    Resize(Rect, Pos, ResizeEdge),
}

impl Drag {
    pub fn begin(r: Rect, p: Pos, ui_scale: f32) -> Self {
        let inside = r.contains(&p);
        // Keep the centre of a small selection available for moving.
        let mut radius = HANDLE * ui_scale;
        if inside {
            radius = radius.min(r.size.width.min(r.size.height) / 4.);
        }
        let nearest = handles(r)
            .into_iter()
            .map(|(edge, handle)| (edge, (handle - p).magnitude()))
            .filter(|(_, d)| *d <= f64::from(radius))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((edge, _)) = nearest {
            Self::Resize(r, p, edge)
        } else if inside {
            Self::Move(r, p)
        } else {
            Self::Draw(p)
        }
    }

    pub fn cursor(self, dragging: bool) -> CursorStyle {
        match self {
            Self::Draw(_) => CursorStyle::Crosshair,
            Self::Move(..) if dragging => CursorStyle::ClosedHand,
            Self::Move(..) => CursorStyle::OpenHand,
            Self::Resize(_, _, edge) => resize_cursor(edge),
        }
    }

    pub fn update<T>(self, p: Pos, screens: &[Screen<T>]) -> Option<Rect> {
        let bounds = screen::bounds(screens);
        let snap = |p: Pos| {
            let p = p.clamp(&bounds.origin, &bounds.bottom_right());
            let scale = screen::at(screens, p).map_or(1., |s| s.density);
            p.map(|v| (v * scale).round() / scale)
        };
        let (a, b) = match self {
            Self::Draw(start) => (start, p),
            Self::Move(r, start) => {
                return Some(moved(r, snap(p) - snap(start), bounds));
            }
            Self::Resize(r, start, edge) => {
                // Apply the delta to the original edge, preserving the grab offset.
                let delta = p - start;
                let mut a = r.origin;
                let mut b = r.bottom_right();
                match edge {
                    TopLeft | Left | BottomLeft => a.x += delta.x,
                    TopRight | Right | BottomRight => b.x += delta.x,
                    _ => {}
                }
                match edge {
                    TopLeft | Top | TopRight => a.y += delta.y,
                    BottomLeft | Bottom | BottomRight => b.y += delta.y,
                    _ => {}
                }
                (a, b)
            }
        };
        let (a, b) = (snap(a), snap(b));
        let rect = Rect::from_corners(a.min(&b), a.max(&b));
        if a.x != b.x && a.y != b.y {
            Some(rect)
        } else if let Self::Resize(original, ..) = self {
            Some(original)
        } else {
            None
        }
    }
}

pub fn moved(r: Rect, delta: Pos, bounds: Rect) -> Rect {
    let limit = bounds.bottom_right() - point(r.size.width, r.size.height);
    Rect::new(
        (r.origin + delta).clamp(&bounds.origin, &limit.max(&bounds.origin)),
        r.size,
    )
}

pub(super) fn resize_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        Left | Right => CursorStyle::ResizeLeftRight,
        Top | Bottom => CursorStyle::ResizeUpDown,
        TopLeft | BottomRight => CursorStyle::ResizeUpLeftDownRight,
        TopRight | BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

pub(super) fn resize_handles(rect: Rect) -> impl Iterator<Item = (ResizeEdge, Div)> {
    let radius = HANDLE.min(rect.size.width.min(rect.size.height) / 4.);
    handles(rect).into_iter().map(move |(edge, p)| {
        let grip = div()
            .absolute()
            .left(p.x - radius)
            .top(p.y - radius)
            .size(radius * 2.)
            .occlude()
            .cursor(resize_cursor(edge));
        (edge, grip)
    })
}

pub fn controls(
    r: Rect,
    dimensions: Option<String>,
    size: Size<Pixels>,
    hide_handles: bool,
    toolbar: Option<Rect>,
    cx: &App,
) -> Div {
    let mut layer = div().absolute().size_full();
    if !hide_handles {
        let dot = HANDLE.min(r.size.width.min(r.size.height) / 3.);
        for (_, p) in handles(r) {
            layer = layer.child(
                div()
                    .absolute()
                    .left(p.x - dot / 2.)
                    .top(p.y - dot / 2.)
                    .size(dot)
                    .rounded_full()
                    .bg(overlay::FOREGROUND)
                    .shadow_sm(),
            );
        }
    }
    let Some(dimensions) = dimensions else {
        return layer;
    };
    let space = cx.theme().spacing_tokens();
    let gap = space.sm;
    let inset = space.xs + space.xxs;
    let (font_size, line_height) = theme::CAPTION.metrics();
    let height = line_height + gap + space.xxs;
    let width = font_size * (dimensions.len() as f32 * 0.58) + space.lg + inset;
    let left = r.left().min(size.width - width - inset).max(px(0.));
    let top = [
        r.top() - height - gap,
        r.bottom() + gap,
        r.top() + gap,
        r.bottom() - height - gap,
    ]
    .into_iter()
    .find(|&y| {
        y >= space.xs
            && y + height + space.xs <= size.height
            && toolbar.is_none_or(|bar| {
                !bar.intersects(&Rect::new(point(left, y), gpui::size(width, height)))
            })
    })
    .unwrap_or(inset);
    layer.child(
        div()
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .rounded(cx.theme().radius_tokens().lg)
            .bg(overlay::CAPTURE_LABEL)
            .text_color(overlay::FOREGROUND)
            .type_style(theme::CAPTION)
            .child(dimensions),
    )
}
