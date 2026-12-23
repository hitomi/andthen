use super::*;

use andthen_core::{DefaultSource, ParameterKind};
use uuid::Uuid;

struct Draft {
    language: bool,
    id: Uuid,
    kind: ParameterKind,
    fields: [Entity<InputState>; 3],
    options: Entity<TextareaState>,
}
pub(crate) struct DefinitionEditor(Vec<Draft>);
impl Draft {
    fn new(field: &ActionParameter, w: &mut Window, cx: &mut App) -> Self {
        let fields = [
            (field.label.clone(), label("显示名称", "Display name")),
            (field.key.clone(), label("参数标识", "Parameter key")),
            (
                field.default_value.clone(),
                label("默认值", "Default value"),
            ),
        ]
        .map(|(v, p)| cx.new(|cx| InputState::new(w, cx).placeholder(p).default_value(v)));
        Self {
            id: field.id,
            language: field.default_source == Some(DefaultSource::TargetLanguage),
            kind: field.kind,
            fields,
            options: cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(2, 5)
                    .placeholder(label("每行一个选项", "One choice per line"))
                    .default_value(field.options.join("\n"))
            }),
        }
    }
    fn value(&self, cx: &App) -> ActionParameter {
        let val = |i: usize| self.fields[i].read(cx).value().to_string();
        let choice = self.kind == ParameterKind::Choice;
        let options: Vec<String> = if choice {
            self.options
                .read(cx)
                .value()
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        } else {
            vec![]
        };
        let mut default_value = val(2);
        if choice && default_value.is_empty() {
            default_value = options.first().cloned().unwrap_or_default();
        }
        if self.kind == ParameterKind::Toggle && default_value.is_empty() {
            default_value = "false".into();
        }
        ActionParameter {
            id: self.id,
            key: val(1),
            label: val(0),
            kind: self.kind,
            options,
            default_value,
            default_source: (choice && self.language).then_some(DefaultSource::TargetLanguage),
        }
    }
}
impl DefinitionEditor {
    pub(crate) fn new(items: &[ActionParameter], w: &mut Window, cx: &mut App) -> Self {
        Self(items.iter().map(|field| Draft::new(field, w, cx)).collect())
    }
    pub(crate) fn focused(&self, w: &Window, cx: &App) -> Option<Editor> {
        if let Some(draft) = self
            .0
            .iter()
            .find(|d| d.kind == ParameterKind::Choice && d.options.focus_handle(cx).is_focused(w))
        {
            return Some(Editor::Area(draft.options.clone()));
        }
        self.0
            .iter()
            .flat_map(|d| &d.fields)
            .find(|f| f.focus_handle(cx).is_focused(w))
            .cloned()
            .map(Editor::Input)
    }
}

pub(crate) trait DefinitionHost: Sized + 'static {
    fn editor_ref(&self) -> Option<&DefinitionEditor>;
    fn editor_mut(&mut self) -> Option<&mut DefinitionEditor>;
    fn accepts_language(&self) -> bool {
        false
    }
    fn save_definitions(
        &mut self,
        values: Vec<ActionParameter>,
        w: &mut Window,
        cx: &mut Context<Self>,
    );
    fn definition_dialog(&self, card: Div, cx: &mut Context<Self>) -> Div {
        let Some(editor) = self.editor_ref() else {
            return card;
        };
        let mut list = stack().gap(px(9.)).w_full();
        for (i, draft) in editor.0.iter().enumerate() {
            let mut bar = row()
                .child(div().flex_1().child(Input::new(&draft.fields[0]).small()))
                .child(div().flex_1().child(Input::new(&draft.fields[1]).small()));
            for (dir, icon, tag, title) in [
                (-1, IconName::ArrowUp, "param-up", label("上移", "Move up")),
                (
                    1,
                    IconName::ArrowDown,
                    "param-down",
                    label("下移", "Move down"),
                ),
            ] {
                let j = i.wrapping_add_signed(dir);
                bar = bar.child(
                    tool((tag, i), icon, title)
                        .disabled(j >= editor.0.len())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(e) = s.editor_mut()
                                && i < e.0.len()
                                && j < e.0.len()
                            {
                                e.0.swap(i, j);
                                cx.notify();
                            }
                        })),
                );
            }
            bar = bar.child(
                tool(
                    ("param-delete", i),
                    IconName::Trash,
                    label("删除参数", "Remove"),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(e) = s.editor_mut()
                        && i < e.0.len()
                    {
                        e.0.remove(i);
                        cx.notify();
                    }
                })),
            );
            let mut types = row();
            for (tag, kind, title) in [
                ("text", ParameterKind::Text, label("文本", "Text")),
                ("choice", ParameterKind::Choice, label("下拉", "Choice")),
                ("toggle", ParameterKind::Toggle, label("开关", "Switch")),
            ] {
                types = types.child(
                    Button::new((tag, i))
                        .small()
                        .label(title)
                        .when(draft.kind == kind, |b| b.primary())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(field) = s.editor_mut().and_then(|e| e.0.get_mut(i))
                                && field.kind != kind
                            {
                                field.kind = kind;
                                field.fields[2].update(cx, |f, cx| f.set_value("", w, cx));
                                cx.notify();
                            }
                        })),
                );
            }
            types = types.child(div().flex_1());
            if self.accepts_language() && draft.kind == ParameterKind::Choice {
                types = types.child(
                    Button::new(("linked-language", i))
                        .small()
                        .ghost()
                        .icon(if draft.language {
                            IconName::Check
                        } else {
                            IconName::Circle
                        })
                        .label(label("目标语言", "Target language"))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(field) = s.editor_mut().and_then(|e| e.0.get_mut(i)) {
                                field.language = !field.language;
                                cx.notify();
                            }
                        })),
                );
            }
            if draft.kind == ParameterKind::Toggle {
                let checked = draft.fields[2].read(cx).value() == "true";
                let toggle = draft.fields[2].clone();
                types = types.child(label("默认开启", "On by default")).child(
                    gpui_component::switch::Switch::new(("default", i))
                        .small()
                        .checked(checked)
                        .on_change(cx.listener(move |_, value: &bool, w, cx| {
                            toggle.update(cx, |f, cx| f.set_value(value.to_string(), w, cx));
                            cx.notify();
                        })),
                );
            } else {
                types = types.child(
                    div()
                        .w(px(173.))
                        .child(Input::new(&draft.fields[2]).small()),
                );
            }
            list = list.child(
                stack()
                    .flex_shrink_0()
                    .rounded(px(10.))
                    .p(px(9.))
                    .gap(px(7.))
                    .bg(style::canvas(cx))
                    .child(bar)
                    .when(draft.kind == ParameterKind::Choice, |v| {
                        v.child(Textarea::new(&draft.options).small().w_full())
                    })
                    .child(types),
            );
        }
        if editor.0.is_empty() {
            list = list.child(if self.accepts_language() {
                label(
                    "添加参数后，可在提示词中插入 {{param.标识}}。",
                    "Add a parameter and insert {{param.key}} in your prompt.",
                )
            } else {
                label(
                    "添加参数后，可用 params.标识 读取本次输入。",
                    "Add a parameter and read its value with params.key.",
                )
            });
        }
        card.child(div().min_h_0().overflow_y_scrollbar().child(list))
            .child(
                row()
                    .child(
                        Button::new("add-param")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .label(label("添加参数", "Add parameter"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(editor) = s.editor_mut() {
                                    let field = Draft::new(
                                        &ActionParameter {
                                            id: Uuid::new_v4(),
                                            key: String::new(),
                                            label: String::new(),
                                            kind: ParameterKind::Text,
                                            options: Vec::new(),
                                            default_value: String::new(),
                                            default_source: None,
                                        },
                                        w,
                                        cx,
                                    );
                                    w.focus(&field.fields[0].focus_handle(cx), cx);
                                    editor.0.push(field);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("submit-params")
                            .small()
                            .primary()
                            .label(label("完成", "Done"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(editor) = s.editor_ref() {
                                    if editor
                                        .0
                                        .iter()
                                        .flat_map(|d| &d.fields)
                                        .any(|f| f.read(cx).is_composing())
                                        || editor
                                            .0
                                            .iter()
                                            .any(|d| d.options.read(cx).is_composing())
                                    {
                                        return;
                                    }
                                    let values: Vec<_> =
                                        editor.0.iter().map(|d| d.value(cx)).collect();
                                    s.save_definitions(values, w, cx);
                                }
                            })),
                    ),
            )
    }
}

impl DefinitionHost for Assistant {
    fn editor_ref(&self) -> Option<&DefinitionEditor> {
        self.definitions.as_ref()
    }
    fn editor_mut(&mut self) -> Option<&mut DefinitionEditor> {
        self.definitions.as_mut()
    }
    fn save_definitions(
        &mut self,
        values: Vec<ActionParameter>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if values == self.data.definitions {
            self.dismiss(w, cx);
        } else {
            self.issue_hidden = false;
            self.script_command(ScriptCommand::Definitions(values), cx);
            cx.notify();
        }
    }
}
type Inputs = HashMap<String, Entity<InputState>>;
type Options = HashMap<String, String>;
pub(crate) fn populate(
    fields: &[Field],
    inputs: &mut Inputs,
    options: &mut Options,
    w: &mut Window,
    cx: &mut App,
) {
    for field in fields {
        if field.options.is_empty() {
            inputs
                .entry(field.key.clone())
                .or_insert_with(|| cx.new(|cx| InputState::new(w, cx).default_value(&field.value)));
        } else {
            options
                .entry(field.key.clone())
                .or_insert_with(|| field.value.clone());
        }
    }
}

pub(crate) trait ArgumentHost: Sized + 'static {
    fn arguments(&self) -> (&[Field], &Inputs, &Options);
    fn options_mut(&mut self) -> &mut Options;
    fn argument_values(&self, cx: &App) -> Option<HashMap<String, String>> {
        let mut values = HashMap::new();
        for field in self.arguments().0 {
            if let Some(input) = self.arguments().1.get(&field.key) {
                if input.read(cx).is_composing() {
                    return None;
                }
                values.insert(field.key.clone(), input.read(cx).value().to_string());
            } else if let Some(choice) = self.arguments().2.get(&field.key) {
                values.insert(field.key.clone(), choice.clone());
            }
        }
        Some(values)
    }
    fn argument_json(&self, cx: &App) -> Option<String> {
        serde_json::to_string(&self.argument_values(cx)?).ok()
    }
    fn parameters(&self, cx: &mut Context<Self>) -> Div {
        let mut view = stack().gap(px(5.)).w_full().px(px(4.));
        for field in self.arguments().0 {
            let mut line = row()
                .h(px(33.))
                .flex_shrink_0()
                .child(flex_text(field.label.clone()));
            if let Some(editor) = self.arguments().1.get(&field.key) {
                line = line.child(div().w(relative(0.6)).child(Input::new(editor).small()));
            } else {
                let key = field.key.clone();
                let choices = field.options.clone();
                let current = self.arguments().2.get(&key).cloned().unwrap_or_default();
                let value = choices
                    .iter()
                    .find(|(id, _)| *id == current)
                    .map_or("", |(_, label)| label.as_str());
                let weak = cx.weak_entity();
                line = line.child(
                    Button::new(SharedString::from(format!("choice-{key}")))
                        .small()
                        .label(clipped(value, 15))
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for (id, title) in &choices {
                                let (weak, key, pick) = (weak.clone(), key.clone(), id.clone());
                                menu = menu.item(
                                    PopupMenuItem::new(title.clone())
                                        .checked(current == *id)
                                        .on_click(move |_, _, cx| {
                                            let _ = weak.update(cx, |s, cx| {
                                                s.options_mut().insert(key.clone(), pick.clone());
                                                cx.notify();
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                );
            }
            view = view.child(line);
        }
        view
    }
}
impl ArgumentHost for Assistant {
    fn arguments(&self) -> (&[Field], &Inputs, &Options) {
        (&self.data.fields, &self.fields, &self.options)
    }
    fn options_mut(&mut self) -> &mut Options {
        &mut self.options
    }
}
