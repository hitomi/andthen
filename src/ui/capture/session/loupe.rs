use super::*;
use crate::ui::components::{
    floating_window::FloatingWindow,
    loupe::{self as lens, Guides},
};
use crate::ui::editor::SampleError;

#[derive(Default)]
pub(super) struct Loupe {
    pub(super) view: Option<EntityId>,
    hidden: bool,
    picking: bool,
    format: Format,
}

impl Loupe {
    pub(super) fn visible(&self) -> bool {
        self.picking || !self.hidden
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Format {
    #[default]
    Hex,
    Rgb,
    Hsl,
}

impl Format {
    fn label(self, color: u32) -> String {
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

impl CaptureSession {
    pub(in crate::ui::capture) fn picking(&self) -> bool {
        self.loupe.picking
    }

    pub(super) fn handle_loupe(&mut self, event: Event, cx: &mut App) -> bool {
        match event {
            Event::Action(Shortcut::CycleColorFormat) => {
                self.loupe.format = match self.loupe.format {
                    Format::Hex => Format::Rgb,
                    Format::Rgb => Format::Hsl,
                    Format::Hsl => Format::Hex,
                };
            }
            Event::Action(Shortcut::ToggleLoupe) if !self.picking() => {
                self.loupe.hidden = !self.loupe.hidden;
            }
            Event::Action(Shortcut::PickColor)
                if matches!(self.state, State::Hover | State::Selected(_)) =>
            {
                if let Some(editor) = self.selected().and_then(Selected::active_editor) {
                    editor.update(cx, |e, cx| e.pause_input(cx));
                }
                self.loupe.picking = !self.picking();
            }
            Event::Back(_) | Event::Action(Shortcut::Cancel) if self.picking() => {
                self.loupe.picking = false;
            }
            Event::Down(p, _) if self.picking() => {
                let Ok([color]) = self.colors::<1>(p, cx) else {
                    overlay::picked(None, cx);
                    return true;
                };
                let label = self.loupe.format.label(color);
                crate::clipboard::write(label.as_str(), cx);
                self.loupe.picking = false;
                if self.selected().is_none() {
                    self.context.cancel();
                } else {
                    overlay::picked(Some(label), cx);
                }
            }
            _ => return self.picking(),
        }
        true
    }

    fn lens_screen(&self) -> Option<&Screen> {
        if !self.loupe.visible() || self.is_live() || self.busy() {
            return None;
        }
        self.context.at(self.context.pointer.get())
    }

    fn lens_bounds(&self, screen: &Screen, cx: &App) -> Rect {
        let p = self.context.pointer.get();
        let size = screen.viewport();
        let toolbar = self.toolbar_bounds(screen, cx);
        screen.desktop_rect(lens::bounds(
            screen.local(p, size),
            size,
            toolbar,
            self.picking(),
            cx,
        ))
    }

    fn sample_point(&self, pointer_screen: &Screen) -> (Pos, Guides) {
        let pointer = self.context.pointer.get();
        if let State::Dragging(drag) = &self.state
            && let Some((anchor, x, y)) = drag.guides(pointer)
        {
            // A grab offset can put the edge in a gap between displays.
            // Fall back to the pointer's pixels, keeping the actual edge coordinates.
            let (p, screen) = self
                .context
                .at(anchor)
                .map_or((pointer, pointer_screen), |screen| (anchor, screen));
            let step = screen.pixel_step();
            let pos = p - screen.bounds.origin;
            let offset = |v: Pixels, origin: Pixels, p: Pixels, step: Pixels| {
                (v - origin) / step - (p / step).floor() - 0.5
            };
            return (
                p,
                Guides {
                    vertical: x.map(|v| offset(v, screen.bounds.left(), pos.x, step.x)),
                    horizontal: y.map(|v| offset(v, screen.bounds.top(), pos.y, step.y)),
                },
            );
        }
        (pointer, Guides::default())
    }

    fn colors<const N: usize>(&self, p: Pos, cx: &App) -> Result<[u32; N], SampleError> {
        let screen = self.context.at(p).ok_or(SampleError::Unavailable)?;
        let edit = self
            .selected()
            .or_else(|| self.resizing())
            .and_then(|selection| {
                if !selection.rect.intersects(&screen.bounds) {
                    return None;
                }
                let editor = selection.editor.as_ref()?.read(cx);
                if editor.unchanged() {
                    return None;
                }
                let clip = self.preview()?.intersect(&screen.bounds);
                Some(editor.preview_sampler(selection.rect, clip, self.loupe.view, cx))
            });
        let mut colors = [0; N];
        for (cell, (point, base)) in colors.iter_mut().zip(screen.pixels(p, N.isqrt())) {
            *cell = match &edit {
                Some(sample) => sample(point, base)?,
                None => base,
            };
        }
        Ok(colors)
    }
}

#[derive(Default)]
pub(super) struct LoupeWindow {
    panel: FloatingWindow,
    last_tile: Option<([u32; lens::PIXELS], Guides)>,
}

impl LoupeWindow {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.global_mut::<CaptureSession>().loupe.view = Some(cx.entity_id());
        cx.observe_global_in::<CaptureSession>(window, |this, window, cx| {
            let session = cx.global::<CaptureSession>();
            if let Some(screen) = session.lens_screen() {
                // Wake a hidden window once. Subsequent moves coalesce at frame rate.
                if this.panel.frame().is_none() {
                    this.panel
                        .place(Some(session.lens_bounds(screen, cx)), window, cx);
                }
                cx.notify();
            } else {
                this.last_tile = None;
                this.panel.place(None, window, cx);
            }
        })
        .detach();
        Self::default()
    }
}

impl Render for LoupeWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = cx.global::<CaptureSession>();
        let Some(screen) = session.lens_screen() else {
            return div();
        };
        self.panel
            .place(Some(session.lens_bounds(screen, cx)), window, cx);
        let (p, guides) = session.sample_point(screen);
        match session.colors(p, cx) {
            Ok(tile) => self.last_tile = Some((tile, guides)),
            Err(SampleError::Pending) => {}
            Err(SampleError::Unavailable) => self.last_tile = None,
        }
        let Some((tile, guides)) = self.last_tile else {
            return div();
        };
        let label = session.loupe.format.label(tile[lens::PIXELS / 2]);
        let hint = session
            .picking()
            .then(|| rust_i18n::t!("capture.click_to_copy").into_owned());
        lens::render(tile, label, guides, hint, cx)
    }
}
