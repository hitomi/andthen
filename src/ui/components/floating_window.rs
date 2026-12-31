use crate::{platform::floating, ui::theme};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Root, Sizable, SpacingTokens, WindowExt,
    button::{Button, ButtonCustomVariant, ButtonVariants},
    notification::{Notification, NotificationDelivery},
};
use gpui_kit_assets::IconName;
use std::{rc::Rc, time::Duration};

const DISMISS_ICON: Pixels = px(14.);

pub(in crate::ui) fn dismiss_width() -> Pixels {
    theme::PIN_RADIUS + theme::CONTROL_COMPACT / 2. + SpacingTokens::default().sm
}

// Like Kit's WindowBorder, leave the middle clear so translucent pins don't darken.
pub(in crate::ui) fn outer_shadow(radius: Pixels, opacity: f32) -> Deferred {
    deferred(
        canvas(
            |_, _, _| (),
            move |card, _, window, _| {
                let scale = window.scale_factor();
                let pixel = px(1. / scale);
                let card = card.to_device_pixels(scale).to_pixels(scale);
                let outer = card.dilate(theme::FLOATING_INSET);
                let (l, t, r, b) = (card.left(), card.top(), card.right(), card.bottom());
                let radius = radius.min(card.size.width.min(card.size.height) / 2.);
                let mut shadow = theme::pin_shadow();
                shadow.color = shadow.color.opacity(opacity);
                let shadows = [shadow];
                let mut paint = |start, end| {
                    // GPUI rounds masks outwards. Keep adjacent strips disjoint at fractional DPI.
                    let bounds = Bounds::from_corners(start, end).inset(pixel / 4.);
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        window.paint_drop_shadows(card, Corners::all(radius), &shadows);
                    });
                };
                paint(outer.origin, point(outer.right(), t));
                paint(point(outer.left(), b), outer.bottom_right());
                paint(point(outer.left(), t), point(l, b));
                paint(point(r, t), point(outer.right(), b));
                // A transparent image cannot cover a square corner mask. Clip to the arc instead.
                let rad = radius / pixel;
                for row in 0..rad.round() as usize {
                    let dy = rad - row as f32 - 0.5;
                    let span = pixel * (rad - (rad * rad - dy * dy).sqrt()).round();
                    if span == px(0.) {
                        break;
                    }
                    let offset = pixel * row as f32;
                    for x in [l, r - span] {
                        for y in [t + offset, b - offset - pixel] {
                            paint(point(x, y), point(x + span, y + pixel));
                        }
                    }
                }
            },
        )
        .absolute()
        .inset_0(),
    )
    .beyond_window()
}

// The card and the outside button share a fade. Only the visible button bridges the gap.
pub(in crate::ui) fn dismiss_button(
    label: String,
    centered: bool,
    window: &mut Window,
    cx: &mut App,
) -> (impl IntoElement + use<>, bool) {
    let card = window.use_state(cx, |_, _| false);
    let button_hover = window.use_state(cx, |_, _| false);
    let hovered = *card.read(cx) || *button_hover.read(cx);
    let fade = SpringAnimation::new(theme::PIN_SPRING).to(hovered);
    let size = window.viewport_size();
    let top = if centered {
        size.height / 2.
    } else {
        theme::PIN_RADIUS
    } - theme::CONTROL_COMPACT / 2.;
    let face = div()
        .size(theme::PIN_RADIUS * 2.)
        .rounded_full()
        .bg(cx.theme().popover)
        .shadow_sm();
    let button = Button::new("dismiss")
        .tab_stop(false)
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(cx.theme().muted_foreground)
                .hover_foreground(cx.theme().foreground),
        )
        .absolute()
        .inset_0()
        .with_size(DISMISS_ICON)
        .size_full()
        .rounded_full()
        .icon(IconName::X)
        .accessibility_label(label)
        .on_click(|_, window, cx| {
            cx.stop_propagation();
            window.remove_window();
        });
    let close = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .size(theme::CONTROL_COMPACT)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(face)
        .child(button);
    let target = div()
        .id("dismiss-target")
        .flex()
        .justify_end()
        .w(dismiss_width())
        .h(theme::CONTROL_COMPACT)
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(move |inside, _, cx| button_hover.write(cx, *inside))
        .child(close);
    let area = div()
        .id("dismiss-area")
        .absolute()
        .inset_0()
        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
        .on_hover(move |inside, _, cx| card.write(cx, *inside))
        .with_spring("dismiss-fade", fade, move |area, phase| {
            area.when(phase.0 > 0., |area| {
                let popup = anchored()
                    .position(point(size.width, top))
                    .snap_to_window()
                    .child(target.opacity(phase.0));
                area.child(deferred(popup).beyond_window())
            })
        });
    (area, hovered)
}

#[derive(Default)]
pub(in crate::ui) struct FloatingWindow {
    frame: Option<Bounds<Pixels>>,
    placement: Option<Task<()>>,
}

impl FloatingWindow {
    pub(in crate::ui) async fn open<V: Render + 'static>(
        passive: bool,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<WindowHandle<Root>> {
        let options = WindowOptions {
            show: false,
            focus: false,
            kind: WindowKind::PopUp,
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_owns_titlebar_drag: true,
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            floating::configure(window, passive);
            let view = cx.new(|cx| build(window, cx));
            cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
        })
        .await
    }

    pub(in crate::ui) fn frame(&self) -> Option<Bounds<Pixels>> {
        self.frame
    }

    // Use native desktop units, including the target display's scale.
    pub(in crate::ui) fn place(
        &mut self,
        frame: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &App,
    ) -> bool {
        if self.frame == frame {
            return false;
        }
        self.frame = frame;
        self.placement = floating::place(window, frame, cx);
        true
    }
}

/// GPUI uses display-local points on macOS and scaled desktop coordinates on Windows.
fn display_geometry(display: &dyn PlatformDisplay) -> Option<(Bounds<Pixels>, Point<Pixels>, f32)> {
    let desktop = crate::platform::capture::desktop(display.id());
    let logical = display.bounds();
    if desktop.is_empty() || logical.is_empty() {
        return None;
    }
    let scale = desktop.size.width / logical.size.width;
    Some((desktop, logical.origin, scale))
}

pub(in crate::ui) fn locate(
    displays: &[Rc<dyn PlatformDisplay>],
    rect: Bounds<Pixels>,
) -> Option<(&Rc<dyn PlatformDisplay>, Bounds<Pixels>)> {
    displays.iter().find_map(|display| {
        let (desktop, origin, scale) = display_geometry(display.as_ref())?;
        if !desktop.contains(&rect.center()) {
            return None;
        }
        let local = origin + (rect.origin - desktop.origin) / scale;
        Some((display, Bounds::new(local, rect.size / scale)))
    })
}

pub(in crate::ui) fn desktop_bounds(
    display: &dyn PlatformDisplay,
    rect: Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let (desktop, origin, scale) = display_geometry(display)?;
    Some(Bounds::new(
        desktop.origin + (rect.origin - origin) * scale,
        rect.size.map(|v| v * scale),
    ))
}

pub(in crate::ui) fn pointer_display(cx: &App) -> Option<(Rc<dyn PlatformDisplay>, Point<Pixels>)> {
    let mouse = Bounds::new(floating::pointer(), Size::default());
    let displays = cx.displays();
    let (display, rect) = locate(&displays, mouse)?;
    Some((display.clone(), rect.origin))
}

fn pointer_frame(
    extent: Size<Pixels>,
    cx: &App,
    place: impl FnOnce(Bounds<Pixels>, Point<Pixels>) -> Point<Pixels>,
) -> Option<Bounds<Pixels>> {
    let (display, mouse) = pointer_display(cx)?;
    let area = display.visible_bounds();
    let limit = area.bottom_right() - point(extent.width, extent.height);
    let origin = place(area, mouse).min(&limit).max(&area.origin);
    desktop_bounds(display.as_ref(), Bounds::new(origin, extent))
}

pub(in crate::ui) fn bottom_right(
    extent: Size<Pixels>,
    inset: Pixels,
    cx: &App,
) -> Option<Bounds<Pixels>> {
    pointer_frame(extent, cx, |area, _| {
        area.bottom_right() - point(extent.width + px(18.), extent.height + inset)
    })
}

pub(in crate::ui) fn near_pointer(extent: Size<Pixels>, cx: &App) -> Option<Bounds<Pixels>> {
    pointer_frame(extent, cx, |area, mouse| {
        let gap = px(28.);
        let width = extent.width + dismiss_width();
        let x = if mouse.x + gap + width <= area.right() {
            mouse.x + gap
        } else {
            mouse.x - gap - width
        };
        point(x, mouse.y - extent.height / 2.)
    })
}

// Global shortcuts also run while our regular windows are closed.
struct Notice {
    panel: FloatingWindow,
    passive: bool,
}

impl Render for Notice {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub(crate) fn warn(message: &str, cx: &App) {
    let notice = Notification::warning(message.to_owned())
        .id::<Notice>()
        .closable(false)
        .timeout(Some(Duration::from_secs(2)));
    show_notice(notice, true, cx);
}

pub(crate) fn notify(notice: Notification, cx: &App) {
    show_notice(notice, false, cx);
}

fn show_notice(notice: Notification, passive: bool, cx: &App) {
    let settings = &cx.theme().notification;
    let width = settings.width + settings.margins.left + settings.margins.right;
    // Keep brief, click-through warnings above the stack of actionable notices.
    let height = px(160.);
    let inset = if passive { height } else { px(0.) };
    let Some(frame) = bottom_right(size(width, height), inset, cx) else {
        return;
    };
    let notice = notice
        .placement(Anchor::BottomRight)
        .delivery(NotificationDelivery::InApp)
        .on_close(|window, cx| {
            if window.notifications(cx).is_empty() {
                window.remove_window();
            }
        });
    cx.spawn(async move |cx| {
        let existing = cx.update(|cx| {
            cx.windows().into_iter().find_map(|handle| {
                let root = handle.downcast::<Root>()?.read(cx).ok()?;
                let view = root.view().clone().downcast::<Notice>().ok()?;
                let notice = view.read(cx);
                (notice.passive == passive && notice.panel.frame() == Some(frame)).then_some(handle)
            })
        });
        let handle = if let Some(window) = existing {
            window
        } else {
            let Ok(window) = FloatingWindow::open(
                passive,
                move |window, cx| {
                    let mut panel = FloatingWindow::default();
                    panel.place(Some(frame), window, cx);
                    Notice { panel, passive }
                },
                cx,
            )
            .await
            else {
                return;
            };
            window.into()
        };
        let _ = handle.update(cx, |_, window, cx| {
            window.push_notification(notice, cx);
        });
    })
    .detach();
}
