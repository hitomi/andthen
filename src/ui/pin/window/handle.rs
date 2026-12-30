use super::{MIN_OPACITY, Pin, Position, native, placement};
use gpui::{prelude::*, *};
use gpui_component::Root;

/// A window handle never keeps a closed pin or its media alive.
#[derive(Clone, Copy)]
pub struct Handle(pub(super) WindowHandle<Root>);

impl Handle {
    fn update<R>(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut Pin, &mut Window, &mut Context<Pin>) -> R,
    ) -> anyhow::Result<R> {
        self.0.update(cx, |root, window, cx| {
            let pin = root
                .view()
                .clone()
                .downcast::<Pin>()
                .map_err(|_| anyhow::anyhow!("Pin closed"))?;
            Ok(pin.update(cx, |pin, cx| f(pin, window, cx)))
        })?
    }

    pub fn show(&self, cx: &mut App) -> anyhow::Result<()> {
        self.set_visible(true, cx)
    }

    pub fn hide(&self, cx: &mut App) -> anyhow::Result<()> {
        self.set_visible(false, cx)
    }

    fn set_visible(&self, visible: bool, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, window, cx| {
            let hidden = !visible;
            if pin.hidden != hidden {
                pin.hidden = hidden;
                pin.viewer.set_suspended(pin.hidden || pin.folded, cx);
                native::set_visible(window, visible);
                cx.notify();
            }
        })
    }

    pub fn position(&self, cx: &mut App) -> anyhow::Result<Position> {
        self.update(cx, |_, window, cx| {
            let display = window
                .display(cx)
                .ok_or_else(|| anyhow::anyhow!("No display available"))?;
            Ok(Position {
                display: display.uuid()?,
                origin: window.bounds().origin - display.bounds().origin,
            })
        })?
    }

    /// A missing display or off-screen position falls back to the primary display.
    pub fn set_position(&self, position: Position, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, window, cx| {
            let (display, bounds) = placement(
                Some(position),
                &mut pin.zoom,
                pin.folded,
                pin.tile,
                None,
                cx,
            )?;
            pin.anchored = true;
            pin.tile_offset = Point::default();
            pin.settle_size = None;
            native::set_bounds(window, display.as_ref(), bounds, cx);
            Ok(())
        })?
    }

    pub fn opacity(&self, cx: &mut App) -> anyhow::Result<i32> {
        self.update(cx, |pin, _, _| pin.opacity)
    }

    pub fn zoom(&self, cx: &mut App) -> anyhow::Result<i32> {
        self.update(cx, |pin, _, _| pin.zoom.percent())
    }

    pub fn is_folded(&self, cx: &mut App) -> anyhow::Result<bool> {
        self.update(cx, |pin, _, _| pin.folded)
    }

    pub fn is_visible(&self, cx: &mut App) -> anyhow::Result<bool> {
        self.update(cx, |pin, _, _| !pin.hidden)
    }

    /// Opacity in percent, clamped to 10–100.
    pub fn set_opacity(&self, percent: i32, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, _, cx| {
            pin.opacity = percent.clamp(MIN_OPACITY, 100);
            cx.notify();
        })
    }

    /// Resize relative to the initial window size. A folded tile keeps its size until expanded.
    pub fn set_zoom(&self, percent: i32, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, window, cx| {
            pin.zoom_to(percent, Point::default(), window, cx)
        })
    }

    pub fn set_shadow(&self, enabled: bool, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, window, cx| {
            pin.shadow = enabled;
            native::set_shadow(window, enabled);
            cx.notify();
        })
    }

    pub fn set_rounded(&self, enabled: bool, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, _, cx| {
            pin.rounded = enabled;
            cx.notify();
        })
    }

    pub fn set_folded(&self, folded: bool, cx: &mut App) -> anyhow::Result<()> {
        self.update(cx, |pin, window, cx| {
            if folded != pin.folded {
                pin.toggle(window, cx);
            }
        })
    }

    pub fn close(&self, cx: &mut App) -> anyhow::Result<()> {
        self.0.update(cx, |_, window, _| window.remove_window())
    }
}
