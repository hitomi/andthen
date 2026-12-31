mod animation;
mod handle;
mod menu;
pub use handle::Handle;

use super::{
    Options, Position, ResetSize, Viewer,
    steps::{Gesture, fine_adjustment},
    zoom::{Zoom, fit_size},
};
use crate::ui::theme::{self, Typography, overlay};
use crate::ui::viewer::TextViewer;
use crate::{keymap::Keymap, platform::pin as native, preferences::Preferences};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, GlobalState, Icon, Root, WindowExt};
use gpui_kit_assets::IconName;
use std::time::Duration;

const MIN_OPACITY: i32 = 10;

actions!(
    pin,
    [
        ToggleFold,
        OriginalSize,
        ToggleWheel,
        ToggleShadow,
        ToggleRounded,
        ClosePin
    ]
);

#[derive(Action, Clone, PartialEq)]
#[action(namespace = pin, no_json)]
struct Opacity(i32);

fn grip_size(viewport: Size<Pixels>) -> Pixels {
    theme::PIN_GRIP_SIZE.min(viewport.width.min(viewport.height) / 3.)
}

fn fit(area: Bounds<Pixels>, origin: Point<Pixels>, size: Size<Pixels>) -> Bounds<Pixels> {
    let size = fit_size(size, area.size);
    let limit = area.bottom_right() - point(size.width, size.height);
    Bounds::new(origin.clamp(&area.origin, &limit), size)
}

/// A saved position is a hint. Never strand a pin outside the usable desktop.
fn placement(
    position: Option<Position>,
    zoom: &mut Zoom,
    folded: bool,
    tile: Pixels,
    original: Option<Size<DevicePixels>>,
    cx: &App,
) -> anyhow::Result<(std::rc::Rc<dyn PlatformDisplay>, Bounds<Pixels>)> {
    let mut size = if folded { size(tile, tile) } else { zoom.size };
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
    let area = display.visible_bounds();
    let scale = original.and_then(|_| native::display_scale(display.as_ref()));
    if let (Some(pixels), Some(scale)) = (original, scale) {
        zoom.size = pixels.to_pixels(scale);
    }
    if !folded {
        size = zoom.fit(area.size);
    }
    let origin = origin.unwrap_or_else(|| area.center() - size.center());
    let origin = match scale {
        Some(scale) if !folded => origin.map(|v| (v * scale).round() / scale),
        _ => origin,
    };
    Ok((display, fit(area, origin, size)))
}

pub(super) async fn open(
    viewer: Viewer,
    settings: Options,
    cx: &mut AsyncApp,
) -> anyhow::Result<Handle> {
    let tile = px(settings.folded_size.clamp(32, 160) as f32);
    let mut zoom = match settings.initial_size {
        Some(size) => Zoom::new(size, settings.zoom, size.width.max(size.height)),
        None => Zoom::new(
            cx.update(|cx| viewer.initial_size(cx)),
            settings.zoom,
            px(settings.max_initial_size.clamp(160, 4096) as f32),
        ),
    };
    let fit_text = settings.initial_size.is_none() && matches!(viewer, Viewer::Text(_));
    if fit_text {
        // Place one line first so a short pin can stay by its trigger near the screen edge.
        zoom.size.height = TextViewer::min_pin_height();
    }
    let (display, bounds) = cx.update(|cx| {
        let original = match &viewer {
            Viewer::Image(image)
                if settings.original_image_size && settings.initial_size.is_none() =>
            {
                Some(image.read(cx).pixel_size())
            }
            _ => None,
        };
        placement(
            settings.position,
            &mut zoom,
            settings.folded,
            tile,
            original,
            cx,
        )
    })?;
    zoom.initial = fit_size(zoom.size, display.visible_bounds().size);
    let options = WindowOptions {
        show: settings.visible,
        focus: settings.visible,
        display_id: Some(display.id()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Transparent,
        is_resizable: false,
        is_minimizable: false,
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    let handle = cx
        .open_window(options, move |window, cx| {
            native::configure(window, settings.shadow);
            let view = cx.new(|cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                viewer.watch_size(window, cx, Pin::dimensions);
                Pin {
                    zoom,
                    fit_text,
                    tile,
                    hidden: !settings.visible,
                    anchored: settings.position.is_some(),
                    viewer,
                    focus,
                    folded: settings.folded,
                    tile_offset: Point::default(),
                    settle_size: None,
                    clicked_tile: false,
                    opacity: settings.opacity.clamp(MIN_OPACITY, 100),
                    shadow: settings.shadow,
                    rounded: settings.rounded,
                    gesture: Gesture::default(),
                    wheel_opacity: settings.wheel_opacity,
                    drag: None,
                    feedback: None,
                }
            });
            cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
        })
        .await?;
    Ok(Handle(handle))
}

enum Drag {
    Press(Point<Pixels>),
    #[cfg(windows)]
    Move(Point<Pixels>),
    Resize(Point<Pixels>),
}

struct Pin {
    viewer: Viewer,
    zoom: Zoom,
    fit_text: bool,
    tile: Pixels,
    hidden: bool,
    anchored: bool,
    focus: FocusHandle,
    folded: bool,
    tile_offset: Point<Pixels>,
    settle_size: Option<Size<Pixels>>,
    clicked_tile: bool,
    opacity: i32,
    shadow: bool,
    rounded: bool,
    gesture: Gesture,
    wheel_opacity: bool,
    drag: Option<Drag>,
    feedback: Option<(String, Task<()>)>,
}

impl Pin {
    fn show_percent(&mut self, value: i32, cx: &mut Context<Self>) {
        let hide = cx.spawn(async move |pin, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            let _ = pin.update(cx, |pin, cx| {
                pin.feedback = None;
                cx.notify();
            });
        });
        self.feedback = Some((format!("{value}%"), hide));
        cx.notify();
    }

    fn zoom_by(
        &mut self,
        ticks: i32,
        fine: bool,
        anchor: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.folded && ticks != 0 && !self.viewer.free_resize() {
            let percent =
                cx.global::<Preferences>()
                    .zoom_step
                    .advance(self.zoom.percent(), ticks, fine);
            self.zoom_to(percent, anchor, window, cx);
        }
    }

    fn zoom_to(
        &mut self,
        percent: i32,
        anchor: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(display) = window.display(cx) else {
            return;
        };
        let area = display.visible_bounds();
        let Some((factor, zoom)) = self.zoom.zoom_to(percent, area.size) else {
            return;
        };
        if self.folded {
            return;
        }
        let origin = window.bounds().origin + anchor * (1. - factor);
        self.layout(Some(origin), window, cx);
        self.show_percent(zoom, cx);
    }

    fn dimensions(&mut self, size: Size<Pixels>, window: &Window, cx: &mut Context<Self>) {
        self.zoom.resize(size);
        if !self.folded {
            self.layout(self.anchored.then(|| window.bounds().origin), window, cx);
            cx.notify();
        }
    }

    fn layout(&mut self, origin: Option<Point<Pixels>>, window: &Window, cx: &mut Context<Self>) {
        let Some(display) = window.display(cx) else {
            return;
        };
        let area = display.visible_bounds();
        let size = self.zoom.fit(area.size);
        let origin = origin.unwrap_or_else(|| {
            let scale = window.scale_factor();
            (window.bounds().center() - size.center()).map(|v| (v * scale).round() / scale)
        });
        let bounds = fit(area, origin, size);
        self.tile_offset = Point::default();
        self.settle_size = None;
        native::set_bounds(window, display.as_ref(), bounds, cx);
    }

    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.button == MouseButton::Right || (cfg!(target_os = "macos") && e.modifiers.control) {
            self.menu(cx).show(e.position, window, cx);
            cx.stop_propagation();
            return;
        }
        let corner = window.viewport_size();
        let offset = point(corner.width, corner.height) - e.position;
        let grip = grip_size(corner);
        let resize = !self.folded && offset.x <= grip && offset.y <= grip;
        // Text selection starts on the bubble phase in the Kit root.
        if !self.folded && !resize && !self.viewer.can_drag(e.position) {
            return;
        }
        GlobalState::suppress_text_selection(cx);
        // The first click already opens a tile. Ignore the rest of that click sequence.
        if e.click_count == 1 {
            self.clicked_tile = self.folded;
        } else if self.clicked_tile {
            return;
        }
        if resize {
            self.drag = Some(Drag::Resize(offset));
        } else if !self.folded && e.click_count == 2 {
            self.toggle(window, cx);
        } else {
            self.drag = Some(Drag::Press(e.position));
        }
    }

    fn drag(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        match self.drag {
            Some(Drag::Press(start)) if (e.position - start).magnitude() < 3. => {}
            Some(Drag::Resize(offset)) => {
                let corner = e.position + offset;
                if !self.viewer.free_resize() {
                    let step = cx
                        .global::<Preferences>()
                        .zoom_step
                        .step(fine_adjustment(e.modifiers));
                    let percent = self.zoom.drag_percent(corner, step);
                    self.zoom_to(percent, Point::default(), window, cx);
                } else {
                    let min_height = match self.viewer {
                        Viewer::Text(_) => TextViewer::min_pin_height(),
                        _ => px(110.),
                    };
                    self.zoom = Zoom::free(size(corner.x.max(px(190.)), corner.y.max(min_height)));
                    self.layout(Some(window.bounds().origin), window, cx);
                }
            }
            #[cfg(target_os = "macos")]
            Some(Drag::Press(_)) => {
                self.anchored = true;
                self.tile_offset = Point::default();
                self.drag = None;
                window.start_window_move();
            }
            #[cfg(windows)]
            Some(Drag::Press(start) | Drag::Move(start)) => {
                self.anchored = true;
                self.tile_offset = Point::default();
                self.drag = Some(Drag::Move(start));
                let mut frame = window.bounds();
                frame.origin += e.position - start;
                if let Some(display) = window.display(cx) {
                    native::set_bounds(window, display.as_ref(), frame, cx);
                }
            }
            None => {}
        }
    }

    fn scroll(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.folded {
            return;
        }
        let opacity = self.wheel_opacity != e.modifiers.alt;
        if !opacity && self.viewer.free_resize() {
            return;
        }
        cx.stop_propagation();
        let delta = e.delta.pixel_delta(px(1.));
        let fine = fine_adjustment(e.modifiers);
        // GPUI on Windows maps Shift + vertical wheel to the horizontal axis.
        let distance = if delta.x.abs() > delta.y.abs() {
            if !cfg!(windows) || !fine {
                return;
            }
            delta.x
        } else {
            delta.y
        };
        let ticks = if crate::platform::precise_scroll(e.delta) {
            self.gesture.ticks(distance / px(30.), e.touch_phase)
        } else if distance != px(0.) {
            // The OS can report several lines for one wheel notch.
            distance.as_f32().signum() as i32
        } else {
            return;
        };
        if ticks == 0 {
            return;
        }
        if opacity {
            self.opacity = cx
                .global::<Preferences>()
                .opacity_step
                .advance(self.opacity, ticks, fine)
                .clamp(MIN_OPACITY, 100);
            self.show_percent(self.opacity, cx);
        } else {
            self.zoom_by(ticks, fine, e.position, window, cx);
        }
    }
}

impl Render for Pin {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // TextView measurement needs a render pass. Keep later user resizes intact.
        if std::mem::take(&mut self.fit_text)
            && let Viewer::Text(text) = &self.viewer
            && let Some(display) = window.display(cx)
        {
            let area = display.visible_bounds();
            let width = self.zoom.size.width.min(area.size.width);
            let height = text.pin_height(width, window, cx);
            self.zoom.fit_height(width, height, area.size.height);
            if !self.folded && self.zoom.size != window.bounds().size {
                self.layout(self.anchored.then(|| window.bounds().origin), window, cx);
            }
        }
        let press = cx.listener(Self::press);
        let release = cx.listener(|pin, e: &MouseUpEvent, window, cx| {
            if matches!(pin.drag.take(), Some(Drag::Press(_)))
                && pin.folded
                && Bounds::new(Point::default(), window.viewport_size()).contains(&e.position)
            {
                pin.toggle(window, cx);
            }
        });
        let drag = cx.listener(Self::drag);
        let scroll = cx.listener(Self::scroll);
        // Capture outside the resize grip, and route Alt-wheel before document scrolling.
        let input = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                // Native surfaces mask the root hitbox. Let controls consume presses first.
                window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && matches!(e.button, MouseButton::Left | MouseButton::Right)
                    {
                        press(e, window, cx);
                    }
                });
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                        release(e, window, cx);
                    }
                });
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        drag(e, window, cx);
                    }
                });
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        scroll(e, window, cx);
                    }
                });
            },
        );
        div()
            .map(crate::ui::track_input_copies)
            .group("pin")
            .size_full()
            .overflow_hidden()
            .cursor(if self.folded {
                CursorStyle::PointingHand
            } else {
                CursorStyle::OpenHand
            })
            .child(input.absolute())
            .on_pinch(cx.listener(|pin, e: &PinchEvent, window, cx| {
                let ticks = pin.gesture.ticks(
                    e.delta * 100. / cx.global::<Preferences>().zoom_step.step(false) as f32,
                    e.phase,
                );
                pin.zoom_by(ticks, fine_adjustment(e.modifiers), e.position, window, cx);
            }))
            .on_key_down(cx.listener(|pin, e: &KeyDownEvent, window, cx| {
                let action: Box<dyn Action> = match Keymap::action("pin", &e.keystroke, cx) {
                    Some("close") => Box::new(ClosePin),
                    _ if window.focused_input(cx).is_some() => return,
                    Some("toggle-fold") => Box::new(ToggleFold),
                    Some("shadow") => Box::new(ToggleShadow),
                    Some("rounded") => Box::new(ToggleRounded),
                    Some("wheel-opacity") => Box::new(ToggleWheel),
                    Some("reset-size") if !pin.folded && !pin.viewer.free_resize() => {
                        Box::new(ResetSize)
                    }
                    _ => return,
                };
                cx.stop_propagation();
                if !e.is_held {
                    window.dispatch_action(action, cx);
                }
            }))
            .on_action(cx.listener(|pin, _: &ToggleFold, window, cx| pin.toggle(window, cx)))
            .on_action(cx.listener(|pin, _: &OriginalSize, window, cx| {
                if let Viewer::Image(image) = &pin.viewer {
                    pin.zoom.size = image.read(cx).pixel_size().to_pixels(window.scale_factor());
                    pin.layout(None, window, cx);
                }
            }))
            .on_action(cx.listener(|pin, _: &ResetSize, window, cx| {
                pin.zoom.size = pin.zoom.initial;
                pin.layout(None, window, cx);
                pin.show_percent(pin.zoom.percent(), cx);
            }))
            .on_action(cx.listener(|pin, _: &ToggleShadow, window, cx| {
                pin.shadow = !pin.shadow;
                native::set_shadow(window, pin.shadow);
                cx.notify();
            }))
            .on_action(cx.listener(|pin, _: &ToggleRounded, _, cx| {
                pin.rounded = !pin.rounded;
                cx.notify();
            }))
            .on_action(cx.listener(|pin, e: &Opacity, _, cx| {
                pin.opacity = e.0;
                pin.show_percent(pin.opacity, cx);
            }))
            .on_action(
                cx.listener(|pin, _: &ToggleWheel, _, _| pin.wheel_opacity = !pin.wheel_opacity),
            )
            .on_action(|_: &ClosePin, window, _| window.remove_window())
            .child(self.card(window, cx))
            .when(!self.folded, |d| {
                let grip = grip_size(window.viewport_size());
                d.child(deferred(
                    div()
                        .id("resize")
                        .absolute()
                        .right_0()
                        .bottom_0()
                        .size(grip)
                        .cursor(CursorStyle::ResizeUpLeftDownRight)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_tl(cx.theme().radius_tokens().md)
                        .when(self.rounded, |d| d.rounded_br(theme::PIN_RADIUS))
                        .bg(overlay::PIN_GRIP)
                        .text_color(overlay::FOREGROUND)
                        .opacity(0.)
                        .hover(|s| s.opacity(1.))
                        .child(Icon::new(IconName::MoveDiagonal2).size(theme::ICON.min(grip))),
                ))
            })
            .when_some(self.feedback.as_ref(), |d, (value, _)| {
                d.child(deferred(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded_full()
                                .px_2()
                                .py_1()
                                .bg(overlay::PIN_FEEDBACK)
                                .text_color(overlay::FOREGROUND)
                                .type_style(theme::CAPTION)
                                .child(value.clone()),
                        ),
                ))
            })
    }
}
