use crate::ui::theme::{self, Typography, overlay as colors};
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

const SIDE: usize = 11;
pub(in crate::ui) const PIXELS: usize = SIDE * SIDE;
const CENTER: usize = PIXELS / 2;
const CELL: Pixels = px(11.);
const GAP: Pixels = px(20.);
type Tile = [u32; PIXELS];

// Offsets from the centre pixel, in source pixel units.
#[derive(Default, Clone, Copy)]
pub(in crate::ui) struct Guides {
    pub vertical: Option<f32>,
    pub horizontal: Option<f32>,
}

fn height(cx: &App) -> Pixels {
    CELL * SIDE + cx.theme().spacing_tokens().xs * 3. + theme::CONTROL_COMPACT
}

pub(in crate::ui) fn bounds(
    pointer: Pos,
    screen: Size<Pixels>,
    toolbar: Option<Rect>,
    hint: bool,
    cx: &App,
) -> Rect {
    let extra = if hint {
        theme::CAPTION.metrics().1 + cx.theme().spacing_tokens().xs
    } else {
        px(0.)
    };
    let extent = size(px(194.), height(cx) + extra);
    Rect::new(placement(pointer, screen, extent, toolbar), extent)
}

pub(in crate::ui) fn render(
    tile: Tile,
    label: String,
    guides: Guides,
    hint: Option<String>,
    cx: &App,
) -> Div {
    let space = cx.theme().spacing_tokens();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(space.xs)
        .type_style(theme::CAPTION)
        .text_color(cx.theme().foreground)
        .when_some(hint, |lens, hint| {
            lens.child(
                div()
                    .rounded_full()
                    .bg(cx.theme().popover)
                    .px(space.sm)
                    .child(hint),
            )
        })
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    paint(bounds, tile, label, guides, window, cx);
                },
            )
            .w_full()
            .h(height(cx)),
        )
}

fn placement(p: Pos, screen: Size<Pixels>, extent: Size<Pixels>, toolbar: Option<Rect>) -> Pos {
    let size = point(extent.width, extent.height);
    let limit = (point(screen.width, screen.height) - size).max(&Pos::default());
    let fit = |q: Pos| q.clamp(&Pos::default(), &limit);
    let centered = p.x - extent.width / 2.;
    // Keep the lens on one side while crossing the toolbar, including its gaps.
    if let Some(bar) = toolbar.filter(|bar| bar.dilate(GAP / 2.).contains(&p)) {
        for y in [bar.bottom() + GAP, bar.top() - extent.height - GAP * 2.] {
            if y >= px(0.) && y <= limit.y {
                return fit(point(centered, y));
            }
        }
    }
    let top = p.y - CELL * SIDE / 2.;
    [
        point(p.x + GAP, top),
        point(p.x - GAP - extent.width, top),
        point(centered, p.y + GAP),
        point(centered, p.y - GAP - extent.height),
    ]
    .into_iter()
    .map(fit)
    .filter(|q| !Rect::new(*q, extent).dilate(GAP / 2.).contains(&p))
    .min_by_key(|q| toolbar.is_some_and(|bar| bar.intersects(&Rect::new(*q, extent))))
    .unwrap_or_default()
}

fn paint(
    bounds: Rect,
    tile: Tile,
    label: String,
    guides: Guides,
    window: &mut Window,
    cx: &mut App,
) {
    let paper = cx.theme().popover;
    let space = cx.theme().spacing_tokens();
    let grid = CELL * SIDE;
    let origin = point(bounds.center().x - grid / 2., bounds.top() + space.xs).map(|v| v.round());
    let circle = Rect::new(origin, size(grid, grid));
    let frame = circle.dilate(space.xs);
    window.paint_quad(fill(frame, paper).corner_radii(frame.size.width / 2.));
    // Clip the same circle to each pixel. No temporary scaled texture or atlas upload.
    for (i, color) in tile.iter().enumerate() {
        let pos = origin + point(CELL * (i % SIDE), CELL * (i / SIDE));
        let bounds = Rect::new(pos, size(CELL, CELL));
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(circle, rgb(*color)).corner_radii(grid / 2.));
        });
    }
    let radius = grid / 2.;
    let hairline = px(1. / window.scale_factor());
    for i in 1..SIDE {
        let offset = CELL * i;
        let half = px((f32::from(radius).powi(2) - f32::from(radius - offset).powi(2)).sqrt());
        for (p, span) in [
            (point(offset, radius - half), size(hairline, half * 2.)),
            (point(radius - half, offset), size(half * 2., hairline)),
        ] {
            window.paint_quad(fill(Rect::new(origin + p, span), colors::SWATCH_BORDER));
        }
    }
    let mid = CELL * (SIDE / 2);
    let center = Rect::new(origin + point(mid, mid), size(CELL, CELL));
    window.paint_quad(outline(
        center.dilate(px(1.)),
        colors::CAPTURE_LABEL,
        BorderStyle::Solid,
    ));
    window.paint_quad(outline(center, colors::FOREGROUND, BorderStyle::Solid));

    for (offset, vertical) in [(guides.vertical, true), (guides.horizontal, false)] {
        let Some(offset) = offset else { continue };
        let d = CELL * offset;
        if d.abs() >= radius {
            continue;
        }
        let half = px((radius.as_f32().powi(2) - d.as_f32().powi(2)).sqrt());
        let pos = circle.center();
        let line = if vertical {
            Rect::new(
                point(pos.x + d - hairline, pos.y - half),
                size(hairline * 2., half * 2.),
            )
        } else {
            Rect::new(
                point(pos.x - half, pos.y + d - hairline),
                size(half * 2., hairline * 2.),
            )
        };
        window.paint_quad(fill(line.dilate(hairline), colors::FOREGROUND));
        window.paint_quad(fill(line, rgb(colors::SELECTION)));
    }

    let (font_size, line_height) = theme::CAPTION.metrics();
    let mut run = window.text_style().to_run(label.len());
    run.font.family = cx.theme().mono_font_family.clone();
    let line = window
        .text_system()
        .shape_line(label.into(), font_size, &[run], None);
    let height = theme::CONTROL_COMPACT;
    let swatch = theme::ICON_SM;
    let width = line.width + swatch + space.sm * 3.;
    let tag = Rect::new(
        point(bounds.center().x - width / 2., frame.bottom() + space.xs),
        size(width, height),
    );
    window.paint_quad(fill(tag, paper).corner_radii(height / 2.));
    let dot = Rect::new(
        point(tag.left() + space.sm, tag.center().y - swatch / 2.),
        size(swatch, swatch),
    );
    window.paint_quad(quad(
        dot,
        swatch / 2.,
        rgb(tile[CENTER]),
        px(1.),
        colors::SWATCH_BORDER,
        BorderStyle::Solid,
    ));
    let _ = line.paint(
        point(dot.right() + space.sm, tag.center().y - line_height / 2.),
        line_height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}
