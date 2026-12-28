use super::{CaptureSession, Event, Output, shortcuts::Shortcut};
use crate::ui::{
    components::shortcut_hint,
    editor::{Editor, floating},
};
use gpui::{prelude::*, *};
use gpui_component::{
    Placement,
    button::{Button, ButtonVariants},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

const BUTTON_COUNT: usize = 3;

pub(super) fn bounds(
    r: Bounds<Pixels>,
    screen: Size<Pixels>,
    editor: Option<&Entity<Editor>>,
    cx: &App,
) -> Bounds<Pixels> {
    let gap = px(7.);
    let Size {
        width: w,
        height: h,
    } = floating::size(editor, screen.width, BUTTON_COUNT, cx);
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
            y.clamp(px(0.), (screen.height - h).max(px(0.))),
        ),
        size(w, h),
    )
}

fn buttons(cx: &App) -> [Button; BUTTON_COUNT] {
    let submit = |output, cx: &mut App| {
        CaptureSession::dispatch(Event::Action(Shortcut::Submit(output)), cx)
    };
    let button = |id, title: String| {
        floating::toolbar_button(id)
            .accessibility_label(title.clone())
            .tooltip(title)
            .tooltip_placement(Placement::Top)
    };
    let confirm = t!("capture.confirm").into_owned();
    [
        button("save-as", t!("capture.save_as").into_owned())
            .ghost()
            .icon(IconName::Save)
            .on_click(move |_, _, cx| submit(Output::SaveAs, cx)),
        button("pin", t!("capture.pin").into_owned())
            .ghost()
            .icon(IconName::Pin)
            .on_click(move |_, _, cx| {
                let session = cx.global::<CaptureSession>();
                if let Some(selection) = session.selected() {
                    submit(selection.pin_output(&session.context), cx);
                }
            }),
        button("confirm", confirm.clone())
            .primary()
            .rounded_full()
            .when_else(
                cx.global::<CaptureSession>().busy(),
                |b| b.icon(Spinner::new()),
                |b| b.icon(IconName::Check),
            )
            .tooltip(shortcut_hint(confirm, "capture", "confirm", cx))
            .on_click(move |_, _, cx| submit(Output::Confirm, cx)),
    ]
}

pub(super) fn render(frame: Bounds<Pixels>, editor: Option<&Entity<Editor>>, cx: &App) -> Div {
    floating::bar(editor, frame.size, buttons(cx), CaptureSession::edit, cx)
        .absolute()
        .left(frame.left())
        .top(frame.top())
}
