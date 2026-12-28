use super::{Control, NUMBER_WIDTH, hint};
use crate::ui::theme;
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{InputEvent, InputState, NumberInput},
};
use rust_i18n::t;

pub(in crate::ui) fn number(
    (id, label): (impl Into<ElementId>, &'static str),
    value: i32,
    (min, max, step): (i32, i32, i32),
    unit: &str,
    on_change: impl Fn(i32, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Control {
    let text = value.to_string();
    let input = window.use_keyed_state(id, cx, |window, cx: &mut Context<InputState>| {
        cx.subscribe_in(
            &cx.entity(),
            window,
            move |input, _, event: &InputEvent, w, cx| match event {
                InputEvent::Focus => input.select_all(w, cx),
                InputEvent::PressEnter { .. } => w.blur(cx),
                InputEvent::Change => {
                    if let Ok(n) = input.value().parse::<i32>()
                        && (min..=max).contains(&n)
                    {
                        on_change(n, cx);
                    }
                }
                InputEvent::Blur => cx.notify(),
            },
        )
        .detach();
        InputState::new(window, cx)
            .default_value(text.clone())
            .min(min.into())
            .max(max.into())
            .step(f64::from(step))
    });
    if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().as_ref() != text {
        input.update(cx, |input, cx| input.set_value(text, window, cx));
    }
    Control(
        div().w(NUMBER_WIDTH).child(
            NumberInput::new(&input)
                .small()
                .accessibility_label(t!(label).into_owned())
                .h(theme::CONTROL_HEIGHT)
                .suffix(hint(unit.to_owned(), cx).pl_1().flex_none()),
        ),
    )
}
