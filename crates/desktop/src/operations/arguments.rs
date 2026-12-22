//! The operation menu and the assistant use the same parameter controls.
use super::*;
use crate::assistant::{
    Choice as OptionItem, Field,
    definitions::{self, ArgumentHost},
};
use andthen_core::{ActionParameter, ParameterKind};
use gpui_component::{
    Disableable, Sizable,
    button::{Button, ButtonVariants},
    input::InputState,
};

pub(super) struct Values(pub HashMap<String, String>);
pub(super) struct Form {
    tasks: Rc<Tasks>,
    pub choice: Choice,
    fields: Vec<Field>,
    inputs: HashMap<String, Entity<InputState>>,
    options: HashMap<String, String>,
}
impl EventEmitter<Values> for Form {}
impl ArgumentHost for Form {
    fn arguments(
        &self,
    ) -> (
        &[Field],
        &HashMap<String, Entity<InputState>>,
        &HashMap<String, String>,
    ) {
        (&self.fields, &self.inputs, &self.options)
    }
    fn options_mut(&mut self) -> &mut HashMap<String, String> {
        &mut self.options
    }
}

impl Form {
    pub(super) fn new(
        tasks: Rc<Tasks>,
        choice: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let fields = choice.parameters().iter().map(field).collect::<Vec<_>>();
        let mut inputs = HashMap::new();
        let mut options = HashMap::new();
        definitions::populate(&fields, &mut inputs, &mut options, window, cx);
        for input in inputs.values() {
            crate::lifecycle::watch_library_input(input, InputState::is_composing, cx);
            cx.observe(input, |_, _, cx| cx.notify()).detach();
        }
        if let Some(input) = fields.iter().find_map(|f| inputs.get(&f.id)) {
            window.focus(&input.focus_handle(cx), cx);
        }
        Self {
            tasks,
            choice: choice.clone(),
            fields,
            inputs,
            options,
        }
    }
}

fn field(parameter: &ActionParameter) -> Field {
    let item = |id: &str, name: &str| OptionItem {
        id: id.into(),
        label: name.into(),
        enabled: true,
    };
    let options = match parameter.kind {
        ParameterKind::Text => vec![],
        ParameterKind::Toggle => vec![
            item("true", label("开启", "On")),
            item("false", label("关闭", "Off")),
        ],
        ParameterKind::Choice => parameter.options.iter().map(|key| item(key, key)).collect(),
    };
    Field {
        id: parameter.key.clone(),
        label: parameter.label.clone(),
        value: parameter.default_value.clone(),
        options,
    }
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self
            .argument_values(cx)
            .map(|values| self.tasks.preflight_choice(&self.choice, &values));
        let body = div();
        #[cfg(feature = "operation-probe")]
        let body = super::probe::measure(body, 2, "submit");
        body.flex()
            .flex_col()
            .gap_3()
            .child(self.choice.label(crate::english()).to_owned())
            .child(self.parameters(cx))
            .when_some(
                match &status {
                    Some(Status::Unavailable(why) | Status::Forbidden(why)) => {
                        Some(view::reason(*why))
                    }
                    _ => None,
                },
                |body, message| body.child(div().text_sm().child(message)),
            )
            .child(
                Button::new("submit-operation")
                    .primary()
                    .small()
                    .disabled(status != Some(Status::Ready))
                    .label(label("运行", "Run"))
                    .on_click(cx.listener(|form, _, _, cx| {
                        if let Some(values) = form.argument_values(cx) {
                            cx.emit(Values(values));
                        }
                    })),
            )
    }
}

impl Panel {
    pub(crate) fn focused_input(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        self.form
            .as_ref()?
            .read(cx)
            .inputs
            .values()
            .find(|field| field.focus_handle(cx).is_focused(window))
            .cloned()
    }
}
