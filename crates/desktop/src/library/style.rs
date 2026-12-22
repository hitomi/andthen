//! A shallow lift for paper, a wider penumbra for controls above it.
use super::*;

pub(crate) fn canvas(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        0x1d1e21
    } else {
        0xf7f8fa
    })
    .into()
}

pub(crate) fn paper(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        0x303135
    } else {
        0xffffff
    })
    .into()
}

pub(crate) fn edge(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        white().opacity(0.09)
    } else {
        black().opacity(0.06)
    }
}

pub(crate) fn lift(cx: &App, floating: bool) -> Vec<BoxShadow> {
    let scale = if cx.theme().is_dark() { 2.2 } else { 1. };
    let (offset, blur, alpha) = if floating {
        (5., 18., 0.105)
    } else {
        (2., 8., 0.055)
    };
    vec![
        BoxShadow::new(px(0.), px(1.), black().opacity(0.052 * scale)).blur_radius(px(2.)),
        BoxShadow::new(px(0.), px(offset), black().opacity(alpha * scale))
            .blur_radius(px(blur))
            .spread_radius(px(-1.)),
    ]
}

pub(crate) fn capsule(cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .p(px(2.))
        .rounded_full()
        .bg(paper(cx))
        .border_1()
        .border_color(edge(cx))
        .shadow(lift(cx, false))
}
