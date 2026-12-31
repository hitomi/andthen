use super::{MENU_HEIGHT, code_language, inline_editor, variables};
use crate::ui::{
    components::{dropdown::dropdown_menu, form, icon_button, icon_menu},
    theme::{self, Typography},
};
use andthen_next::actions::{Credentials, Definitions, Field, FieldType, Values};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable,
    button::Button,
    form::{field, v_form},
    h_flex,
    input::{
        AnyInputState, Editor, Input, InputEvent, InputState, NumberInput, Textarea, TextareaState,
    },
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
    spinner::Spinner,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use serde_json::Value;

pub(super) struct Submit;
impl EventEmitter<Submit> for Fields {}
impl EventEmitter<InputEvent> for Fields {}

type Suggest = dyn Fn(String, &Values, Credentials, &mut App) -> Task<anyhow::Result<Vec<String>>>;

pub(super) struct Fields {
    rows: Vec<Row>,
    runtime: bool,
    suggest: Box<Suggest>,
    variable_revision: u64,
}

struct Row {
    name: String,
    stored: Option<uuid::Uuid>,
    field: Field,
    control: Control,
    binding: Option<Value>,
    choices: Option<Vec<String>>,
    loading: Option<Task<()>>,
    error: Option<String>,
}

enum Control {
    Text(AnyInputState),
    Switch(bool),
    Select(String),
}

fn field_text(literal: &Value) -> String {
    match literal {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

fn suggestions(field: &Field) -> Option<&str> {
    match field.kind {
        FieldType::Text | FieldType::Secret | FieldType::Select => field
            .suggestions
            .as_deref()
            .filter(|name| !name.trim().is_empty()),
        _ => None,
    }
}

impl Row {
    fn replace_key(&mut self, window: &mut Window, cx: &mut App) {
        if self.stored.take().is_some()
            && let Control::Text(AnyInputState::Input(input)) = &self.control
        {
            input.update(cx, |input, cx| {
                input.set_placeholder(self.field.placeholder.text(), window, cx)
            });
        }
    }

    fn value(&self, cx: &App) -> (String, Value) {
        let value = match &self.control {
            _ if let Some(binding) = &self.binding => binding.clone(),
            Control::Switch(on) => Value::Bool(*on),
            Control::Select(value) => Value::String(value.clone()),
            Control::Text(input) if self.stored.is_some() && input.value(cx).is_empty() => {
                Value::Null
            }
            Control::Text(input) => Value::String(input.value(cx).to_string()),
        };
        (self.name.clone(), value)
    }

    fn compatible(&self, defs: &Definitions) -> bool {
        defs.get(&self.name)
            .is_some_and(|f| f.kind == self.field.kind)
    }

    fn changed(&self, saved: &Values, cx: &App) -> bool {
        let original = saved.get(&self.name).unwrap_or(&self.field.default);
        match &self.control {
            _ if let Some(binding) = &self.binding => binding != original,
            _ if original.is_object() => true,
            _ if self.field.kind == FieldType::Secret
                && original.is_null()
                && saved.contains_key(&self.name) =>
            {
                !self.value(cx).1.is_null()
            }
            Control::Switch(on) => *on != original.as_bool().unwrap_or_default(),
            Control::Select(value) => *value != field_text(original),
            Control::Text(input) => input.value(cx).as_ref() != field_text(original),
        }
    }
}

impl Fields {
    pub(super) fn new(
        defs: &Definitions,
        values: &Values,
        credentials: Option<&Credentials>,
        window: &mut Window,
        cx: &mut Context<Self>,
        suggest: impl Fn(String, &Values, Credentials, &mut App) -> Task<anyhow::Result<Vec<String>>>
        + 'static,
    ) -> Self {
        let runtime = credentials.is_none();
        let dynamic = defs.values().any(|field| suggestions(field).is_some());
        let mut rows = Vec::with_capacity(defs.len());
        for (name, field) in defs {
            let value = values.get(name).unwrap_or(&field.default);
            let binding = value
                .get("ref")
                .and_then(Value::as_str)
                .map(|_| value.clone());
            let literal = if binding.is_some() {
                &field.default
            } else {
                value
            };
            let stored = credentials
                .and_then(|keys| keys.get(name))
                .copied()
                .filter(|_| field.kind == FieldType::Secret && value.is_null());
            let text = field_text(literal);
            let language = match field.kind {
                FieldType::Template => Some("jinja"),
                FieldType::Textarea => field.language.as_deref().and_then(code_language),
                _ => None,
            };
            let control = match field.kind {
                FieldType::Switch => Control::Switch(literal.as_bool().unwrap_or(false)),
                FieldType::Select => Control::Select(text),
                _ if let Some(language) = language => Control::Text(
                    cx.new(|cx| {
                        inline_editor(language, window, cx)
                            .placeholder(field.placeholder.text())
                            .default_value(text)
                    })
                    .into(),
                ),
                FieldType::Textarea => Control::Text(
                    cx.new(|cx| {
                        let input = TextareaState::new(window, cx);
                        if runtime {
                            input.rows(4)
                        } else {
                            input.auto_grow(3, 4)
                        }
                        .soft_wrap(true)
                        .placeholder(field.placeholder.text())
                        .default_value(text)
                    })
                    .into(),
                ),
                _ => {
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .masked(field.kind == FieldType::Secret)
                            .placeholder(if stored.is_some() {
                                t!("actions.saved_key").into_owned()
                            } else {
                                field.placeholder.text()
                            })
                            .default_value(text)
                    });
                    let i = rows.len();
                    cx.subscribe_in(
                        &input,
                        window,
                        move |this, _, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. }) {
                                cx.emit(Submit);
                            } else if matches!(event, InputEvent::Change) {
                                this.rows[i].replace_key(window, cx);
                            }
                        },
                    )
                    .detach();
                    Control::Text(input.into())
                }
            };
            if (!runtime || dynamic)
                && let Control::Text(input) = &control
            {
                match input {
                    AnyInputState::Input(input) => cx.subscribe(input, Self::edited),
                    AnyInputState::Textarea(input) => cx.subscribe(input, Self::edited),
                    AnyInputState::Editor(input) => cx.subscribe(input, Self::edited),
                    AnyInputState::Otp(_) => unreachable!("Scripts have no OTP fields"),
                }
                .detach();
            }
            rows.push(Row {
                name: name.clone(),
                stored,
                field: field.clone(),
                control,
                binding,
                choices: None,
                loading: None,
                error: None,
            });
        }
        Self {
            rows,
            runtime,
            suggest: Box::new(suggest),
            variable_revision: 0,
        }
    }

    pub(super) fn values(&self, cx: &App) -> Values {
        self.rows.iter().map(|row| row.value(cx)).collect()
    }

    /// Overlay only controls that still match. Newly restored fields keep their saved values.
    pub(super) fn apply(
        &self,
        defs: &Definitions,
        values: &mut Values,
        keys: &mut Credentials,
        cx: &App,
    ) {
        for row in self.rows.iter().filter(|row| row.compatible(defs)) {
            let (name, value) = row.value(cx);
            if let Some(id) = row.stored
                && value.is_null()
            {
                keys.entry(name.clone()).or_insert(id);
            } else {
                keys.remove(&name);
            }
            values.insert(name, value);
        }
    }

    pub(super) fn values_for(&self, defs: &Definitions, cx: &App) -> Values {
        self.rows
            .iter()
            .filter(|row| row.compatible(defs))
            .map(|row| row.value(cx))
            .collect()
    }

    pub(super) fn changed_from(&self, saved: &Values, cx: &App) -> bool {
        self.rows.iter().any(|row| row.changed(saved, cx))
    }

    pub(super) fn would_lose_edits(&self, saved: &Values, next: &Definitions, cx: &App) -> bool {
        self.rows
            .iter()
            .any(|row| !row.compatible(next) && row.changed(saved, cx))
    }

    // Rebuild a draft only when its field declarations changed.
    pub(super) fn schema_changed(&self, defs: &Definitions) -> bool {
        !self.rows.iter().map(|r| (&r.name, &r.field)).eq(defs)
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        for row in &self.rows {
            if let Control::Text(input) = &row.control
                && row.binding.is_none()
            {
                window.focus(&input.focus_handle(cx), cx);
                break;
            }
        }
    }

    fn edited<T: 'static>(&mut self, _: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            cx.emit(InputEvent::Change);
            if self
                .rows
                .iter()
                .any(|row| row.loading.is_some() || row.error.is_some() || row.choices.is_some())
            {
                self.clear_suggestions(None);
                cx.notify();
            }
        }
    }

    fn changed(&mut self, keep: Option<usize>, cx: &mut Context<Self>) {
        self.clear_suggestions(keep);
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    // A provider can read every field. Selecting a suggestion keeps its own menu.
    fn clear_suggestions(&mut self, keep: Option<usize>) {
        for (index, row) in self.rows.iter_mut().enumerate() {
            row.loading = None;
            row.error = None;
            if Some(index) != keep {
                row.choices = None;
            }
        }
    }

    fn refresh(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(export) = suggestions(&self.rows[i].field).map(str::to_owned) else {
            return;
        };
        let values = self.values(cx);
        let revision = super::variable_revision(cx);
        let keys = self
            .rows
            .iter()
            .filter_map(|row| {
                let id = row.stored?;
                values[&row.name].is_null().then(|| (row.name.clone(), id))
            })
            .collect();
        let request = (self.suggest)(export, &values, keys, cx);
        let row = &mut self.rows[i];
        row.error = None;
        row.choices = None;
        row.loading = Some(cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                this.rows[i].loading = None;
                cx.notify();
                if revision != super::variable_revision(cx) || this.values(cx) != values {
                    return;
                }
                let row = &mut this.rows[i];
                match result {
                    Ok(items) if items.is_empty() => {
                        row.error = Some(t!("actions.no_options").into_owned())
                    }
                    Ok(items) => row.choices = Some(items),
                    Err(error) => row.error = Some(error.to_string()),
                }
            });
        }));
        cx.notify();
    }

    fn menu(
        i: usize,
        binding: bool,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let view = cx.weak_entity();
        move |menu, _, cx| {
            let Some(fields) = view.upgrade() else {
                return menu;
            };
            let row = &fields.read(cx).rows[i];
            let mut menu = menu.scrollable(true).max_h(MENU_HEIGHT);
            if binding {
                let secret = row.field.kind == FieldType::Secret;
                let bindings = variables(cx)
                    .iter()
                    .filter(|(_, v)| !v.secret || secret)
                    .map(|(name, var)| (name.clone(), Some(var.binding(name))));
                let literal = (t!("actions.literal").into_owned(), None);
                for (title, binding) in std::iter::once(literal).chain(bindings) {
                    let view = view.clone();
                    let item = PopupMenuItem::new(title).checked(binding == row.binding);
                    menu = menu.item(item.on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| {
                            if binding.is_some() {
                                this.rows[i].replace_key(window, cx);
                            }
                            this.rows[i].binding = binding.clone();
                            this.changed(None, cx);
                        });
                    }));
                }
            } else {
                let options = row.choices.as_ref().unwrap_or(&row.field.options);
                if options.is_empty() {
                    return menu.label(t!("actions.no_options").into_owned());
                }
                for option in options {
                    let view = view.clone();
                    let value = option.clone();
                    let selected = matches!(&row.control, Control::Select(v) if v == option);
                    let item = PopupMenuItem::new(option.clone()).checked(selected);
                    menu = menu.item(item.on_click(move |_, w, cx| {
                        let _ = view.update(cx, |this, cx| {
                            match &mut this.rows[i].control {
                                Control::Select(selected) => *selected = value.clone(),
                                Control::Text(AnyInputState::Input(input)) => input
                                    .update(cx, |input, cx| input.set_value(value.clone(), w, cx)),
                                _ => return,
                            }
                            this.changed(Some(i), cx);
                        });
                    }));
                }
            }
            menu
        }
    }

    fn control(&self, i: usize, label: &str, cx: &Context<Self>) -> AnyElement {
        let row = &self.rows[i];
        if let Some(binding) = &row.binding {
            let name = binding["ref"].as_str().unwrap_or_default();
            return Button::new(("variable", i))
                .small()
                .w_full()
                .icon(IconName::Variable)
                .accessibility_label(format!("{label}  {name}"))
                .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                .dropdown_caret(true)
                .dropdown_menu(Self::menu(i, true, cx))
                .into_any_element();
        }
        let label = label.to_owned();
        match &row.control {
            Control::Switch(on) => Switch::new(("switch", i))
                .small()
                .color(cx.theme().blue)
                .accessibility_label(label)
                .checked(*on)
                .on_change(cx.listener(move |this, value, _, cx| {
                    this.rows[i].control = Control::Switch(*value);
                    this.changed(None, cx);
                }))
                .into_any_element(),
            Control::Select(value) => dropdown_menu(
                ("select", i),
                &label,
                if value.is_empty() {
                    t!("actions.choose").into_owned()
                } else {
                    value.clone()
                },
                None,
                Self::menu(i, false, cx),
            )
            .into_any_element(),
            Control::Text(AnyInputState::Textarea(input)) => {
                Textarea::new(input).aria_label(label).into_any_element()
            }
            Control::Text(AnyInputState::Editor(input)) => {
                let rows = if self.runtime {
                    8
                } else {
                    input.read(cx).display_map().wrap_row_count().clamp(3, 8)
                };
                Editor::new(input)
                    .type_style(theme::BODY)
                    .h(theme::BODY.metrics().1 * rows as f32 + cx.theme().spacing_tokens().lg)
                    .aria_label(label)
                    .into_any_element()
            }
            Control::Text(AnyInputState::Input(input)) if row.field.kind == FieldType::Number => {
                NumberInput::new(input)
                    .accessibility_label(label)
                    .into_any_element()
            }
            Control::Text(AnyInputState::Input(input)) => Input::new(input)
                .when(!self.runtime, |input| input.small())
                .aria_label(label)
                .when(
                    row.choices.is_some() || !row.field.options.is_empty(),
                    |input| {
                        input.suffix(icon_menu(
                            ("choices", i),
                            IconName::ChevronDown,
                            t!("actions.choose").into_owned(),
                            Self::menu(i, false, cx),
                        ))
                    },
                )
                .into_any_element(),
            Control::Text(AnyInputState::Otp(_)) => unreachable!("Scripts have no OTP fields"),
        }
    }

    fn tools(&self, i: usize, cx: &Context<Self>) -> Div {
        let row = &self.rows[i];
        let mut group = h_flex().flex_none().gap_1();
        if row.binding.is_some() {
            return group;
        }
        if row.stored.is_some() && row.value(cx).1.is_null() {
            group = group.child(icon_button(
                ("clear-key", i),
                IconName::X,
                t!("actions.clear_key").into_owned(),
                cx.listener(move |this, _, w, cx| {
                    this.rows[i].replace_key(w, cx);
                    this.changed(None, cx);
                }),
            ));
        }
        if row.loading.is_some() {
            group = group.child(Spinner::new());
        } else if suggestions(&row.field).is_some() {
            group = group.child(icon_button(
                ("refresh", i),
                IconName::RefreshCw,
                t!("actions.refresh_options").into_owned(),
                cx.listener(move |this, _, _, cx| this.refresh(i, cx)),
            ));
        }
        if !self.runtime
            && variables(cx)
                .values()
                .any(|v| !v.secret || row.field.kind == FieldType::Secret)
        {
            group = group.child(icon_menu(
                ("bind", i),
                IconName::Variable,
                t!("actions.bind_variable").into_owned(),
                Self::menu(i, true, cx),
            ));
        }
        group
    }
}

impl Render for Fields {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let revision = super::variable_revision(cx);
        if revision != self.variable_revision {
            self.variable_revision = revision;
            self.clear_suggestions(None);
        }
        let rows = self.rows.iter().enumerate().map(|(i, row)| {
            let mut label = row.field.label.text();
            if label.is_empty() {
                label = row.name.clone();
            }
            let hint = row.field.hint.text();
            let control = self.control(i, &label, cx);
            (
                row,
                label,
                (!hint.is_empty()).then_some(hint),
                control,
                self.tools(i, cx),
            )
        });
        if self.runtime {
            return v_form()
                .children(rows.map(|(row, label, hint, control, tools)| {
                    field()
                        .label(label)
                        .child(
                            h_flex()
                                .gap_1()
                                .w_full()
                                .child(div().min_w_0().flex_1().child(control))
                                .child(tools),
                        )
                        .when_some(hint, |field, hint| field.description(hint))
                        .when_some(row.error.clone(), |field, error| field.error(error))
                }))
                .into_any_element();
        }
        let settings = rows.map(|(row, label, hint, control, tools)| {
            let title = h_flex()
                .gap_1()
                .child(div().flex_1().min_w_0().child(label))
                .child(tools);
            let stacked = matches!(row.field.kind, FieldType::Textarea | FieldType::Template)
                && row.binding.is_none();
            let compact = matches!(row.control, Control::Select(_) | Control::Switch(_))
                && row.binding.is_none();
            let control = div()
                .min_w_0()
                .when(!stacked && !compact, |d| {
                    d.flex_1().flex_basis(theme::CONTROL_WIDTH)
                })
                .child(control)
                .when_some(row.error.clone(), |d, error| {
                    d.child(
                        div()
                            .type_style(theme::DESCRIPTION)
                            .text_color(cx.theme().danger)
                            .child(error),
                    )
                });
            form::editor_row(title, hint, control, stacked, cx)
        });
        form::rows(settings, cx).into_any_element()
    }
}
