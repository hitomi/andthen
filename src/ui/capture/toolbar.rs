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

const OUTPUT_COUNT: usize = 4;

fn placement(
    r: Bounds<Pixels>,
    screen: Size<Pixels>,
    extent: Size<Pixels>,
) -> (Point<Pixels>, bool) {
    let gap = px(7.);
    // Choose the side once for both rows. The tool row stays next to the selection.
    let h = floating::max_height();
    let w = extent.width;
    let r = r.intersect(&Bounds::new(Point::default(), screen));
    let x = r.right() - w;
    let (x, y, above) = if r.bottom() + gap + h <= screen.height {
        (x, r.bottom() + gap, false)
    } else if r.top() >= h + gap {
        (x, r.top() - gap - h, true)
    } else if r.right() + gap + w <= screen.width {
        (r.right() + gap, r.center().y - h / 2., false)
    } else if r.left() >= w + gap {
        (r.left() - gap - w, r.center().y - h / 2., false)
    } else if screen.height - r.bottom() >= r.top() {
        (x, screen.height - gap - h, true)
    } else {
        (x, gap, false)
    };
    let y = y.clamp(px(0.), (screen.height - h).max(px(0.)));
    let y = if above { y + h - extent.height } else { y };
    (point(x.clamp(px(0.), screen.width - w), y), above)
}

fn button(id: &'static str, title: String) -> Button {
    floating::toolbar_button(id)
        .accessibility_label(title.clone())
        .tooltip(title)
        .tooltip_placement(Placement::Top)
}

fn outputs(cx: &App) -> [Button; OUTPUT_COUNT] {
    let submit = |output, cx: &mut App| {
        CaptureSession::dispatch(Event::Action(Shortcut::Submit(output)), cx)
    };
    let confirm = t!("capture.confirm").into_owned();
    [
        button("open-editor", t!("image.edit").into_owned())
            .ghost()
            .icon(IconName::ExternalLink)
            .on_click(|_, _, cx| CaptureSession::dispatch(Event::OpenEditor, cx)),
        button("save-as", t!("image.save_as").into_owned())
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

pub(super) fn render(
    selection: Bounds<Pixels>,
    screen: Size<Pixels>,
    editor: Option<&Entity<Editor>>,
    cx: &App,
) -> (Bounds<Pixels>, Div) {
    let extent = floating::size(editor, screen.width, OUTPUT_COUNT, cx);
    let (origin, above) = placement(selection, screen, extent);
    let close = button("close", t!("global.cancel").into_owned())
        .ghost()
        .icon(IconName::X)
        .on_click(|_, _, cx| cx.global::<CaptureSession>().context.cancel());
    let panel = floating::bar(
        editor,
        extent,
        close,
        outputs(cx),
        |tool, cx| CaptureSession::dispatch(Event::Tool(tool), cx),
        cx,
    )
    .when(above, |panel| panel.flex_col_reverse())
    .absolute()
    .left(origin.x)
    .top(origin.y);
    (Bounds::new(origin, extent), panel)
}
