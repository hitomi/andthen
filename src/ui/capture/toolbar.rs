use super::{CaptureSession, Event, Viewport, shortcuts::Shortcut};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

pub(super) fn bounds(r: Bounds<Pixels>, screen: Size<Pixels>) -> Bounds<Pixels> {
    let gap = px(7.);
    let (w, h) = (px(48.), px(44.));
    let r = r.intersect(&Bounds::new(Point::default(), screen));
    let mut x = r.right() - w;
    let y = if r.bottom() + gap + h <= screen.height {
        r.bottom() + gap
    } else if r.top() >= h + gap {
        r.top() - gap - h
    } else if r.right() + gap + w <= screen.width {
        x = r.right() + gap;
        r.center().y - h / 2.
    } else if r.left() >= w + gap {
        x = r.left() - gap - w;
        r.center().y - h / 2.
    } else if screen.height - r.bottom() >= r.top() {
        screen.height - gap - h
    } else {
        gap
    };
    Bounds::new(
        point(
            x.clamp(px(0.), screen.width - w),
            y.clamp(px(0.), screen.height - h),
        ),
        size(w, h),
    )
}

pub(super) fn render(frame: Bounds<Pixels>, cx: &mut Context<Viewport>) -> impl IntoElement {
    let dark = cx.theme().is_dark();
    let title = t!("capture.confirm").into_owned();
    div()
        .absolute()
        .left(frame.left())
        .top(frame.top())
        .w(frame.size.width)
        .h(frame.size.height)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .px(px(7.))
        .rounded_full()
        .border_1()
        .border_color(if dark {
            white().opacity(0.09)
        } else {
            black().opacity(0.06)
        })
        .bg(rgb(if dark { 0x303135 } else { 0xffffff }))
        .shadow_md()
        .cursor_default()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            Button::new("confirm")
                .primary()
                .with_size(px(22.))
                .w(px(29.))
                .h(px(29.))
                .flex_shrink_0()
                .rounded_full()
                .icon(IconName::Check)
                .accessibility_label(title.clone())
                .tooltip(title)
                .on_click(cx.listener(|_, _, _, cx| {
                    CaptureSession::dispatch(Event::Action(Shortcut::Confirm), cx)
                })),
        )
}
