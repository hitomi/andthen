//! GPUI reads the same immutable application frame in the library and quick editor.
//! Never open links or fetch document images from untrusted model output.
use super::label;
pub(crate) use andthen_application::ai::chat::Frame as ChatSnapshot;
use andthen_application::ai::chat::{Choice, Picture, Turn};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, ElementExt, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenuItem},
    spinner::Spinner,
    text::{TextView, TextViewState},
};
use gpui_kit_assets::IconName;
use std::{collections::HashMap, sync::Arc};

/// Both the selection tip and the full conversation display untrusted text.
/// Keep the original answer for copy/pin and prevent document network loads.
pub(crate) fn reply_state(text: &str, cx: &mut App) -> Entity<TextViewState> {
    cx.new(|cx| {
        TextViewState::markdown(text, cx)
            .selectable(true)
            .scrollable(false)
    })
}

pub(crate) fn reply_view(answer: &Entity<TextViewState>) -> TextView {
    TextView::new(answer)
        .selectable(true)
        .scrollable(false)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(|_, _| None)
}

/// An empty selection means the entire answer. A selection without a
/// source mapping must never silently expand to the entire answer.
pub(crate) fn answer_range(
    answer: &Entity<TextViewState>,
    cx: &mut App,
) -> Result<Option<std::ops::Range<usize>>, ()> {
    let editor = answer.read(cx);
    let range = editor.selected_source_range();
    if range.is_none() && !editor.selected_text().is_empty() {
        crate::feedback::show(
            label(
                "无法定位所选原文，请重新选择。",
                "Select the original text again.",
            )
            .into(),
            cx,
        );
        return Err(());
    }
    Ok(range)
}

/// A Markdown view's built-in Copy action bypasses the application writer.
/// Capture it only in this reply subtree and require an exact source range.
pub(crate) fn answer_view(
    answer: &Entity<TextViewState>,
    resolve: impl Fn(std::ops::Range<usize>) -> Option<andthen_application::content::Selection>
    + 'static,
) -> Div {
    let editor = answer.clone();
    let body = div().min_w_0().child(reply_view(answer));
    #[cfg(feature = "operation-probe")]
    let body = body.on_children_prepainted(|bounds, w, _| {
        if let Some(rect) = bounds.first() {
            crate::operations::probe::record(
                w,
                "reply-start",
                &Bounds::new(rect.origin, size(px(2.), rect.size.height)),
            );
        }
    });
    body.capture_action(move |_: &gpui_component::input::Copy, w, cx| {
        let state = editor.read(cx);
        if state.selected_text().is_empty() {
            return;
        }
        cx.stop_propagation();
        if let Some(selection) = editor.read(cx).selected_source_range().and_then(&resolve) {
            crate::platform::copy_selected_text(&selection, w, cx);
        } else {
            crate::feedback::show(
                label(
                    "请重新选择一段已完成的回答。",
                    "Select part of a completed answer again.",
                )
                .into(),
                cx,
            );
        }
    })
}

type HitLocation = (
    String,
    uuid::Uuid,
    Option<String>,
    Option<std::ops::Range<usize>>,
);

#[cfg(feature = "operation-probe")]
impl super::Library {
    pub(crate) fn reply_range(&self, cx: &App) -> Option<std::ops::Range<usize>> {
        let chat = self.chat.read(cx);
        chat.replies
            .get(&chat.data.turns.last()?.id)?
            .read(cx)
            .selected_source_range()
    }
    pub(crate) fn shows_match(&self, hit: &andthen_application::pages::Hit, cx: &App) -> bool {
        let chat = self.chat.read(cx);
        chat.reveal.is_none()
            && chat
                .selected_hit
                .as_ref()
                .is_some_and(|(id, turn, field, range)| {
                    id.parse::<uuid::Uuid>().ok() == Some(hit.owner)
                        && Some(*turn) == hit.turn
                        && *field == hit.field
                        && *range == hit.range
                })
    }
}

pub(crate) struct Chat {
    overlay: Option<u64>,
    data: ChatSnapshot,
    composer: Entity<TextareaState>,
    fields: HashMap<String, Entity<TextareaState>>,
    replies: HashMap<String, Entity<TextViewState>>,
    images: HashMap<u64, Arc<Image>>,
    scroll: ScrollHandle,
    selected_hit: Option<HitLocation>,
    reveal: Option<usize>,
    show_details: bool,
    // Ignore stale host echoes while newer edits are still queued.
    pending: Option<SharedString>,
}

fn pair(key: &str, text: &str) -> String {
    serde_json::json!({"key": key, "text": text}).to_string()
}

fn tool(id: impl Into<ElementId>, icon: IconName, title: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(icon)
        .tooltip(title)
        .accessibility_label(title)
}

fn row() -> Div {
    div().flex().items_center().gap(px(5.)).min_w_0()
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().gap(px(10.))
}

impl Chat {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_overlay(None, w, cx)
    }

    fn sender(&self) -> impl Fn(&str, &str, &str) + Copy + use<> {
        let target = self.overlay;
        let epoch = self.data.epoch;
        move |op, id, value| {
            if op != "chat.new"
                && !target
                    .or_else(|| crate::conversation::library_token(id))
                    .is_some_and(|token| crate::conversation::controls(token, target.is_none()))
            {
                return;
            }
            let (op, value) = if epoch != 0
                && matches!(
                    op,
                    "chat.question"
                        | "chat.send"
                        | "chat.field"
                        | "chat.template"
                        | "chat.model"
                        | "chat.context"
                ) {
                let Some(event) = andthen_application::ai::composer::route(epoch, id, op, value)
                else {
                    return;
                };
                (event, "")
            } else {
                (op, value)
            };
            match target {
                Some(token) => crate::overlay::send(token, op, id, value),
                None => {
                    if let Some(owner) = crate::conversation::library_token(id) {
                        crate::conversation::command(owner, op, id, value);
                    } else if op == "chat.new" {
                        crate::conversation::new_draft();
                    }
                }
            }
        }
    }

    pub(crate) fn with_overlay(
        overlay: Option<u64>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(w, cx)
                .auto_grow(1, 6)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder(label("输入问题…", "Ask a question…"))
        });
        if overlay.is_none() {
            crate::lifecycle::watch_library_input(&composer, TextareaState::is_composing, cx);
        }
        cx.subscribe_in(&composer, w, |this, input, event: &InputEvent, _, cx| {
            let state = input.read(cx);
            if state.is_composing() || this.data.id.is_empty() {
                return;
            }
            match event {
                InputEvent::Change => {
                    let text = state.value();
                    (this.sender())("chat.question", &this.data.id, &text);
                    this.pending = Some(text);
                    cx.notify();
                }
                InputEvent::PressEnter { shift: false, .. } if !this.data.busy => this.submit(cx),
                _ => {}
            }
        })
        .detach();
        cx.on_release(|this, cx| {
            for (_, image) in this.images.drain() {
                image.remove_asset(cx);
            }
        })
        .detach();
        Self {
            overlay,
            data: ChatSnapshot::default(),
            composer,
            fields: HashMap::new(),
            replies: HashMap::new(),
            images: HashMap::new(),
            scroll: ScrollHandle::new(),
            selected_hit: None,
            reveal: None,
            show_details: false,
            pending: None,
        }
    }

    pub(crate) fn focused_editor(&self, w: &Window, cx: &App) -> Option<Entity<TextareaState>> {
        if self.data.id.is_empty() || (self.data.busy && self.data.draft) {
            return None;
        }
        self.fields
            .values()
            .chain(self.data.can_ask.then_some(&self.composer))
            .find(|field| field.focus_handle(cx).is_focused(w))
            .cloned()
    }

    fn locate_match(&mut self, data: &ChatSnapshot, force: bool) {
        let selected = if self.overlay.is_none() {
            andthen_application::workspace::DesktopWorkspace::library().and_then(|library| {
                let hit = library.navigation_hit(data.id.parse().ok()?)?;
                Some((data.id.clone(), hit.turn?, hit.field, hit.range))
            })
        } else {
            None
        };
        if force || self.selected_hit != selected {
            self.reveal = selected.as_ref().and_then(|(_, wanted, _, _)| {
                data.turns
                    .iter()
                    .position(|turn| turn.id.parse::<uuid::Uuid>().ok() == Some(*wanted))
            });
            self.selected_hit = selected.filter(|_| self.reveal.is_some());
        }
    }

    pub(super) fn reveal_match(&mut self, cx: &mut Context<Self>) {
        self.locate_match(&self.data.clone(), true);
        cx.notify();
    }

    pub(crate) fn apply(&mut self, data: ChatSnapshot, w: &mut Window, cx: &mut Context<Self>) {
        let near_end = self.scroll.max_offset().y + self.scroll.offset().y <= px(32.);
        let switched = self.data.id != data.id;
        self.locate_match(&data, switched);
        if switched || self.data.template_id != data.template_id {
            self.fields.clear();
            self.show_details = false;
        }
        if switched {
            if self.overlay.is_some() && data.can_ask && !data.busy && !data.id.is_empty() {
                w.focus(&self.composer.focus_handle(cx), cx);
            }
            self.pending = None;
            self.replies.clear();
            self.scroll = ScrollHandle::new();
        }
        if self.pending.as_deref() == Some(data.question.as_str()) || (!self.data.busy && data.busy)
        {
            self.pending = None;
        }
        // Programmatic set_value clears undo and marked text. Only do it on
        // session changes or a host change such as accepting the last prompt.
        let editor = self.composer.read(cx);
        if switched
            || (self.pending.is_none()
                && !editor.is_composing()
                && editor.value().as_ref() != data.question)
        {
            self.composer.update(cx, |state, cx| {
                state.set_value(data.question.clone(), w, cx)
            });
        }
        self.fields.retain(|key, _| {
            data.fields
                .iter()
                .any(|field| &field.id == key && field.options.is_empty())
        });
        for field in &data.fields {
            if !field.options.is_empty() || self.fields.contains_key(&field.id) {
                continue;
            }
            let editor = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .auto_grow(1, 5)
                    .soft_wrap(true)
                    .default_value(field.value.clone())
            });
            let id = data.id.clone();
            let key = field.id.clone();
            if self.overlay.is_none() {
                crate::lifecycle::watch_library_input(&editor, TextareaState::is_composing, cx);
            }
            cx.subscribe_in(&editor, w, move |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change)
                    && this.data.id == id
                    && this.fields.get(&key) == Some(input)
                    && !input.read(cx).is_composing()
                {
                    (this.sender())("chat.field", &id, &pair(&key, &input.read(cx).value()));
                }
            })
            .detach();
            self.fields.insert(field.id.clone(), editor);
        }
        let mut images = HashMap::new();
        for picture in data
            .images
            .iter()
            .chain(data.turns.iter().flat_map(|t| &t.images))
        {
            if let Some(png) = &picture.png {
                let image = self
                    .images
                    .remove(&picture.key)
                    .unwrap_or_else(|| Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec())));
                images.insert(picture.key, image);
            }
        }
        for (_, image) in self.images.drain() {
            image.remove_asset(cx);
        }
        self.images = images;
        if !data.turns.is_empty()
            && self.reveal.is_none()
            && (switched || near_end || data.turns.len() > self.data.turns.len())
        {
            self.scroll.scroll_to_bottom();
        }
        for (index, turn) in data.turns.iter().enumerate() {
            if !switched
                && self
                    .data
                    .turns
                    .get(index)
                    .is_some_and(|old| old.id == turn.id && Arc::ptr_eq(&old.answer, &turn.answer))
            {
                continue;
            }
            if let Some(view) = self.replies.get(&turn.id) {
                view.update(cx, |state, cx| state.set_text(&turn.answer, cx));
            } else {
                let view = reply_state(&turn.answer, cx);
                self.replies.insert(turn.id.clone(), view);
            }
        }
        self.data = data;
        cx.notify();
    }

    fn submit(&self, cx: &App) {
        let send = self.sender();
        if self.data.busy {
            send("chat.stop", &self.data.id, "");
            return;
        }
        if self.data.unsaved
            || self.composer.read(cx).is_composing()
            || self
                .fields
                .values()
                .any(|editor| editor.read(cx).is_composing())
        {
            return;
        }
        let text = self.composer.read(cx).value();
        if self.data.can_ask && text.trim().is_empty() {
            return;
        }
        self.scroll.scroll_to_bottom();
        send("chat.send", &self.data.id, &text)
    }

    fn picker(
        &self,
        op: &'static str,
        current: &str,
        title: &str,
        choices: &[Choice],
        key: Option<String>,
    ) -> impl IntoElement {
        let send = self.sender();
        let session = self.data.id.clone();
        let choices = choices.to_vec();
        let current = current.to_owned();
        let title = title.to_owned();
        let id = SharedString::from(format!("{op}-{}", key.as_deref().unwrap_or_default()));
        let short = if title.chars().count() > 20 {
            format!("{}…", title.chars().take(19).collect::<String>())
        } else {
            title.clone()
        };
        Button::new(id)
            .ghost()
            .small()
            .label(short)
            .tooltip(title)
            .dropdown_caret(true)
            .disabled(self.data.busy)
            .dropdown_menu(move |mut menu, _, _| {
                for choice in &choices {
                    let session = session.clone();
                    let value = key
                        .as_ref()
                        .map(|k| pair(k, &choice.id))
                        .unwrap_or_else(|| choice.id.clone());
                    menu = menu.item(
                        PopupMenuItem::new(choice.label.clone())
                            .checked(current == choice.id)
                            .on_click(move |_, _, _| send(op, &session, &value)),
                    );
                }
                let session = session.clone();
                match op {
                    "chat.model" => menu.separator().item(
                        PopupMenuItem::new(label("设置 AI…", "AI Settings…"))
                            .icon(IconName::Settings)
                            .on_click(move |_, _, _| send("chat.settings", &session, "")),
                    ),
                    "chat.template" => menu.separator().item(
                        PopupMenuItem::new(label("管理模板…", "Manage templates…"))
                            .icon(IconName::SlidersHorizontal)
                            .on_click(move |_, _, _| send("chat.manage", &session, "")),
                    ),
                    _ => menu,
                }
            })
    }

    fn header(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let send = self.sender();
        let s = &self.data;
        let id = s.id.clone();
        let expand = id.clone();
        let header = row().h(px(44.)).px(px(14.));
        #[cfg(target_os = "macos")]
        let header = if self.overlay.is_some() {
            crate::chrome::header(w, cx, false).gap(px(5.)).pr(px(12.))
        } else {
            header
        };
        #[cfg(not(target_os = "macos"))]
        let _ = w;
        header
            .flex_shrink_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(self.overlay.is_some(), |v| v.pl(px(6.)))
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(s.title.clone()),
            )
            .when(s.models.is_empty(), |d| {
                d.child(
                    Button::new("ai-settings")
                        .small()
                        .ghost()
                        .label(label("设置 AI…", "AI Settings…"))
                        .on_click(move |_, _, _| send("chat.settings", &id, "")),
                )
            })
            .when(!s.models.is_empty(), |d| {
                d.child(self.picker(
                    "chat.model",
                    &s.model_id,
                    if s.model.is_empty() {
                        label("选择模型", "Select model")
                    } else {
                        &s.model
                    },
                    &s.models,
                    None,
                ))
            })
            .child(
                tool(
                    "chat-details",
                    IconName::Info,
                    label("会话详情与上下文", "Details and context"),
                )
                .toggled(self.show_details)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_details = !this.show_details;
                    cx.notify();
                })),
            )
            .when(self.overlay.is_some(), |row| {
                row.child(
                    tool(
                        "open-library",
                        IconName::ArrowUpRight,
                        if s.expandable {
                            label("在资料库打开", "Open in Library")
                        } else {
                            label("发送截图后可展开完整对话", "Send the capture first")
                        },
                    )
                    .disabled(!s.expandable)
                    .on_click(move |_, _, _| send("expand", &expand, "")),
                )
            })
    }

    fn pictures(&self, pictures: &[Picture], edit: bool, cx: &App) -> Div {
        let send = self.sender();
        let mut group = column();
        for (i, picture) in pictures.iter().enumerate() {
            let mut line = row()
                .child(
                    div()
                        .w(px(80.))
                        .h(px(58.))
                        .flex_shrink_0()
                        .rounded(px(7.))
                        .overflow_hidden()
                        .bg(cx.theme().muted)
                        .when_some(self.images.get(&picture.key), |d, image| {
                            d.child(
                                img(image.clone())
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(picture.title.clone()),
                );
            if edit {
                for (key, icon, title, disabled) in [
                    ("up", IconName::ArrowUp, label("前移", "Move up"), i == 0),
                    (
                        "down",
                        IconName::ArrowDown,
                        label("后移", "Move down"),
                        i + 1 == pictures.len(),
                    ),
                    (
                        "remove",
                        IconName::X,
                        label("移除此图", "Remove image"),
                        false,
                    ),
                ] {
                    let session = self.data.id.clone();
                    line = line.child(
                        tool((key, i), icon, title)
                            .disabled(disabled || self.data.busy)
                            .on_click(move |_, _, _| {
                                send("chat.images", &session, &pair(&i.to_string(), key))
                            }),
                    );
                }
            }
            group = group.child(line);
        }
        group
    }

    fn draft(&self, cx: &App) -> Div {
        let s = &self.data;
        let muted = cx.theme().muted_foreground;
        let mut result = column().gap(px(14.)).child(
            row()
                .child(
                    Icon::new(IconName::TextQuote)
                        .size(px(16.))
                        .text_color(muted),
                )
                .child(self.picker(
                    "chat.template",
                    &s.template_id,
                    &s.template,
                    &s.templates,
                    None,
                )),
        );
        if s.fields.is_empty()
            && s.material.is_empty()
            && s.images.is_empty()
            && s.preview.is_empty()
        {
            result = result.child(
                column()
                    .items_center()
                    .mt(px(42.))
                    .text_color(muted)
                    .child(Icon::new(IconName::MessageSquare).size(px(30.)))
                    .child(label(
                        "输入问题，或添加图片开始对话",
                        "Ask a question or attach an image",
                    )),
            );
        }
        if !s.material.is_empty() {
            result = result.child(
                div()
                    .bg(cx.theme().muted)
                    .p(px(12.))
                    .rounded(px(9.))
                    .child(s.material.clone()),
            );
        }
        if !s.images.is_empty() {
            result = result.child(self.pictures(&s.images, s.can_attach, cx));
        }
        for (i, field) in s.fields.iter().enumerate() {
            let mut line = column()
                .gap(px(4.))
                .child(div().text_color(muted).child(field.label.clone()));
            if field.options.is_empty() {
                if let Some(editor) = self.fields.get(&field.id) {
                    line = line.child(Textarea::new(editor).w_full().disabled(s.busy));
                }
            } else {
                let choice = field
                    .options
                    .iter()
                    .find(|c| c.id == field.value)
                    .map(|c| c.label.as_str())
                    .unwrap_or(&field.value);
                line = line.child(row().id(("parameter", i)).child(self.picker(
                    "chat.field",
                    &field.value,
                    choice,
                    &field.options,
                    Some(field.id.clone()),
                )));
            }
            result = result.child(line);
        }
        if !s.preview.is_empty() {
            result = result.child(
                column()
                    .p(px(12.))
                    .bg(cx.theme().muted)
                    .rounded(px(10.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(muted)
                            .child(label("本次输入预览", "Preview")),
                    )
                    .child(s.preview.clone()),
            );
        }
        result
    }

    fn turn(&self, i: usize, turn: &Turn, cx: &Context<Self>) -> Div {
        let send = self.sender();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let mut body = column().flex_shrink_0().w_full();
        if !turn.images.is_empty() {
            body = body.child(self.pictures(&turn.images, false, cx));
        }
        body = body
            .child(
                div().flex().justify_end().pl(px(28.)).child(
                    div()
                        .min_w_0()
                        .px(px(13.))
                        .py(px(9.))
                        .rounded(px(15.))
                        .bg(theme.primary.opacity(0.1))
                        .child(turn.prompt.clone()),
                ),
            )
            .child(
                row()
                    .text_size(px(12.))
                    .text_color(muted)
                    .when(turn.retry, |el| {
                        el.child(Icon::new(IconName::RotateCcw).size(px(12.)))
                    })
                    .child(div().truncate().child(turn.model.clone()))
                    .child(turn.time.clone()),
            );
        let answer = self.replies[&turn.id].clone();
        let has_text = !turn.answer.trim().is_empty();
        if has_text {
            let epoch = self.data.epoch;
            let id = self.data.id.clone();
            let key = turn.id.clone();
            let displayed = turn.answer.clone();
            body = body.child(answer_view(&answer, move |range| {
                andthen_application::ai::chat::selection(epoch, &id, &key, &displayed, Some(range))
            }));
        }
        if turn.running {
            return body.child(
                row()
                    .text_color(muted)
                    .text_size(px(12.))
                    .child(Spinner::new().small())
                    .child(label("正在回复…", "Responding…")),
            );
        }
        if !turn.issue.is_empty() {
            body = body.child(
                div()
                    .text_color(muted)
                    .text_size(px(12.))
                    .child(turn.issue.clone()),
            );
        }
        let mut actions = row().gap(px(1.)).text_color(muted);
        if has_text {
            for (op, icon, title) in [
                ("chat.copy", IconName::Copy, label("复制", "Copy")),
                ("chat.pin", IconName::Pin, label("贴屏", "Pin")),
                (
                    "chat.process",
                    IconName::Ellipsis,
                    label("继续处理", "More actions"),
                ),
                (
                    "chat.note",
                    IconName::SquarePen,
                    label("存笔记", "Save as note"),
                ),
                ("chat.script", IconName::Code, label("脚本", "Script")),
                (
                    "chat.qr",
                    IconName::QrCode,
                    label("生成二维码", "Generate QR code"),
                ),
                (
                    "chat.input",
                    IconName::MessageCirclePlus,
                    label("用作新输入", "Use as input"),
                ),
            ] {
                let id = self.data.id.clone();
                let key = turn.id.clone();
                let displayed = turn.answer.clone();
                let text = answer.clone();
                let epoch = self.data.epoch;
                actions = actions.child(tool((op, i), icon, title).on_click(move |_, w, cx| {
                    use andthen_application::{ai::chat, workspace::DesktopWorkspace};
                    let Some(app) = DesktopWorkspace::application() else {
                        return;
                    };
                    let Ok(range) = answer_range(&text, cx) else {
                        return;
                    };
                    let Some(input) = chat::selection(epoch, &id, &key, &displayed, range) else {
                        return;
                    };
                    let accepted = match op {
                        "chat.copy" => {
                            crate::platform::copy_selected_text(&input, w, cx);
                            true
                        }
                        "chat.pin" => app.pin_from_view(input, crate::english()).is_ok(),
                        "chat.process" => {
                            let id = id.clone();
                            let key = key.clone();
                            let displayed = displayed.clone();
                            cx.defer(move |cx| {
                                crate::operations::open_selection(
                                    input,
                                    move || {
                                        chat::selection(epoch, &id, &key, &displayed, None)
                                            .is_some()
                                    },
                                    || {},
                                    cx,
                                )
                            });
                            true
                        }
                        "chat.qr" => crate::qr::open_selection(input, cx),
                        "chat.note" => {
                            let save = chat::save_note(&id, &key, input);
                            cx.spawn(async move |cx| {
                                let result = match save {
                                    Ok(save) => save.receipt().await,
                                    Err(error) => Err(error),
                                };
                                cx.update(|cx| {
                                    let message = match result {
                                        Ok(_) => label("已保存为笔记。", "Saved as a note.").into(),
                                        Err(error) => error.message(crate::english()),
                                    };
                                    crate::feedback::show(message, cx);
                                });
                            })
                            .detach();
                            true
                        }
                        "chat.script" => app.open_script(input),
                        "chat.input" => app.ask_answer(input),
                        _ => false,
                    };
                    if !accepted {
                        crate::feedback::show(crate::feedback::window_error().into(), cx);
                    }
                }));
            }
        }
        let session = self.data.id.clone();
        let key = turn.id.clone();
        let composer = self.composer.clone();
        actions = actions
            .child(div().flex_1())
            .child(
                tool(("ask", i), IconName::Reply, label("追问", "Follow up"))
                    .on_click(move |_, w, cx| w.focus(&composer.focus_handle(cx), cx)),
            )
            .child(
                tool(
                    ("retry", i),
                    IconName::RotateCcw,
                    label("按原快照重试", "Retry original request"),
                )
                .disabled(self.data.busy || self.data.unsaved)
                .on_click(move |_, _, _| send("chat.retry", &session, &pair(&key, ""))),
            );
        #[cfg(feature = "operation-probe")]
        let actions = crate::operations::probe::measure(actions, 2, "reply-process");
        // TextView clears an outside click during mouse-down capture, before
        // these buttons can read the source range from the answer.
        body = body.child(actions.keep_text_selection(("reply-actions", i)));
        if turn.complete && (self.show_details || turn.excluded) {
            let session = self.data.id.clone();
            let key = turn.id.clone();
            body = body.child(
                row().child(
                    Button::new(("context", i))
                        .ghost()
                        .small()
                        .icon(if turn.excluded {
                            IconName::Square
                        } else {
                            IconName::SquareCheck
                        })
                        .label(if turn.excluded {
                            label("已从上下文排除", "Excluded from context")
                        } else {
                            label("包含在上下文中", "Include in context")
                        })
                        .disabled(self.data.busy)
                        .on_click(move |_, _, _| send("chat.context", &session, &pair(&key, ""))),
                ),
            );
        }
        body
    }

    fn composer(&self, cx: &Context<Self>) -> Div {
        let send = self.sender();
        let s = &self.data;
        let mut input = row()
            .gap(px(4.))
            .items_end()
            .px(px(8.))
            .py(px(7.))
            .rounded(px(17.))
            .shadow(super::style::lift(cx, false))
            .border_1()
            .border_color(cx.theme().border)
            .bg(super::style::canvas(cx));
        if s.can_attach {
            let id = s.id.clone();
            input = input.child(
                tool(
                    "attach",
                    IconName::Paperclip,
                    label("添加图片…", "Attach images…"),
                )
                .disabled(s.busy)
                .on_click(move |_, _, _| send("chat.images", &id, "add")),
            );
        }
        if s.can_paste {
            let id = s.id.clone();
            input = input.child(
                tool(
                    "paste",
                    IconName::ClipboardPaste,
                    label("粘贴文字", "Paste text"),
                )
                .disabled(s.busy)
                .on_click(move |_, _, _| send("chat.paste", &id, "")),
            );
        }
        if s.can_ask {
            input = input.child(
                div().flex_1().min_w_0().child(
                    Textarea::new(&self.composer)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .disabled(s.draft && s.busy)
                        .aria_label(label("输入问题", "Message")),
                ),
            );
        } else {
            input = input.child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(label("按模板发送", "Send using template")),
            );
        }
        let disabled = !s.busy
            && (s.unsaved || (s.can_ask && self.composer.read(cx).value().trim().is_empty()));
        let (icon, title) = if s.busy {
            (IconName::CircleStop, label("停止生成", "Stop"))
        } else {
            (IconName::ArrowUp, label("发送", "Send"))
        };
        input.child(
            Button::new("send-message")
                .primary()
                .with_size(px(28.))
                .rounded(px(14.))
                .icon(icon)
                .tooltip(title)
                .accessibility_label(title)
                .disabled(disabled)
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
        )
    }
}

impl Render for Chat {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let send = self.sender();
        let s = &self.data;
        let mut root = column().size_full().min_h_0().gap_0().text_size(px(13.));
        if s.id.is_empty() {
            return root
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::MessageSquare).size(px(30.)))
                .child(if s.issue.is_empty() {
                    label(
                        "选择会话或开始新对话",
                        "Select a conversation or start a new one",
                    )
                    .to_owned()
                } else {
                    s.issue.clone()
                })
                .child(
                    Button::new("chat-new")
                        .small()
                        .label(label("新建对话", "New chat"))
                        .on_click(move |_, _, _| send("chat.new", "", "")),
                );
        }
        #[cfg(windows)]
        if self.overlay.is_some() {
            root = root.child(crate::chrome::title(
                label("AI 对话", "AI conversation"),
                w,
                cx,
            ));
        }
        root = root.child(self.header(w, cx));
        let mut feed = column()
            .flex_shrink_0()
            .w_full()
            .max_w(px(750.))
            .p(px(18.))
            .gap(px(24.))
            .text_size(px(14.));
        if self.show_details {
            feed = feed.child(
                column()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(s.template.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(s.body.clone()),
                    ),
            );
        }
        if s.draft {
            feed = feed.child(self.draft(cx));
        } else {
            for (i, turn) in s.turns.iter().enumerate() {
                let highlighted = self
                    .selected_hit
                    .as_ref()
                    .is_some_and(|(_, id, _, _)| turn.id.parse::<uuid::Uuid>().ok() == Some(*id));
                feed = feed.child(self.turn(i, turn, cx).when(highlighted, |row| {
                    row.border_l_2().border_color(cx.theme().primary)
                }));
            }
            if let Some(position) = self.reveal.take() {
                let index = position + usize::from(self.show_details);
                let scroll = self.scroll.clone();
                feed = feed.on_children_prepainted(move |bounds, w, _| {
                    if let (Some(top), Some(target)) = (bounds.first(), bounds.get(index)) {
                        let y = top.origin.y - target.origin.y;
                        let scroll = scroll.clone();
                        w.on_next_frame(move |w, _| {
                            scroll.set_offset(point(px(0.), y));
                            w.refresh();
                        });
                    }
                });
            }
        }
        let mut transcript = div()
            .id("chat-transcript")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .items_center()
            .child(feed);
        if s.busy && !s.turns.iter().any(|t| t.running) {
            transcript = transcript.child(
                row()
                    .text_color(cx.theme().muted_foreground)
                    .child(Spinner::new().small())
                    .child(label("正在处理本地输入", "Preparing input…")),
            );
        }
        let mut content = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(transcript);
        if !s.issue.is_empty() || s.unsaved {
            let id = s.id.clone();
            let issue = if s.issue.is_empty() {
                label("回答尚未写入资料库。", "Reply not yet saved.").to_owned()
            } else {
                s.issue.clone()
            };
            let notice = row()
                .occlude()
                .p(px(9.))
                .bg(cx.theme().background)
                .shadow_md()
                .rounded(px(10.))
                .child(Icon::new(IconName::CircleAlert).size(px(16.)))
                .child(div().flex_1().child(issue))
                .when(s.unsaved, |d| {
                    d.child(
                        Button::new("save-chat")
                            .small()
                            .label(label("重试保存", "Retry save"))
                            .disabled(s.busy)
                            .on_click(move |_, _, _| send("chat.save", &id, "")),
                    )
                });
            content = content.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(12.))
                    .right(px(12.))
                    .child(notice),
            );
        }
        let body = root
            .child(content)
            .child(div().flex_shrink_0().p(px(12.)).child(self.composer(cx)));
        if self.overlay.is_none()
            && let Some(request) = crate::conversation::library_request(&s.id)
        {
            let epoch = s.epoch;
            let window = w.window_handle().window_id();
            crate::overlay::after_content(w, move |w, cx| {
                let ready = crate::shell::library_window() == Some(window)
                    && w.is_visible()
                    && w.is_window_active()
                    && w.focused(cx).is_some();
                crate::conversation::library_presented(request, epoch, ready);
            });
        }
        body
    }
}
