use super::{Control, NUMBER_WIDTH, hint};
use crate::ui::theme;
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{InputEvent, InputState, NumberInput, NumberInputEvent},
};
use rust_i18n::t;
use std::{cell::Cell, rc::Rc};

pub(in crate::ui) fn number(
    (id, label): (impl Into<ElementId>, &'static str),
    value: i32,
    (min, max, step): (i32, i32, i32),
    unit: &str,
    on_change: impl Fn(i32, &mut App) + Copy + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Control {
    let text = value.to_string();
    let input = window.use_keyed_state(id, cx, |window, cx: &mut Context<InputState>| {
        let edited = Rc::new(Cell::new(false));
        let typed = edited.clone();
        cx.subscribe_in(
            &cx.entity(),
            window,
            move |input, _, event: &InputEvent, w, cx| match event {
                InputEvent::Focus => input.select_all(w, cx),
                InputEvent::Change => typed.set(true),
                InputEvent::PressEnter { .. } => w.blur(cx),
                InputEvent::Blur => {
                    if typed.take()
                        && let Ok(n) = input.value().parse::<i32>()
                        && (min..=max).contains(&n)
                    {
                        on_change(n, cx);
                    }
                }
            },
        )
        .detach();
        // Kit emits Step separately in controlled mode. Keep +/- immediate.
        let mut input = InputState::new(window, cx)
            .default_value(text.clone())
            .min(min.into())
            .max(max.into());
        input.set_step(None, window, cx);
        cx.subscribe_in(
            &cx.entity(),
            window,
            move |input, _, &NumberInputEvent::Step(action), w, cx| {
                if let Some(next) = gpui_base::step_value(
                    &input.value(),
                    action,
                    step.into(),
                    Some(min.into()),
                    Some(max.into()),
                ) && let Ok(n) = next.parse::<i32>()
                {
                    edited.set(false);
                    input.set_value(next, w, cx);
                    on_change(n, cx);
                }
            },
        )
        .detach();
        input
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
