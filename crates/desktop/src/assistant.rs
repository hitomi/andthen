//! A quick action and its expanded editor share one host job and one identity.
//! Source and draft fields never get replaced by streaming responses.
mod conversation;
pub(crate) mod definitions;
mod pad;
mod script;
use crate::{
    library::{
        Editor,
        chat::{Chat, answer_range, answer_view, reply_state},
        label, style,
    },
    overlay::tool,
};
use andthen_application::editor::Field;
use andthen_application::editor::pad::{Command as ScriptCommand, Resolution};
use andthen_core::ActionParameter;
use definitions::{ArgumentHost, DefinitionEditor, DefinitionHost};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, ElementExt, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    spinner::Spinner,
    text::TextViewState,
};
use gpui_kit_assets::IconName;
use script::Script;
use std::collections::HashMap;

#[derive(Default)]
struct Snapshot {
    epoch: u64,
    kind: String,
    id: String,
    title: String,
    output: String,
    script_state: Option<String>,
    answer: String,
    issue: String,
    choosing: bool,
    expandable: bool,
    busy: bool,
    unsaved: bool,
    reread: bool,
    note_saved: bool,
    retry: bool,
    actionable: bool,
    shortened: bool,
    can_pin: bool,
    inline: bool,
    fields: Vec<Field>,
    choices: Vec<(String, String, bool)>,
    name: Option<String>,
    code: Option<String>,
    input: Option<String>,
    enabled: bool,
    saved: bool,
    dirty: bool,
    pending: bool,
    restore: bool,
    trimmed: bool,
    definitions: Vec<ActionParameter>,
}

#[derive(Default, PartialEq)]
enum Page {
    #[default]
    Main,
    Delete,
    Changes,
    Help,
    Parameters,
    Definitions,
}
pub(crate) struct Assistant {
    token: u64,
    first_frame: crate::overlay::FirstFrame,
    data: Snapshot,
    focus: FocusHandle,
    chat: Option<Entity<Chat>>,
    script: Option<Script>,
    page: Page,
    output: Entity<TextareaState>,
    reply: Option<Entity<TextViewState>>,
    fields: HashMap<String, Entity<InputState>>,
    options: HashMap<String, String>,
    definitions: Option<DefinitionEditor>,
    expanded: bool,
    issue_hidden: bool,
    waiting: Option<(std::time::Instant, Task<()>)>,
}

fn row() -> Div {
    div().flex().items_center().gap(px(4.)).min_w_0()
}
fn stack() -> Div {
    div().flex().flex_col().min_w_0().min_h_0()
}
fn flex_text(text: impl Into<SharedString>) -> Div {
    div().min_w_0().flex_1().truncate().child(text.into())
}
fn clipped(text: &str, n: usize) -> String {
    if text.chars().count() > n {
        format!("{}…", text.chars().take(n - 1).collect::<String>())
    } else {
        text.into()
    }
}

impl Assistant {
    pub(crate) fn new(token: u64, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        Self {
            token,
            first_frame: Default::default(),
            data: Snapshot::default(),
            focus,
            chat: None,
            script: None,
            page: Page::Main,
            reply: None,
            output: cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true)),
            fields: HashMap::new(),
            options: HashMap::new(),
            definitions: None,
            expanded: false,
            issue_hidden: false,
            waiting: None,
        }
    }

    pub(crate) fn document(&self) -> String {
        format!("{}-{}-{}", self.token, self.data.id, self.data.output)
    }

    pub(crate) fn focused_editor(&self, w: &Window, cx: &App) -> Option<Editor> {
        if let Some(chat) = &self.chat {
            return chat.read(cx).focused_editor(w, cx).map(Editor::Area);
        }
        if self.page == Page::Definitions {
            return self.definitions.as_ref()?.focused(w, cx);
        }
        if self.page == Page::Parameters || self.data.kind.starts_with("tip") {
            return self
                .fields
                .values()
                .find(|v| v.focus_handle(cx).is_focused(w))
                .cloned()
                .map(Editor::Input);
        }
        if self.page != Page::Main {
            return None;
        }
        let script = self.script.as_ref()?;
        if script.name.focus_handle(cx).is_focused(w) {
            return Some(Editor::Input(script.name.clone()));
        }
        if script.code.focus_handle(cx).is_focused(w) {
            return Some(Editor::Area(script.code.clone()));
        }
        if !self.data.trimmed && script.input.focus_handle(cx).is_focused(w) {
            return Some(Editor::Area(script.input.clone()));
        }
        None
    }

    pub(crate) fn apply(
        &mut self,
        panel: Option<andthen_application::editor::pad::Window>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut data, frame) = if let Some(panel) = panel {
            let mut data = Snapshot {
                kind: if panel.expanded {
                    "script"
                } else {
                    "tipScript"
                }
                .into(),
                can_pin: true,
                ..Default::default()
            };
            if panel.owner != self.token
                || data.project_script(panel.token, self.token, cx).is_none()
            {
                if panel.expanded && self.data.id.is_empty() {
                    crate::overlay::close(self.token);
                }
                return;
            }
            if data.note_saved {
                use gpui_component::{WindowExt, notification::Notification};
                let text = label("已保存为笔记。", "Saved as a note.");
                if panel.expanded {
                    w.push_notification(Notification::success(text), cx);
                } else {
                    cx.defer(move |cx| crate::feedback::show(text.into(), cx));
                }
            }
            if panel.expansion_failed {
                cx.defer(|cx| crate::feedback::show(crate::feedback::window_error().into(), cx));
            }
            (data, None)
        } else {
            let Some(view) = crate::conversation::view(self.token) else {
                crate::overlay::close(self.token);
                return;
            };
            Snapshot::conversation(view, self.token, w)
        };
        if data.kind == "chat"
            && let Some(snapshot) = frame
        {
            let chat = self
                .chat
                .get_or_insert_with(|| cx.new(|cx| Chat::with_overlay(Some(self.token), w, cx)));
            chat.update(cx, |chat, cx| chat.apply(snapshot, w, cx));
        }
        if data.kind == "tipAI" && data.busy && data.answer.trim().is_empty() {
            if self.waiting.is_none() || data.output != self.data.output {
                let task = cx.spawn(async move |weak, cx| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        if weak.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                });
                self.waiting = Some((std::time::Instant::now(), task));
            }
        } else {
            self.waiting = None;
        }
        let switched = data.id != self.data.id;
        let replaced = switched || data.output != self.data.output;
        if replaced {
            self.expanded = false;
        }
        if switched || data.issue != self.data.issue {
            self.issue_hidden = false;
        }
        if switched || data.definitions != self.data.definitions {
            self.fields.clear();
            self.options.clear();
            self.page = Page::Main;
            self.definitions = None;
        }
        if data.kind == "script" {
            self.apply_script(&mut data, w, cx);
            if data.pending && self.page != Page::Changes {
                self.open_page(Page::Changes, w, cx);
            } else if !data.pending && self.page == Page::Changes {
                self.page = Page::Main;
                w.focus(&self.focus, cx);
            }
        }
        definitions::populate(&data.fields, &mut self.fields, &mut self.options, w, cx);
        // Keep one selectable document through streaming updates. Script
        // results are literal data, including any Markdown punctuation.
        let rich = data.kind == "tipAI" && !data.inline && !data.answer.is_empty();
        if rich {
            if !switched
                && data.output == self.data.output
                && let Some(reply) = &self.reply
            {
                if data.answer != self.data.answer {
                    reply.update(cx, |state, cx| state.set_text(&data.answer, cx));
                }
            } else {
                self.reply = Some(reply_state(&data.answer, cx));
            }
        } else if self.reply.take().is_some() || data.answer != self.data.answer || replaced {
            let preserve = !switched && data.output == self.data.output && self.data.busy;
            self.output.update(cx, |o, cx| {
                let offset = o.scroll_offset();
                o.set_value(data.answer.clone(), w, cx);
                if preserve {
                    o.set_scroll_offset(offset, cx);
                }
            });
        }
        if !data.fields.is_empty()
            && self.data.fields.is_empty()
            && data.kind.starts_with("tip")
            && let Some(editor) = data.fields.iter().find_map(|f| self.fields.get(&f.key))
        {
            w.focus(&editor.focus_handle(cx), cx);
        }
        self.data = data;
        cx.notify();
    }

    fn script_command(&self, command: ScriptCommand, cx: &mut App) {
        crate::script::command(self.token, &self.data.id, command, None, cx);
    }

    fn submit_values(&self, expand: bool, cx: &mut App) -> bool {
        let Some(values) = self.argument_values(cx) else {
            return false;
        };
        if self.data.script_state.is_some() {
            let command = if expand {
                ScriptCommand::Expand(values)
            } else {
                ScriptCommand::Run(values)
            };
            self.script_command(command, cx);
        } else {
            if !self.data.fields.is_empty()
                && !andthen_application::ai::composer::tip_values(
                    self.data.epoch,
                    &self.data.id,
                    values,
                )
            {
                return false;
            }
            crate::overlay::send(
                self.token,
                if expand { "expand" } else { "run" },
                &self.data.id,
                "",
            );
        }
        true
    }

    // These toolbar and keyboard actions are shared by AI and script tips.
    fn control(token: u64, id: &str, op: &str, value: &str, cx: &mut App) {
        if !id.starts_with("pad:") {
            return crate::overlay::send(token, op, id, value);
        }
        let command = match op {
            "close" => ScriptCommand::Close,
            "stop" => ScriptCommand::Stop(value.into()),
            "retry" => ScriptCommand::Retry(value.into()),
            "checkpoint" => ScriptCommand::Checkpoint(value.into()),
            "reread" => ScriptCommand::Reread(value.into()),
            "pin" => ScriptCommand::Pin(value.into()),
            _ => return,
        };
        crate::script::command(token, id, command, None, cx);
    }

    fn control_key(&self, op: &str, cx: &mut App) {
        Self::control(self.token, &self.data.id, op, self.action_value(op), cx)
    }

    fn action_value(&self, op: &str) -> &str {
        if matches!(
            op,
            "stop" | "retry" | "checkpoint" | "discardSave" | "reread"
        ) && let Some(state) = &self.data.script_state
        {
            return state;
        }
        &self.data.output
    }

    fn copy_result(token: u64, id: &str, revision: &str, w: &mut Window, cx: &mut App) {
        if let Some(input) = Self::output_selection(token, id, revision, None) {
            crate::platform::copy_selected_text(&input, w, cx);
        }
    }

    fn output_selection(
        token: u64,
        id: &str,
        revision: &str,
        fragment: Option<(&str, std::ops::Range<usize>)>,
    ) -> Option<andthen_application::content::Selection> {
        if id.starts_with("pad:") {
            return andthen_application::editor::pad::output_selection(
                token, id, revision, fragment,
            );
        }
        let view = crate::conversation::view(token)?;
        let turn = view.frame.turns.last()?;
        if view.frame.id != id
            || !view.actionable
            || revision.is_empty()
            || view.output != revision
            || turn.id != revision
            || fragment
                .as_ref()
                .is_some_and(|(text, _)| *text != turn.answer.as_str())
        {
            return None;
        }
        andthen_application::ai::chat::selection(
            view.frame.epoch,
            id,
            revision,
            &turn.answer,
            fragment.map(|(_, range)| range),
        )
    }

    fn copy_output_fragment(
        &mut self,
        _: &gpui_component::input::Copy,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.output.focus_handle(cx).is_focused(w) {
            return;
        }
        let field = self.output.read(cx);
        let ranges = field.selections();
        if ranges.iter().all(|(range, _)| range.is_empty()) {
            return;
        }
        // The default Textarea action writes directly to the system board.
        // Even a stale selection must not fall back to that untracked write.
        let displayed = field.value();
        cx.stop_propagation();
        let data = &self.data;
        let input = match ranges.as_slice() {
            [(range, _)] => Self::output_selection(
                self.token,
                &data.id,
                &data.output,
                Some((&displayed, range.clone())),
            ),
            _ => None,
        };
        if let Some(selection) = input {
            crate::platform::copy_selected_text(&selection, w, cx);
        } else {
            crate::feedback::show(
                label(
                    "请重新选择一段结果。",
                    "Select one part of the result again.",
                )
                .into(),
                cx,
            );
        }
    }

    fn action(&self, op: &'static str, icon: IconName, title: &'static str) -> Button {
        let (token, id, result) = (
            self.token,
            self.data.id.clone(),
            self.action_value(op).to_owned(),
        );
        let button = if self.data.kind.starts_with("tip") {
            crate::overlay::floating_tool(op, icon, title)
        } else {
            tool(op, icon, title)
        };
        if id.starts_with("pad:") && matches!(op, "note" | "qr" | "ai") {
            let output = self.output.clone();
            return button.on_click(move |_, _, cx| {
                let field = output.read(cx);
                let Ok(range) = crate::script::selected_range(field) else {
                    return;
                };
                let text = field.value();
                let command = match op {
                    "note" => ScriptCommand::Note(result.clone()),
                    "qr" => ScriptCommand::Qr(result.clone()),
                    _ => ScriptCommand::Ai(result.clone()),
                };
                crate::script::command(
                    token,
                    &id,
                    command,
                    range.map(|range| (text.as_ref(), range)),
                    cx,
                );
            });
        }
        if op == "discardSave" {
            return button.on_click(move |_, w, cx| {
                use andthen_application::editor::pad;
                let Some(discard) = pad::request_discard(token, &id, &result) else {
                    return;
                };
                let detail = label(
                    "会移除待保存项，脚本结果仍可使用。",
                    "The pending save will be removed. The script result will remain available.",
                );
                let prompt = w.prompt(
                    gpui::PromptLevel::Warning,
                    label("放弃这次保存？", "Discard this pending save?"),
                    Some(detail),
                    &[
                        gpui::PromptButton::Cancel(label("取消", "Cancel").into()),
                        gpui::PromptButton::new(label("放弃保存", "Discard save")),
                    ],
                    cx,
                );
                cx.spawn(async move |_| {
                    if let Ok(1) = prompt.await
                        && let Some(token) = discard()
                    {
                        pad::refresh(token);
                    }
                })
                .detach();
            });
        }
        let source = (op == "process" || self.data.kind == "tipAI" && matches!(op, "copy" | "pin"))
            .then(|| {
                (
                    self.output.clone(),
                    self.reply.clone(),
                    self.data.answer.clone(),
                )
            });
        button.on_click(move |_, w, cx| {
            if let Some((field, reply, displayed)) = &source {
                let range = if let Some(reply) = reply {
                    let Ok(range) = answer_range(reply, cx) else {
                        return;
                    };
                    range
                } else {
                    let field = field.read(cx);
                    if field.value() != *displayed {
                        return;
                    }
                    let Ok(range) = crate::script::selected_range(field) else {
                        return;
                    };
                    range
                };
                if let Some(input) = Self::output_selection(
                    token,
                    &id,
                    &result,
                    range.map(|range| (displayed.as_str(), range)),
                ) {
                    match op {
                        "copy" => return crate::platform::copy_selected_text(&input, w, cx),
                        "pin" => return pin(input),
                        _ => {}
                    }
                    let id = id.clone();
                    let result = result.clone();
                    cx.defer(move |cx| {
                        crate::operations::open_selection(
                            input,
                            move || Self::output_selection(token, &id, &result, None).is_some(),
                            || {},
                            cx,
                        )
                    });
                }
            } else if op == "copy" {
                Self::copy_result(token, &id, &result, w, cx);
            } else {
                Self::control(token, &id, op, &result, cx);
            }
        })
    }
    fn run(&mut self, cx: &mut Context<Self>) {
        if self.data.busy || self.data.reread || self.data.unsaved && self.script.is_some() {
            return;
        }
        if self.script.is_some() && !self.data.fields.is_empty() && self.page != Page::Parameters {
            self.page = Page::Parameters;
            cx.notify();
            return;
        }
        if self.submit_values(false, cx) {
            self.page = Page::Main;
            self.issue_hidden = false;
            cx.notify();
        }
    }

    fn keyboard(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.chat.is_some()
            || event.is_held
            || self.focused_editor(w, cx).is_some_and(|e| match e {
                Editor::Area(f) => f.read(cx).is_composing(),
                Editor::Input(f) => f.read(cx).is_composing(),
            })
        {
            return;
        }
        let k = &event.keystroke;
        let m = k.modifiers;
        if m.alt || m.control {
            return;
        }
        let d = &self.data;
        match (k.key.as_str(), m.platform, m.shift) {
            ("escape", false, false) if self.page != Page::Main => {
                self.dismiss(w, cx);
            }
            ("escape", false, false) if self.script.is_none() => self.control_key("close", cx),
            ("escape", false, false) if d.busy => self.control_key("stop", cx),
            ("enter", true, false)
                if self.page == Page::Parameters
                    || self.script.is_some() && self.page == Page::Main =>
            {
                self.run(cx)
            }
            ("enter", true, false) if d.expandable && self.script.is_none() => {
                self.submit_values(true, cx);
            }
            ("enter", false, false) if !d.fields.is_empty() && self.script.is_none() => {
                self.run(cx)
            }
            ("s", true, false) if self.script.is_some() && self.page == Page::Main => {
                self.script_command(ScriptCommand::Save, cx)
            }
            ("c", true, true) if d.actionable && !d.answer.is_empty() => {
                Self::copy_result(self.token, &d.id, &d.output, w, cx);
            }
            ("r", true, false) if d.unsaved && d.script_state.is_some() => {
                self.control_key("checkpoint", cx)
            }
            ("r", true, false) if d.reread => self.control_key("reread", cx),
            ("r", true, false) if d.retry => self.control_key("retry", cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn output(&self) -> Textarea {
        Textarea::new(&self.output)
            .readonly(true)
            .appearance(false)
            .bordered(false)
            .w_full()
            .h(relative(1.))
    }
    fn copy_pin(&self, mut bar: Div) -> Div {
        if self.data.actionable {
            let process = self.action(
                "process",
                IconName::Ellipsis,
                label("继续处理", "More actions"),
            );
            #[cfg(feature = "operation-probe")]
            let process =
                crate::operations::probe::measure(div().child(process), 0, "process-script");
            bar = bar.child(process);
        }
        if self.data.actionable && !self.data.answer.is_empty() {
            let copy = self.action(
                "copy",
                IconName::Copy,
                if self.data.kind == "tipAI" {
                    label("复制", "Copy")
                } else {
                    label("复制结果  ⇧⌘C", "Copy result  ⇧⌘C")
                },
            );
            #[cfg(feature = "operation-probe")]
            let copy = crate::operations::probe::measure(div().child(copy), 0, "assistant-copy");
            bar = bar.child(copy);
            if self.data.kind == "tipScript"
                && !self.data.unsaved
                && !self.data.busy
                && !self.data.reread
            {
                let note = self.action(
                    "note",
                    IconName::NotebookPen,
                    label("保存为笔记", "Save as note"),
                );
                #[cfg(feature = "operation-probe")]
                let note = crate::operations::probe::measure(div().child(note), 0, "note-script");
                bar = bar.child(note);
            }
            if self.data.can_pin {
                let pin = self.action("pin", IconName::Pin, label("贴屏", "Pin to screen"));
                #[cfg(feature = "operation-probe")]
                let pin = crate::operations::probe::measure(div().child(pin), 0, "assistant-pin");
                bar = bar.child(pin);
            }
        }
        bar.keep_text_selection("process-reply-selection")
    }

    fn tip(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let ai = d.kind == "tipAI";
        let mut body = stack()
            .size_full()
            .px(px(8.))
            .pb(px(3.))
            .rounded(px(16.))
            .bg(style::paper(cx))
            .border_1()
            .border_color(style::edge(cx))
            .overflow_hidden();
        let mut bar = row().gap(px(2.)).h(px(43.)).flex_shrink_0();
        if ai && d.choosing {
            for (key, title, _) in &d.choices {
                let (token, id, pick) = (self.token, d.id.clone(), key.clone());
                bar = bar.child(
                    crate::overlay::floating_button(SharedString::from(key.clone()), title.clone())
                        .ghost()
                        .small()
                        .label(clipped(title, 8))
                        .on_click(move |_, _, _| crate::overlay::send(token, "choose", &id, &pick)),
                );
            }
            bar = bar.child(div().flex_1()).child(self.action(
                "editor",
                IconName::Ellipsis,
                label("更多操作", "More actions"),
            ));
        } else if d.inline {
            bar =
                self.copy_pin(bar.child(div().flex_1().h(px(30.)).min_w_0().child(self.output())));
        } else {
            let name = if d.choosing {
                label("选择脚本", "Choose script").into()
            } else {
                d.title.clone()
            };
            if d.busy {
                bar = bar.child(Spinner::new().small());
            } else {
                bar = bar.child(
                    Icon::new(if ai {
                        IconName::Sparkles
                    } else {
                        IconName::Code
                    })
                    .small()
                    .text_color(cx.theme().primary),
                );
            }
            bar = bar.child(flex_text(name).pl(px(4.)).font_weight(FontWeight::MEDIUM));
            if let Some((start, _)) = &self.waiting {
                let seconds = start.elapsed().as_secs();
                let text = if d.output.is_empty() {
                    label("准备中", "Preparing").into()
                } else if seconds < 3 {
                    label("等待回复", "Waiting…").into()
                } else if crate::english() {
                    format!("Waiting {seconds}s")
                } else {
                    format!("已等待 {seconds} 秒")
                };
                bar = bar.child(
                    div()
                        .mr(px(3.))
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(text),
                );
            }
            if d.busy && (!d.actionable || ai) {
                bar = bar.child(self.action("stop", IconName::Square, label("停止", "Stop")));
            }
            if d.reread {
                bar = bar.child(self.action(
                    "reread",
                    IconName::RotateCcw,
                    label("重新读取  ⌘R", "Read again  ⌘R"),
                ));
            }
            if d.retry {
                let retry =
                    self.action("retry", IconName::RotateCcw, label("重试  ⌘R", "Retry  ⌘R"));
                #[cfg(feature = "operation-probe")]
                let retry =
                    crate::operations::probe::measure(div().child(retry), 0, "assistant-retry");
                bar = bar.child(retry);
            }
            if d.unsaved {
                let retry = self.action(
                    "checkpoint",
                    IconName::Save,
                    label("重试保存", "Retry saving"),
                );
                #[cfg(feature = "operation-probe")]
                let retry =
                    crate::operations::probe::measure(div().child(retry), 0, "retry-saving");
                bar = bar.child(retry);
            }
            if ai && (!d.issue.is_empty() || !d.fields.is_empty()) {
                bar = bar.child(self.action(
                    "settings",
                    IconName::Settings,
                    label("AI 设置", "AI settings"),
                ));
            }
            if !d.fields.is_empty() {
                bar = bar.child(
                    crate::overlay::floating_tool(
                        "run",
                        if ai {
                            IconName::ArrowUp
                        } else {
                            IconName::Play
                        },
                        label("运行", "Run"),
                    )
                    .primary()
                    .on_click(cx.listener(|s, _, _, cx| s.run(cx))),
                );
            }
            bar = self.copy_pin(bar);
        }
        if d.unsaved && !ai {
            bar = bar.child(self.action(
                "discardSave",
                IconName::Trash,
                label("放弃保存", "Discard pending save"),
            ));
        }
        if d.expandable && !(ai && d.choosing) {
            bar = bar.child(
                crate::overlay::floating_tool(
                    "expand",
                    IconName::ArrowUpRight,
                    label("展开  ⌘↩", "Expand  ⌘↩"),
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.submit_values(true, cx);
                })),
            );
        }
        let bar = bar.child(self.action("close", IconName::X, label("关闭  Esc", "Close  Esc")));
        #[cfg(feature = "operation-probe")]
        let bar = if d.expandable && !ai {
            bar.on_children_prepainted(move |children, w, _| {
                use crate::operations::probe::record;
                if let [.., expand, close] = children.as_slice() {
                    record(w, "expand-script", expand);
                    record(w, "close-script", close);
                }
            })
        } else {
            bar
        };
        body = body.child(bar);
        if d.choosing && !ai {
            let mut list = stack().gap(px(2.)).w_full();
            if d.choices.is_empty() {
                list = list.child(label("没有已启用的脚本", "No enabled scripts"));
            }
            for (key, title, _) in &d.choices {
                let (token, id, pick) = (self.token, d.id.clone(), key.clone());
                list = list.child(
                    row()
                        .id(SharedString::from(pick.clone()))
                        .px(px(9.))
                        .h(px(31.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|x| x.bg(cx.theme().primary.opacity(0.09)))
                        .child(flex_text(title.clone()))
                        .child(Icon::new(IconName::Play).xsmall())
                        .on_click(move |_, _, cx| {
                            crate::script::command(
                                token,
                                &id,
                                ScriptCommand::Choose {
                                    next: pick.clone(),
                                    output: None,
                                },
                                None,
                                cx,
                            );
                        }),
                );
            }
            #[cfg(feature = "operation-probe")]
            let list = if let Some(index) = d.choices.iter().position(|(_, title, _)| title == "S")
            {
                crate::operations::probe::measure(list, index, "choose-script")
            } else {
                list
            };
            body = body.child(div().flex_1().min_h_0().overflow_y_scrollbar().child(list));
        } else if !d.choosing && !d.inline {
            if !d.fields.is_empty() {
                body = body.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(self.parameters(cx)),
                );
            }
            if !d.issue.is_empty() {
                body = body.child(
                    div()
                        .max_h(if !d.answer.is_empty() || !d.fields.is_empty() {
                            px(42.)
                        } else {
                            px(180.)
                        })
                        .px(px(4.))
                        .text_color(cx.theme().danger)
                        .overflow_y_scrollbar()
                        .child(d.issue.clone()),
                );
            }
            if let Some(reply) = &self.reply {
                let (token, id, revision, displayed) =
                    (self.token, d.id.clone(), d.output.clone(), d.answer.clone());
                body =
                    body.child(
                        div()
                            .min_h_0()
                            .flex_1()
                            .mb(px(6.))
                            .overflow_y_scrollbar()
                            .child(div().px(px(7.)).pb(px(3.)).text_size(px(14.)).child(
                                answer_view(reply, move |range| {
                                    Self::output_selection(
                                        token,
                                        &id,
                                        &revision,
                                        Some((&displayed, range)),
                                    )
                                }),
                            )),
                    );
            } else if !d.answer.is_empty() {
                body = body.child(div().min_h_0().flex_1().child(self.output()));
            } else if !d.output.is_empty() && !d.busy && d.issue.is_empty() {
                body = body.child(label("（空字符串）", "(Empty string)"));
            }
            if d.shortened {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(label(
                            "预览开头 · 复制使用全文",
                            "Preview · Copy uses the full result",
                        )),
                );
            }
        }
        body
    }
}
impl Render for Assistant {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _tips = crate::overlay::rendering_toolbar(w);
        let mut surface = stack()
            .size_full()
            .relative()
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .capture_action(cx.listener(Self::copy_output_fragment))
            .capture_action(cx.listener(|s, _: &gpui_component::input::Escape, w, cx| {
                if s.focused_editor(w, cx).is_some_and(|field| match field {
                    Editor::Input(f) => f.read(cx).is_composing(),
                    Editor::Area(f) => f.read(cx).is_composing(),
                }) {
                    return;
                }
                if s.page != Page::Main {
                    s.dismiss(w, cx);
                    cx.stop_propagation();
                } else if s.data.kind.starts_with("tip") {
                    s.control_key("close", cx);
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(Self::keyboard));
        if let Some(chat) = &self.chat {
            surface = surface.bg(style::paper(cx)).child(chat.clone());
        } else if self.script.is_some() {
            surface = surface
                .bg(style::canvas(cx))
                .child(crate::chrome::title(
                    label("脚本编辑器", "Script editor"),
                    w,
                    cx,
                ))
                .child(self.script_view(cx));
            if self.data.kind == "script" && !self.data.id.is_empty() {
                self.first_frame.rendered(
                    self.token,
                    w,
                    andthen_application::editor::pad::presented,
                );
            }
        } else {
            surface = surface.child(self.tip(cx));
            if self.data.kind == "tipScript" && !self.data.id.is_empty() {
                self.first_frame.rendered(
                    self.token,
                    w,
                    andthen_application::editor::pad::presented,
                );
            }
        }
        if matches!(self.data.kind.as_str(), "tipAI" | "chat")
            && !self.data.id.is_empty()
            && self.data.epoch != 0
        {
            let epoch = self.data.epoch;
            self.first_frame.rendered(self.token, w, move |token| {
                crate::conversation::presented(token, epoch);
            });
        }
        surface
    }
}

#[cfg(feature = "operation-probe")]
impl Assistant {
    pub(crate) fn probe_note_saved(&self) -> bool {
        self.data.note_saved && self.data.issue.is_empty() && !self.data.busy && !self.data.unsaved
    }

    pub(crate) fn probe_script(&self) -> (&str, &str, &str) {
        (&self.data.id, &self.data.output, &self.data.answer)
    }

    pub(crate) fn reply_range(&self, cx: &App) -> Option<std::ops::Range<usize>> {
        self.reply.as_ref()?.read(cx).selected_source_range()
    }
}

pub(crate) fn pin(input: andthen_application::content::Selection) {
    if let Some(app) = andthen_application::workspace::DesktopWorkspace::application()
        && let Err(e) = app.pin_from_view(input, crate::english())
    {
        andthen_application::workspace::jobs::task(async move { Err(e.message(crate::english())) });
    }
}
