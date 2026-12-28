use crate::ui::editor::{Editor, tools::properties::Unit};
use crate::ui::theme;
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{InputEvent, InputState, NumberInput},
};
use std::rc::Rc;

const FIELD_WIDTH: Pixels = px(166.);
const SUFFIX_WIDTH: Pixels = px(64.);

#[derive(Default)]
struct Scrub {
    start: Pixels,
    value: f32,
}

type SetNumber = Rc<dyn Fn(&mut Editor, f32, &mut Context<Editor>)>;

#[derive(IntoElement)]
pub(in crate::ui::editor) struct NumberField {
    pub editor: Entity<Editor>,
    pub id: &'static str,
    pub value: f32,
    pub limits: (f32, f32, f32),
    pub unit: Unit,
    pub prefix: Option<AnyElement>,
    pub set: SetNumber,
}

impl RenderOnce for NumberField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            editor,
            id,
            value,
            limits,
            set,
            prefix,
            unit,
        } = self;
        let narrow = prefix.is_some();
        let (min, max, step) = limits;
        let scale = unit.scale();
        let units = step * scale;
        let text = unit.format(value);
        let input = window.use_keyed_state(
            (ElementId::from("editor-number"), id),
            cx,
            |window, cx: &mut Context<InputState>| {
                let apply = set.clone();
                let target = editor.clone();

                cx.subscribe_in(
                    &cx.entity(),
                    window,
                    move |input, _, event: &InputEvent, w, cx| match event {
                        InputEvent::Focus => input.select_all(w, cx),
                        InputEvent::PressEnter { .. } => w.blur(cx),
                        InputEvent::Change => {
                            if let Ok(n) = input.value().parse::<f32>()
                                && n.is_finite()
                            {
                                let value = unit.normalize(n).clamp(min, max);
                                target.update(cx, |e, cx| apply(e, value, cx));
                            }
                        }
                        InputEvent::Blur => target.update(cx, |e, _| e.end_edit()),
                    },
                )
                .detach();
                InputState::new(window, cx)
                    .default_value(text.clone())
                    .min((min * scale) as f64)
                    .max((max * scale) as f64)
                    .step((units as f64 * 100.).round() / 100.)
            },
        );
        if !input.focus_handle(cx).is_focused(window) && input.read(cx).value().as_ref() != text {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let field = input.entity_id();
        // GPUI starts a drag only after its threshold, possibly in a later frame.
        let scrub = window.use_keyed_state(("scrub", field), cx, |_, _| Scrub::default());
        let pressed = scrub.clone();
        let title = super::label(id);
        let label = div()
            .id(("adjust", field))
            .flex_1()
            .cursor(CursorStyle::ResizeLeftRight)
            .child(title.clone())
            .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                pressed.write(
                    cx,
                    Scrub {
                        start: e.position.x,
                        value,
                    },
                );
                w.blur(cx);
            })
            .on_drag(scrub.clone(), |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(move |e: &DragMoveEvent<Entity<Scrub>>, _, cx| {
                if e.drag(cx) != &scrub {
                    return;
                }
                let drag = scrub.read(cx);
                let delta = f32::from(e.event.position.x - drag.start);
                let next = unit.advance(drag.value, delta, limits);
                editor.update(cx, |e, cx| set(e, next, cx));
            });
        div()
            .flex()
            .w_full()
            .items_center()
            .h(theme::CONTROL_HEIGHT)
            .flex_shrink_0()
            .child(label)
            .child(
                div()
                    .w(FIELD_WIDTH)
                    .flex()
                    .items_center()
                    .justify_between()
                    .when_some(prefix, |d, p| d.child(p))
                    .child(
                        div()
                            .w(if narrow { SUFFIX_WIDTH } else { FIELD_WIDTH })
                            .child(
                                NumberInput::new(&input)
                                    .small()
                                    .stepper(false)
                                    .accessibility_label(title)
                                    .when_some(unit.suffix(), |n, suffix| n.suffix(suffix)),
                            ),
                    ),
            )
    }
}
