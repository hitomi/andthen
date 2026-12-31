use super::*;
use gpui_component::ActiveTheme;

pub(super) const MIN_FREE_WIDTH: Pixels = px(190.);

// Keep room for the floating close button without increasing the native window.
pub(super) fn expanded_area(display: &dyn PlatformDisplay, toolbar: bool) -> Bounds<Pixels> {
    let mut area = display.visible_bounds();
    if toolbar {
        area.size.width -= dismiss_width();
    }
    area
}

// Zoom and image sampling only see the content, never the toolbar.
pub(super) fn content_size(mut frame: Size<Pixels>, toolbar: bool) -> Size<Pixels> {
    if toolbar {
        frame.height = (frame.height - toolbar::HEIGHT).max(px(1.));
    }
    frame
}

pub(super) fn frame_size(mut content: Size<Pixels>, toolbar: bool) -> Size<Pixels> {
    if toolbar {
        content.height += toolbar::HEIGHT;
        content.width = content.width.max(toolbar::width(1));
    }
    content
}

pub(super) fn fit_frame(zoom: &Zoom, limit: Size<Pixels>, toolbar: bool) -> Size<Pixels> {
    frame_size(fit_size(zoom.size, content_size(limit, toolbar)), toolbar)
}

pub(super) fn fit(
    area: Bounds<Pixels>,
    origin: Point<Pixels>,
    size: Size<Pixels>,
) -> Bounds<Pixels> {
    let size = fit_size(size, area.size);
    let limit = area.bottom_right() - point(size.width, size.height);
    Bounds::new(origin.clamp(&area.origin, &limit), size)
}

/// A saved position is a hint. Never strand a pin outside the usable desktop.
pub(super) fn placement(
    position: Option<Position>,
    zoom: &mut Zoom,
    tile: Option<Pixels>,
    toolbar: bool,
    original: Option<Size<DevicePixels>>,
    cx: &App,
) -> anyhow::Result<(std::rc::Rc<dyn PlatformDisplay>, Bounds<Pixels>)> {
    let mut size = tile.map_or_else(|| frame_size(zoom.size, toolbar), |side| size(side, side));
    let target = position.and_then(|pos| {
        let display = cx
            .displays()
            .into_iter()
            .find(|d| d.uuid().ok() == Some(pos.display))?;
        let origin = display.bounds().origin + pos.origin;
        display
            .bounds()
            .intersects(&Bounds::new(origin, size))
            .then_some((display, origin))
    });
    let (display, origin) = match target {
        Some((display, origin)) => (display, Some(origin)),
        None => {
            let active = if position.is_none() {
                cx.active_display()
            } else {
                None
            };
            let display = active
                .or_else(|| cx.primary_display())
                .or_else(|| cx.displays().into_iter().next())
                .ok_or_else(|| anyhow::anyhow!("No display available"))?;
            (display, None)
        }
    };
    let area = expanded_area(display.as_ref(), toolbar && tile.is_none());
    let scale = original.and_then(|_| native::display_scale(display.as_ref()));
    if let (Some(pixels), Some(scale)) = (original, scale) {
        zoom.size = pixels.to_pixels(scale);
    }
    if tile.is_none() {
        size = fit_frame(zoom, area.size, toolbar);
    }
    let origin = origin.unwrap_or_else(|| area.center() - size.center());
    let origin = match scale {
        Some(scale) if tile.is_none() => origin.map(|v| (v * scale).round() / scale),
        _ => origin,
    };
    Ok((display, fit(area, origin, size)))
}

impl Options {
    pub(in crate::ui) fn panel(
        mut self,
        mut frame: Size<Pixels>,
        source: Option<&Window>,
        cx: &App,
    ) -> Self {
        const MIN_HEIGHT: Pixels = px(180.);
        if let Some(source) = source
            && let Some(display) = source.display(cx)
            && let Ok(id) = display.uuid()
        {
            let area = expanded_area(display.as_ref(), self.toolbar);
            let source = source.bounds();
            let room = source.space_within(&area);
            let gap = cx.theme().spacing_tokens().sm;
            let above = room.bottom < MIN_HEIGHT + gap && room.top > room.bottom;
            let space = if above { room.top } else { room.bottom };
            frame.height = frame
                .height
                .min((space - gap).max(MIN_HEIGHT))
                .min(area.size.height);
            frame.width = source.size.width.max(MIN_FREE_WIDTH).min(area.size.width);
            let y = if above {
                source.top() - gap - frame.height
            } else {
                source.bottom() + gap
            };
            let origin = fit(area, point(source.left(), y), frame).origin;
            self.position = Some(Position {
                display: id,
                origin: origin - display.bounds().origin,
            });
        }
        self.initial_size = Some(content_size(frame, self.toolbar));
        self
    }
}

impl Pin {
    pub(super) fn percent(&self, window: &Window, cx: &App) -> i32 {
        let limit = window.display(cx).map_or(self.zoom.size, |display| {
            content_size(
                expanded_area(display.as_ref(), self.toolbar).size,
                self.toolbar,
            )
        });
        self.zoom.percent(fit_size(self.zoom.size, limit))
    }

    pub(super) fn layout(
        &mut self,
        origin: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(display) = window.display(cx) else {
            return;
        };
        let area = expanded_area(display.as_ref(), self.toolbar);
        let size = fit_frame(&self.zoom, area.size, self.toolbar);
        let origin = origin.unwrap_or_else(|| {
            let scale = window.scale_factor();
            (window.bounds().center() - size.center()).map(|v| (v * scale).round() / scale)
        });
        let bounds = fit(area, origin, size);
        self.tile_offset = Point::default();
        self.settle_size = None;
        native::set_bounds(window, display.as_ref(), bounds, cx);
    }
}
