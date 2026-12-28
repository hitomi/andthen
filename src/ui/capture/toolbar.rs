use super::{CaptureSession, Event, shortcuts::Shortcut};
use crate::ui::editor::{Editor, floating};
use gpui::{prelude::*, *};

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
    } = floating::size(editor, screen.width, cx);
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

pub(super) fn render(frame: Bounds<Pixels>, editor: Option<&Entity<Editor>>, cx: &App) -> Div {
    floating::bar(
        editor,
        frame.size,
        cx.global::<CaptureSession>().busy(),
        CaptureSession::edit,
        |_, cx| CaptureSession::dispatch(Event::Action(Shortcut::Confirm), cx),
        cx,
    )
    .absolute()
    .left(frame.left())
    .top(frame.top())
}
