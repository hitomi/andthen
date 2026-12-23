use super::*;
use crate::assistant::{
    Choice, Field,
    definitions::{ArgumentHost, Definition, DefinitionEditor, DefinitionHost, populate},
};

use andthen_application::{
    editor::{Action, View},
    workspace::DesktopWorkspace,
};
use andthen_core::ParameterKind;
use gpui_component::ElementExt;

fn insert_text(editor: &Entity<TextareaState>, text: &str, w: &mut Window, cx: &mut App) {
    if editor.read(cx).is_composing() {
        return;
    }
    w.focus(&editor.focus_handle(cx), cx);
    editor.update(cx, |field, cx| field.replace(text.to_owned(), w, cx));
}

#[derive(Default)]
pub(super) struct ActionsSnapshot {
    definitions: Vec<Definition>,
    fields: Vec<Field>,
    targets: Vec<Choice>,
    model: String,
    preview: String,
    parameter_issue: String,
    items: Vec<Action>,
    variables: Vec<String>,
    id: String,
    name: String,
    body: String,
    input: String,
    output: Option<String>,
    script_state: Option<String>,
    can_restore: bool,
    issue: String,
    dirty: bool,
    enabled: bool,
    script: bool,
    saved: bool,
    running: bool,
    pinned: bool,
}

impl From<View> for ActionsSnapshot {
    fn from(view: View) -> Self {
        let choice = |(id, label)| Choice {
            id,
            label,
            enabled: true,
        };
        Self {
            items: view.items,
            definitions: view
                .definitions
                .into_iter()
                .map(|field| Definition {
                    id: field.id.to_string(),
                    key: field.key,
                    label: field.label,
                    kind: match field.kind {
                        ParameterKind::Choice => "choice",
                        ParameterKind::Text => "text",
                        ParameterKind::Toggle => "toggle",
                    }
                    .into(),
                    options: field.options,
                    default_value: field.default_value,
                    default_source: field.default_source.map(|_| "targetLanguage".into()),
                })
                .collect(),
            fields: view
                .fields
                .into_iter()
                .map(|field| Field {
                    id: field.key,
                    label: field.label,
                    value: field.value,
                    options: field.options.into_iter().map(choice).collect(),
                })
                .collect(),
            targets: view.targets.into_iter().map(choice).collect(),
            model: view.model,
            preview: view.preview,
            parameter_issue: view.parameter_issue,
            variables: view.variables,
            id: view.id,
            name: view.name,
            body: view.body,
            input: view.input,
            output: view.output,
            script_state: view.script_state,
            can_restore: view.can_restore,
            issue: view.issue,
            dirty: view.dirty,
            enabled: view.enabled,
            script: view.script,
            saved: view.saved,
            running: view.running,
            pinned: view.pinned,
        }
    }
}

pub(super) struct Actions {
    data: ActionsSnapshot,
    name: Entity<InputState>,
    body: Entity<TextareaState>,
    input: Entity<TextareaState>,
    output: Entity<TextareaState>,
    scroll: ScrollHandle,
    reveal: bool,
    trial: bool,
    composing: bool,
    focus: FocusHandle,
    definitions: Option<DefinitionEditor>,
    fields: HashMap<String, Entity<InputState>>,
    options: HashMap<String, String>,
}

impl Actions {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let name =
            cx.new(|cx| InputState::new(w, cx).placeholder(label("操作名称", "Action name")));
        let body = cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true).rows(9));
        let input = cx.new(|cx| {
            TextareaState::new(w, cx)
                .soft_wrap(true)
                .rows(3)
                .placeholder(label("输入一段文字试运行…", "Test with sample text…"))
        });
        crate::lifecycle::watch_library_input(&name, InputState::is_composing, cx);
        cx.observe(&name, |s, _, cx| s.sync_composition(cx))
            .detach();
        cx.subscribe_in(&name, w, |s, field, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) && !field.read(cx).is_composing() {
                s.sync_composition(cx);
                send("action.name", &s.data.id, &field.read(cx).value())
            }
        })
        .detach();
        for (field, op) in [(&body, "action.body"), (&input, "action.input")] {
            crate::lifecycle::watch_library_input(field, TextareaState::is_composing, cx);
            cx.observe(field, |s, _, cx| s.sync_composition(cx))
                .detach();
            cx.subscribe_in(field, w, move |s, field, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && !field.read(cx).is_composing() {
                    s.sync_composition(cx);
                    send(op, &s.data.id, &field.read(cx).value())
                }
            })
            .detach();
        }
        Self {
            data: ActionsSnapshot::default(),
            name,
            body,
            input,
            output: cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true)),
            scroll: ScrollHandle::new(),
            reveal: false,
            trial: false,
            composing: false,
            focus: cx.focus_handle(),
            definitions: None,
            fields: HashMap::new(),
            options: HashMap::new(),
        }
    }

    fn sync_composition(&mut self, cx: &App) {
        let marked = self.name.read(cx).is_composing()
            || self.body.read(cx).is_composing()
            || self.input.read(cx).is_composing();
        if marked != self.composing && !self.data.id.is_empty() {
            self.composing = marked;
            send(
                "action.composition",
                &self.data.id,
                if marked { "1" } else { "0" },
            );
        }
    }

    pub(super) fn apply(&mut self, data: ActionsSnapshot, w: &mut Window, cx: &mut Context<Self>) {
        if data.id.is_empty() && self.data.id.is_empty() && data.items.is_empty() {
            return;
        }
        let changed = data.id != self.data.id;
        if changed {
            self.composing = false;
        }
        self.reveal |= changed;
        if changed || data.definitions != self.data.definitions {
            if self.definitions.take().is_some() || self.trial {
                w.focus(&self.focus, cx);
            }
            self.trial = false;
            self.fields.clear();
            self.options.clear();
        }
        if changed || !self.name.focus_handle(cx).is_focused(w) && data.name != self.data.name {
            self.name
                .update(cx, |f, cx| f.set_value(data.name.clone(), w, cx));
        }
        for (editor, new, old) in [
            (&self.body, &data.body, &self.data.body),
            (&self.input, &data.input, &self.data.input),
        ] {
            if changed || (!editor.focus_handle(cx).is_focused(w) && old != new) {
                editor.update(cx, |f, cx| f.set_value(new.clone(), w, cx));
            }
        }
        if changed || data.script_state != self.data.script_state || data.output != self.data.output
        {
            self.output.update(cx, |field, cx| {
                field.set_value(data.output.clone().unwrap_or_default(), w, cx);
            });
        }
        if changed && !data.saved && !data.id.is_empty() {
            w.focus(&self.name.focus_handle(cx), cx);
        }
        self.data = data;
        cx.notify();
    }

    pub(super) fn current_id(&self) -> &str {
        &self.data.id
    }
    pub(super) fn focused_editor(&self, w: &Window, cx: &App) -> Option<super::Editor> {
        if let Some(editor) = &self.definitions {
            return editor.focused(w, cx);
        }
        if self.trial {
            return self
                .fields
                .values()
                .find(|e| e.focus_handle(cx).is_focused(w))
                .cloned()
                .map(Editor::Input);
        }
        if self.name.focus_handle(cx).is_focused(w) {
            return Some(super::Editor::Input(self.name.clone()));
        }
        [&self.body, &self.input]
            .into_iter()
            .find(|e| e.focus_handle(cx).is_focused(w))
            .cloned()
            .map(super::Editor::Area)
    }

    pub(super) fn keyboard(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        if self.definitions.is_some() || self.trial {
            if key.key == "escape"
                && !self.focused_editor(w, cx).is_some_and(|e| match e {
                    Editor::Area(e) => e.read(cx).is_composing(),
                    Editor::Input(e) => e.read(cx).is_composing(),
                })
            {
                self.dismiss(w, cx);
                return true;
            }
            return false;
        }
        if key.modifiers.secondary(cx) && key.key == "s" {
            if (self.data.dirty || !self.data.saved)
                && !self.data.id.is_empty()
                && !self.name.read(cx).is_composing()
                && !self.body.read(cx).is_composing()
            {
                send("action.save", &self.data.id, "");
            }
            return true;
        }
        if self.focused_editor(w, cx).is_some() || key.modifiers.modified() {
            return false;
        }
        let Some(index) = self.data.items.iter().position(|i| i.id == self.data.id) else {
            return false;
        };
        let next = match key.key.as_str() {
            "up" => index.saturating_sub(1),
            "down" => (index + 1).min(self.data.items.len() - 1),
            _ => return false,
        };
        if next != index {
            send("action.select", &self.data.items[next].id, "")
        }
        true
    }

    fn list(&mut self, cx: &App) -> Div {
        let theme = cx.theme();
        let d = &self.data;
        let mut list = div()
            .flex()
            .flex_col()
            .p(px(8.))
            .gap(px(3.))
            .flex_1()
            .min_h_0()
            .id("catalog")
            .track_scroll(&self.scroll)
            .overflow_y_scroll();
        let mut section = "";
        let mut line = 0;
        for item in &d.items {
            let current = item.id == d.id;
            let id = item.id.clone();
            let title = if item.title.is_empty() {
                label("未命名", "Untitled").into()
            } else {
                item.title.clone()
            };
            let group = if current && !d.saved {
                label("草稿", "Draft")
            } else if item.pinned {
                label("工具栏", "Toolbar")
            } else {
                label("其他操作", "Other actions")
            };
            if section != group {
                section = group;
                line += 1;
                list = list.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .font_weight(FontWeight::MEDIUM)
                        .px(px(8.))
                        .pt(px(9.))
                        .pb(px(4.))
                        .child(group),
                );
            }
            if current && self.reveal {
                self.scroll.scroll_to_item(line);
                self.reveal = false;
            }
            line += 1;
            let hint = if !item.enabled {
                label("已停用", "Disabled").into()
            } else if item.parameters != 0 {
                format!(
                    "{} · {} {}",
                    item.kind,
                    item.parameters,
                    label("参数", "params")
                )
            } else {
                item.kind.clone()
            };
            let hover = theme.muted;
            let icon = if item.script {
                IconName::Code
            } else {
                IconName::Sparkles
            };
            let mut row = div()
                .id(SharedString::from(id.clone()))
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(54.))
                .px(px(8.))
                .gap(px(9.))
                .rounded(px(9.))
                .when(current, |d| d.bg(theme.primary.opacity(0.12)))
                .when(!current, |d| d.hover(move |d| d.bg(hover)))
                .child(Icon::new(icon).size(px(16.)).text_color(if item.enabled {
                    theme.primary
                } else {
                    theme.muted_foreground
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(hint),
                        ),
                )
                .on_click(move |_, _, _| send("action.select", &id, ""));
            if !item.shortcut.is_empty() {
                row = row.child(
                    div()
                        .text_size(px(10.))
                        .text_color(theme.muted_foreground)
                        .child(item.shortcut.clone()),
                );
            }
            list = list.child(row);
        }
        let id = d.id.clone();
        let down = id.clone();
        div()
            .flex()
            .flex_col()
            .w(relative(0.305))
            .min_w(px(166.))
            .max_w(px(278.))
            .h_full()
            .child(list.vertical_scrollbar(&self.scroll))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .justify_between()
                    .p(px(7.))
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        command(
                            "action.pin",
                            IconName::Pin,
                            if d.pinned {
                                label("从工具栏移除", "Unpin")
                            } else {
                                label("固定到工具栏", "Pin to toolbar")
                            },
                            &d.id,
                        )
                        .when(d.pinned, |b| b.text_color(theme.primary))
                        .disabled(!d.saved || !d.enabled && !d.pinned && d.script),
                    )
                    .child(
                        tool("up", IconName::ChevronUp, label("上移", "Move up"))
                            .disabled(!d.pinned)
                            .on_click(move |_, _, _| send("action.move", &id, "up")),
                    )
                    .child(
                        tool("down", IconName::ChevronDown, label("下移", "Move down"))
                            .disabled(!d.pinned)
                            .on_click(move |_, _, _| send("action.move", &down, "down")),
                    )
                    .child(
                        command(
                            "action.duplicate",
                            IconName::CopyPlus,
                            label("创建副本", "Duplicate"),
                            &d.id,
                        )
                        .disabled(!d.saved || d.dirty),
                    )
                    .when(d.saved, |v| {
                        v.child(command(
                            "action.remove",
                            IconName::Trash,
                            label("删除", "Delete"),
                            &d.id,
                        ))
                    })
                    .when(!d.saved, |v| {
                        v.child(command(
                            "action.cancel",
                            IconName::X,
                            label("取消新建", "Cancel draft"),
                            &d.id,
                        ))
                    }),
            )
    }

    fn trial_input(&self) -> Div {
        let input = self.input.clone();
        let id = self.data.id.clone();
        let revision = self.data.script_state.clone().unwrap_or_default();
        let copy = move |cut, w: &mut Window, cx: &mut App| {
            let id = id.clone();
            let revision = revision.clone();
            crate::platform::copy_field_fragment(&input, cut, w, cx, move |text, range| {
                andthen_application::workspace::DesktopWorkspace::editor()?
                    .script_input_fragment(&id, &revision, text, range)
            });
        };
        let cut = copy.clone();
        div()
            .h(px(78.))
            .capture_action(move |_: &gpui_component::input::Copy, w, cx| copy(false, w, cx))
            .capture_action(move |_: &gpui_component::input::Cut, w, cx| cut(true, w, cx))
            .child(
                Textarea::new(&self.input)
                    .size_full()
                    .aria_label(label("测试输入", "Test input")),
            )
    }

    fn trial_output(&self, cx: &App) -> Div {
        let pane = div().flex_1().h_full().min_w_0().text_size(px(12.));
        let message = match self.data.output.as_deref() {
            Some("") => Some(label("（空字符串）", "(Empty string)")),
            Some(_) => None,
            None if self.data.running => Some(label("运行中…", "Running…")),
            None => Some(label("运行结果", "Output")),
        };
        if let Some(text) = message {
            return pane.text_color(cx.theme().muted_foreground).child(text);
        }
        let field = self.output.clone();
        let id = self.data.id.clone();
        let revision = self.data.script_state.clone().unwrap_or_default();
        pane.capture_action(move |_: &gpui_component::input::Copy, w, cx| {
            let (id, revision) = (id.clone(), revision.clone());
            crate::platform::copy_field_fragment(&field, false, w, cx, move |_, range| {
                DesktopWorkspace::editor()?.script_output(&id, &revision, Some(range))
            })
        })
        .child(
            Textarea::new(&self.output)
                .readonly(true)
                .appearance(false)
                .bordered(false)
                .size_full()
                .aria_label(label("试运行结果", "Test result")),
        )
    }

    fn template_examples(&self) -> impl IntoElement {
        let editor = self.body.clone();
        let has_mode = self.data.definitions.iter().any(|p| p.key == "mode");
        Button::new("template-examples")
            .small()
            .ghost()
            .label(label("插入示例", "Insert example"))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let item = |title: String, snippet: &'static str| {
                    let editor = editor.clone();
                    PopupMenuItem::new(title)
                        .on_click(move |_, w, cx| insert_text(&editor, snippet, w, cx))
                };
                for (title, snippet) in [
                    (label("文字或原图", "Text or image"), "{{ text or image }}"),
                    (label("文字或识别结果", "Text or OCR"), "{{ text or ocr }}"),
                    (label("文字或默认值", "Text or fallback"), r#"{{ text or "default" }}"#),
                ] {
                    menu = menu.item(item(format!("{title}  ·  {snippet}"), snippet));
                }
                let translation = label(
                    "{% if text %}\n翻译以下文字。{{ text }}\n{% else %}\n按阅读顺序翻译图片中的文字。{{ image }}\n{% endif %}",
                    "{% if text %}\nTranslate this text. {{ text }}\n{% else %}\nTranslate the text in this image in reading order. {{ image }}\n{% endif %}",
                );
                let title = if has_mode {
                    label("if / elif / else  ·  按 mode 选择 OCR 或原图", "if / elif / else  ·  OCR or image by mode")
                } else {
                    label("if / elif / else  ·  请先添加参数 mode（auto、ocr）", "if / elif / else  ·  Add mode (auto, ocr) first")
                };
                let mode = "{% if text %}\n{{ text }}\n{% elif param.mode == \"ocr\" %}\n{{ ocr }}\n{% else %}\n{{ image }}\n{% endif %}";
                menu.separator()
                    .item(item(label("if / else  ·  翻译文字或原图", "if / else  ·  Translate text or an image").into(), translation))
                    .item(item(title.into(), mode).disabled(!has_mode))
            })
    }

    fn editor(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let muted = cx.theme().muted_foreground;
        let id = d.id.clone();
        let copy = id.clone();
        let mut view = div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .mr(px(12.))
            .mt(px(6.))
            .mb(px(12.))
            .rounded(px(14.))
            .bg(style::paper(cx))
            .border_1()
            .border_color(style::edge(cx))
            .shadow(style::lift(cx, false));
        if id.is_empty() {
            return view
                .justify_center()
                .items_center()
                .text_color(muted)
                .child(label(
                    "使用右上角的加号新建操作",
                    "Use + to add your first action",
                ));
        }
        let mut head = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(16.))
            .h(px(52.))
            .child(
                Icon::new(if d.script {
                    IconName::Code
                } else {
                    IconName::Sparkles
                })
                .size(px(16.))
                .text_color(cx.theme().primary),
            )
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if d.script {
                        label("本地脚本", "Local script")
                    } else {
                        label("AI 模板", "AI template")
                    }),
            )
            .child(
                Button::new("options")
                    .ghost()
                    .small()
                    .icon(IconName::Settings2)
                    .label(format!(
                        "{} · {}",
                        label("参数", "Parameters"),
                        d.definitions.len()
                    ))
                    .on_click(cx.listener(|s, _, w, cx| {
                        w.focus(&s.focus, cx);
                        s.definitions = Some(DefinitionEditor::new(&s.data.definitions, w, cx));
                        cx.notify();
                    })),
            );
        if !d.script && d.saved {
            head = head.child(
                tool(
                    "order",
                    IconName::Ellipsis,
                    label("AI 列表排序", "AI list order"),
                )
                .dropdown_menu(move |m, _, _| {
                    m.item(menu_item(
                        label("在 AI 列表中上移", "Move up in AI list"),
                        "action.priority",
                        &copy,
                        "up",
                    ))
                    .item(menu_item(
                        label("在 AI 列表中下移", "Move down in AI list"),
                        "action.priority",
                        &copy,
                        "down",
                    ))
                }),
            );
        }
        head = head.child(
            Button::new("save")
                .primary()
                .small()
                .label(label("保存", "Save"))
                .disabled(!d.dirty && d.saved)
                .on_click(move |_, _, _| send("action.save", &id, "")),
        );
        let toggle = if d.script {
            label("启用脚本", "Enable script")
        } else {
            label("AI 列表置顶", "Pin in AI list")
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(16.))
            .pb(px(22.))
            .flex_1()
            .min_h_0()
            .child(Input::new(&self.name).aria_label(label("名称", "Name")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(if d.script {
                                "JavaScript"
                            } else {
                                label("提示词", "Prompt")
                            }),
                    )
                    .when(!d.script, |row| row.child(self.template_examples()))
                    .child(
                        Button::new("toggle")
                            .ghost()
                            .small()
                            .icon(if d.enabled {
                                IconName::Check
                            } else {
                                IconName::Circle
                            })
                            .when(d.enabled, |b| b.text_color(cx.theme().primary))
                            .label(toggle)
                            .on_click({
                                let id = d.id.clone();
                                move |_, _, _| send("action.toggle", &id, "")
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(92.))
                    .rounded(px(10.))
                    .p(px(5.))
                    .bg(style::canvas(cx))
                    .child(
                        Textarea::new(&self.body)
                            .appearance(false)
                            .bordered(false)
                            .h(relative(1.))
                            .w_full()
                            .aria_label(if d.script {
                                "JavaScript"
                            } else {
                                label("提示词", "Prompt")
                            }),
                    ),
            );
        if !d.variables.is_empty() {
            let mut insert = div().flex().flex_wrap().gap(px(4.)).items_center();
            for (index, token) in d.variables.iter().enumerate() {
                let editor = self.body.clone();
                let text = token.clone();
                insert = insert.child(
                    Button::new(("insert", index))
                        .small()
                        .ghost()
                        .rounded(px(8.))
                        .bg(style::canvas(cx))
                        .label(token.clone())
                        .on_click(move |_, w, cx| insert_text(&editor, &text, w, cx)),
                );
            }
            body = body.child(
                div()
                    .id("variables")
                    .max_h(px(if d.script { 36. } else { 74. }))
                    .overflow_y_scrollbar()
                    .child(insert),
            );
        }
        if d.script {
            // Capture the rendered state. A delayed click must not act on a
            // later run or another result of the same saved script.
            let bound = |op: &'static str, icon, title| {
                let id = d.id.clone();
                let revision = d.script_state.clone().unwrap_or_default();
                let button = if op == "action.restore" {
                    Button::new(op).small().ghost().icon(icon).label(title)
                } else {
                    tool(op, icon, title)
                };
                button.on_click(cx.listener(move |s, _, w, cx| {
                    if s.data.id != id
                        || s.data.script_state.as_deref() != Some(revision.as_str())
                        || s.input.read(cx).is_composing()
                    {
                        return;
                    }
                    if matches!(op, "action.restore" | "action.use")
                        && s.input.focus_handle(cx).is_focused(w)
                    {
                        // Release the input before replacing it. apply() keeps
                        // focused editor text intact during normal typing.
                        w.focus(&s.focus, cx);
                    }
                    if matches!(op, "action.process" | "action.copy" | "action.use") {
                        let field = s.output.read(cx);
                        if s.data.output.as_deref() != Some(field.value().as_ref()) {
                            return;
                        }
                        let Ok(range) = crate::script::selected_range(field) else {
                            return;
                        };
                        if op == "action.use" {
                            send(op, &id, &serde_json::json!([revision, range]).to_string());
                            return;
                        }
                        let selected = if op == "action.process" { range } else { None };
                        let Some(input) = DesktopWorkspace::editor()
                            .and_then(|e| e.script_output(&id, &revision, selected))
                        else {
                            return;
                        };
                        if op == "action.copy" {
                            crate::platform::copy_selected_text(&input, w, cx);
                        } else {
                            let (id, revision) = (id.clone(), revision.clone());
                            cx.defer(move |cx| {
                                crate::operations::open_selection(
                                    input,
                                    move || {
                                        DesktopWorkspace::editor()
                                            .and_then(|e| e.script_output(&id, &revision, None))
                                            .is_some()
                                    },
                                    || {},
                                    cx,
                                )
                            });
                        }
                        return;
                    }
                    send(op, &id, &revision)
                }))
            };
            let control = if d.running {
                bound("action.stop", IconName::Square, label("停止", "Stop"))
            } else {
                let id = d.id.clone();
                tool("action.run", IconName::Play, label("运行", "Run")).on_click(cx.listener(
                    move |s, _, w, cx| {
                        if s.data.id != id || s.data.running {
                            return;
                        }
                        if s.data.fields.is_empty() {
                            send("action.run", &id, "{}");
                        } else {
                            s.open_trial(w, cx);
                        }
                    },
                ))
            };
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(label("试运行", "Test run"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .when(d.can_restore, |row| {
                                    row.child(bound(
                                        "action.restore",
                                        IconName::Undo2,
                                        label("恢复原文", "Restore input"),
                                    ))
                                })
                                .child(control),
                        ),
                )
                .child(self.trial_input());
            // Reserve the result pane so starting, stopping and repeating a run
            // always target the same point, even with a multi-line result.
            body = body.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(5.))
                    .h(px(62.))
                    .flex_shrink_0()
                    .bg(style::canvas(cx))
                    .rounded(px(9.))
                    .p(px(8.))
                    .child(self.trial_output(cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                bound(
                                    "action.process",
                                    IconName::Ellipsis,
                                    label("继续处理", "More actions"),
                                )
                                .disabled(d.output.is_none()),
                            )
                            .child(
                                bound(
                                    "action.use",
                                    IconName::ArrowUp,
                                    label("用结果替换输入", "Use output as input"),
                                )
                                .disabled(d.output.is_none()),
                            )
                            .child(
                                bound(
                                    "action.copy",
                                    IconName::Copy,
                                    label("复制结果", "Copy output"),
                                )
                                .disabled(d.output.as_ref().is_none_or(String::is_empty)),
                            )
                            .keep_text_selection("trial-output-selection"),
                    ),
            );
        } else {
            let current = d
                .targets
                .iter()
                .find(|target| target.id == d.model)
                .map(|t| t.label.clone())
                .unwrap_or_else(|| label("模型不可用", "Model unavailable").into());
            let targets = d.targets.clone();
            let selected = d.model.clone();
            let id = d.id.clone();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div().flex_1().min_w_0().truncate().child(
                            Button::new("model")
                                .small()
                                .ghost()
                                .label(current)
                                .dropdown_caret(true)
                                .dropdown_menu(move |mut menu, _, _| {
                                    for target in &targets {
                                        let (model, id) = (target.id.clone(), id.clone());
                                        menu = menu.item(
                                            PopupMenuItem::new(target.label.clone())
                                                .checked(selected == model)
                                                .on_click(move |_, _, _| {
                                                    send("action.target", &id, &model)
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        ),
                    )
                    .child(
                        Button::new("preview-action")
                            .small()
                            .label(label("预览提示词", "Preview prompt"))
                            .on_click(cx.listener(|s, _, w, cx| s.open_trial(w, cx))),
                    ),
            );
        }
        view = view.child(head).child(body);
        if !d.issue.is_empty() {
            view = view.child(
                div()
                    .absolute()
                    .left(px(20.))
                    .right(px(20.))
                    .bottom(px(12.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .text_size(px(12.))
                    .bg(cx.theme().muted)
                    .child(d.issue.clone()),
            );
        }
        view
    }
}
impl ArgumentHost for Actions {
    fn arguments(
        &self,
    ) -> (
        &[Field],
        &HashMap<String, Entity<InputState>>,
        &HashMap<String, String>,
    ) {
        (&self.data.fields, &self.fields, &self.options)
    }
    fn options_mut(&mut self) -> &mut HashMap<String, String> {
        &mut self.options
    }
}
impl DefinitionHost for Actions {
    fn editor_ref(&self) -> Option<&DefinitionEditor> {
        self.definitions.as_ref()
    }
    fn editor_mut(&mut self) -> Option<&mut DefinitionEditor> {
        self.definitions.as_mut()
    }
    fn accepts_language(&self) -> bool {
        !self.data.script
    }
    fn save_definitions(
        &mut self,
        values: Vec<Definition>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.data.definitions == values {
            self.dismiss(w, cx)
        } else if let Ok(json) = serde_json::to_string(&values) {
            send("action.definitions", &self.data.id, &json);
        }
    }
}
impl Actions {
    fn open_trial(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.body.read(cx).is_composing() || self.input.read(cx).is_composing() {
            return;
        }
        populate(
            &self.data.fields,
            &mut self.fields,
            &mut self.options,
            w,
            cx,
        );
        self.trial = true;
        let focus = self
            .fields
            .values()
            .next()
            .map(|input| input.focus_handle(cx))
            .unwrap_or_else(|| self.focus.clone());
        w.focus(&focus, cx);
        cx.notify();
    }
    fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.trial = false;
        self.definitions = None;
        if !self.data.parameter_issue.is_empty() {
            send("action.dismissParameters", &self.data.id, "")
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn overlay(&self, cx: &mut Context<Self>) -> Div {
        let title = if self.definitions.is_some() {
            label("操作参数", "Action parameters")
        } else if self.data.script {
            label("试运行", "Test run")
        } else {
            label("示例预览", "Sample preview")
        };
        let mut card = div()
            .flex()
            .flex_col()
            .w(px(568.))
            .max_w(relative(0.96))
            .max_h(relative(0.94))
            .rounded(px(16.))
            .p(px(16.))
            .gap(px(12.))
            .bg(style::paper(cx))
            .border_1()
            .border_color(style::edge(cx))
            .shadow(style::lift(cx, true))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .justify_between()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        tool("dismiss", IconName::X, label("关闭", "Close"))
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            );
        if self.definitions.is_some() {
            card = self.definition_dialog(card, cx);
            if !self.data.parameter_issue.is_empty() {
                card = card.child(
                    div()
                        .absolute()
                        .bottom(px(56.))
                        .left(px(12.))
                        .right(px(12.))
                        .p(px(8.))
                        .rounded(px(8.))
                        .bg(cx.theme().muted)
                        .child(self.data.parameter_issue.clone()),
                );
            }
        } else {
            if !self.data.fields.is_empty() {
                card = card.child(
                    div()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(self.parameters(cx)),
                );
            }
            if !self.data.script {
                card = card
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(label(
                                "使用示例输入，不发送给模型。",
                                "Uses sample input only. Nothing is sent.",
                            )),
                    )
                    .child(
                        div()
                            .rounded(px(10.))
                            .bg(style::canvas(cx))
                            .p(px(12.))
                            .min_h(px(68.))
                            .max_h(px(300.))
                            .overflow_y_scrollbar()
                            .child(self.data.preview.clone()),
                    );
            }
            if self.data.script || !self.data.fields.is_empty() {
                card = card.child(
                    div().flex().justify_end().flex_shrink_0().child(
                        Button::new("submit-trial")
                            .primary()
                            .small()
                            .label(if self.data.script {
                                label("运行", "Run")
                            } else {
                                label("更新预览", "Update preview")
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(json) = s.argument_json(cx) {
                                    send(
                                        if s.data.script {
                                            "action.run"
                                        } else {
                                            "action.preview"
                                        },
                                        &s.data.id,
                                        &json,
                                    );
                                    if s.data.script {
                                        s.dismiss(w, cx)
                                    }
                                }
                            })),
                    ),
                );
            }
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .bg(black().opacity(0.18))
            .child(card)
    }
}
impl Render for Actions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .flex()
            .track_focus(&self.focus)
            .child(self.list(cx))
            .child(self.editor(cx))
            .when(self.definitions.is_some() || self.trial, |v| {
                v.child(self.overlay(cx))
            })
    }
}

/// The modal adapter can re-enter the main loop. Never keep a GPUI borrow
/// across dispatch. A worker owns its input and returns to the same session
/// even if the window closed while it was running.
pub(crate) fn edit(
    editor: std::rc::Rc<andthen_application::editor::Session>,
    op: &str,
    id: &str,
    value: &str,
    decide: impl Fn(bool, &str) -> i32,
    cx: &mut AsyncApp,
) {
    if !matches!(
        op,
        "action.body" | "action.name" | "action.input" | "action.composition"
    ) && !editor.prepare_local(crate::english())
    {
        return;
    }
    let task = editor.edit_local(andthen_application::Command { op, id, value }, decide);
    if op != "action.composition" {
        redraw(&editor, cx);
    }
    if let Some(watch) = task {
        cx.spawn(async move |cx| {
            let changed = editor.observe(watch).await;
            let visible = andthen_application::workspace::DesktopWorkspace::editor()
                .is_some_and(|current| std::rc::Rc::ptr_eq(&current, &editor));
            if changed && visible {
                redraw(&editor, cx);
            }
        })
        .detach();
    }
}

fn redraw(editor: &andthen_application::editor::Session, cx: &mut AsyncApp) {
    cx.update(|cx| {
        crate::shell::with_library(cx, |library, w, cx| {
            if library.data.section == "followUps" {
                library
                    .actions
                    .update(cx, |actions, cx| actions.apply(editor.view().into(), w, cx));
            }
        });
    });
}
