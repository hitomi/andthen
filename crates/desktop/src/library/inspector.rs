//! Record metadata, editable tags and remarks, OCR and copy provenance.
//! The application library owns the selected copy for every delivery.
use super::{Editor, NoteBuffer, command, label, send, tool};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable, StyledExt,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement,
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use andthen_application::inspector::Event;
use std::sync::Arc;

fn timestamp(unix: f64) -> String {
    jiff::Timestamp::from_second(unix.floor() as i64)
        .map(|v| {
            v.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

impl InspectorSnapshot {
    fn controls(&mut self, controls: andthen_application::inspector::Controls) {
        self.events = controls.events;
        self.revision = controls.revision;
        self.loading = controls.loading;
        self.requested = controls.requested;
        self.more = controls.more;
        self.timeline_failed = controls.failed;
        self.editable = controls.editable;
    }
    pub(super) fn attach(
        &mut self,
        library: &andthen_application::pages::Library,
        book: Option<&andthen_core::browse::drafts::DraftBook>,
    ) {
        let Some(view) = library.inspector_view(crate::english()) else {
            return;
        };
        let Some(info) = library.inspection(book) else {
            return;
        };
        self.id = info.id;
        self.visible = true;
        self.created = timestamp(view.created + 978_307_200.);
        self.last_used = timestamp(view.used);
        self.issue = view.issue;
        self.offline = view.offline;
        self.controls(view.controls);
        self.failure = label(
            "文字识别不可用，请重试。",
            "Text recognition is unavailable. Try again.",
        )
        .to_owned();
        self.title = info
            .title
            .as_ref()
            .map(super::page::title)
            .unwrap_or_default();
        if let Some((state, failure)) = info.recognition {
            self.recognition = state.to_owned();
            if let Some(message) = failure {
                self.failure = message;
            }
        }
        self.source = info.source;
        self.url = info.url;
        self.selected = info.selected;
        self.filtered = info.filtered;
        self.manual = info.manual;
        self.dirty = info.dirty;
        self.tags = info.tags;
        self.comment = info.comment;
        self.ocr = info.ocr.into();
        self.input = andthen_application::pages::delivery::ActiveSource::freeze();
    }
}

#[derive(Default)]
pub(super) struct InspectorSnapshot {
    pub(super) visible: bool,
    editable: bool,
    dirty: bool,
    id: String,
    title: String,
    source: String,
    url: String,
    created: String,
    last_used: String,
    offline: String,
    tags: String,
    comment: String,
    issue: String,
    recognition: String,
    failure: String,
    ocr: SharedString,
    input: Option<andthen_application::pages::delivery::ActiveSource>,
    revision: String,
    selected: String,
    manual: bool,
    filtered: bool,
    events: Arc<Vec<Arc<Event>>>,
    requested: bool,
    loading: bool,
    more: bool,
    timeline_failed: bool,
}

pub(super) struct Inspector {
    data: InspectorSnapshot,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    tag_buffer: NoteBuffer,
    comment_buffer: NoteBuffer,
    tags: Entity<InputState>,
    comment: Entity<TextareaState>,
    ocr: Entity<TextareaState>,
    source_url: Entity<InputState>,
}

impl Inspector {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let tags = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(label("标签，用逗号分隔", "Tags, separated by commas"))
        });
        let comment = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(3)
                .soft_wrap(true)
                .placeholder(label("添加备注", "Add a comment"))
        });
        crate::lifecycle::watch_library_input(&tags, InputState::is_composing, cx);
        cx.subscribe_in(&tags, w, |s, field, event: &InputEvent, _, cx| {
            let f = field.read(cx);
            if matches!(event, InputEvent::Change)
                && s.data.editable
                && !f.is_composing()
                && let Some(change) = s.tag_buffer.change(f.value())
            {
                send("inspector.tags", &s.data.id, &change);
            }
        })
        .detach();
        crate::lifecycle::watch_library_input(&comment, TextareaState::is_composing, cx);
        cx.subscribe_in(&comment, w, |s, field, event: &InputEvent, _, cx| {
            let f = field.read(cx);
            if matches!(event, InputEvent::Change)
                && s.data.editable
                && !f.is_composing()
                && let Some(change) = s.comment_buffer.change(f.value())
            {
                send("inspector.comment", &s.data.id, &change);
            }
        })
        .detach();
        Self {
            data: InspectorSnapshot::default(),
            focus: cx.focus_handle(),
            previous: None,
            tag_buffer: NoteBuffer::default(),
            comment_buffer: NoteBuffer::default(),
            tags,
            comment,
            ocr: cx.new(|cx| TextareaState::new(w, cx).rows(7).soft_wrap(true)),
            source_url: cx.new(|cx| InputState::new(w, cx)),
        }
    }

    pub(super) fn focused_editor(&self, w: &Window, cx: &App) -> Option<Editor> {
        if self.tags.focus_handle(cx).is_focused(w) {
            Some(Editor::Input(self.tags.clone()))
        } else if self.comment.focus_handle(cx).is_focused(w) {
            Some(Editor::Area(self.comment.clone()))
        } else {
            None
        }
    }

    pub(super) fn apply(&mut self, d: InspectorSnapshot, w: &mut Window, cx: &mut Context<Self>) {
        if !d.visible && !self.data.visible {
            return;
        }
        if d.requested
            && let Some(library) = andthen_application::workspace::DesktopWorkspace::library()
        {
            let (wake, receive) = async_channel::bounded(1);
            library.read_inspector(
                &d.id,
                |date| timestamp(date + 978_307_200.),
                move || {
                    let _ = wake.try_send(());
                },
            );
            let id = d.id.clone();
            let owner = std::rc::Rc::downgrade(&library);
            cx.spawn(async move |this, cx| {
                let _ = receive.recv().await;
                let _ = this.update(cx, |panel, cx| {
                    if panel.data.visible
                        && panel.data.id == id
                        && let Some(library) = owner.upgrade()
                        && library.active_card().is_some_and(|card| card.id == id)
                        && let Some(view) = library.inspector_view(crate::english())
                    {
                        panel.data.controls(view.controls);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let changed = d.id != self.data.id;
        if d.visible && changed {
            if !self.data.visible {
                self.previous = w.focused(cx);
            }
            w.focus(&self.focus, cx);
        } else if !d.visible
            && self.focus.contains_focused(w, cx)
            && let Some(f) = self.previous.take()
        {
            w.focus(&f, cx);
        }
        let tags = self.tags.read(cx);
        if changed
            || (!tags.is_composing()
                && self.data.tags == tags.value().as_str()
                && self.data.tags != d.tags)
        {
            self.tag_buffer.loaded(d.tags.clone().into());
            self.tags
                .update(cx, |f, cx| f.set_value(d.tags.clone(), w, cx));
        }
        let comment = self.comment.read(cx);
        if changed
            || (!comment.is_composing()
                && self.data.comment == comment.value().as_str()
                && self.data.comment != d.comment)
        {
            self.comment_buffer.loaded(d.comment.clone().into());
            self.comment
                .update(cx, |f, cx| f.set_value(d.comment.clone(), w, cx));
        }
        if changed || d.ocr != self.data.ocr {
            self.ocr
                .update(cx, |f, cx| f.set_value(d.ocr.clone(), w, cx));
        }
        if changed || d.url != self.data.url {
            self.source_url
                .update(cx, |f, cx| f.set_value(d.url.clone(), w, cx));
        }
        self.data = d;
        cx.notify();
    }

    fn action(&self, op: &'static str, title: &'static str) -> Button {
        let id = self.data.id.clone();
        let focus = self.focus.clone();
        Button::new(op)
            .small()
            .ghost()
            .label(title)
            .on_click(move |_, w, cx| {
                w.focus(&focus, cx);
                send(op, &id, "");
            })
    }

    fn metadata(&self, cx: &App) -> Div {
        let d = &self.data;
        let theme = cx.theme();
        let row = |name: &'static str, value: &str| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(div().text_color(theme.muted_foreground).child(name))
                .child(
                    div()
                        .flex_1()
                        .text_right()
                        .truncate()
                        .child(value.to_owned()),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!d.title.is_empty(), |v| {
                v.child(
                    div()
                        .font_semibold()
                        .text_size(px(15.))
                        .line_clamp(3)
                        .child(d.title.clone()),
                )
            })
            .when(!d.source.is_empty(), |v| {
                v.child(row(label("来源", "Source"), &d.source))
            })
            .when(!d.url.is_empty(), |v| {
                v.child(
                    Input::new(&self.source_url)
                        .small()
                        .readonly(true)
                        .appearance(false),
                )
            })
            .child(row(label("首次创建", "Created"), &d.created))
            .child(row(label("上次使用", "Last used"), &d.last_used))
            .when(!d.offline.is_empty(), |v| {
                v.child(
                    div()
                        .mt_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .p_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::HardDrive).small())
                        .child(div().flex_1().child(d.offline.clone()))
                        .child(command(
                            "inspector.retry",
                            IconName::RefreshCw,
                            label("重新检查", "Check again"),
                            &d.id,
                        )),
                )
            })
    }

    fn drafts(&self, cx: &App) -> Div {
        let d = &self.data;
        Self::section(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_semibold()
                            .child(label("标签与备注", "Tags & comments")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when(d.dirty, |v| {
                                let focus = self.focus.clone();
                                let id = d.id.clone();
                                v.child(
                                    tool(
                                        "inspector.discard",
                                        IconName::RotateCcw,
                                        label("撤销改动", "Discard changes"),
                                    )
                                    .on_click(
                                        move |_, w, cx| {
                                            w.focus(&focus, cx);
                                            send("inspector.discard", &id, "");
                                        },
                                    ),
                                )
                            })
                            .child(
                                self.action("inspector.save", label("保存", "Save"))
                                    .primary()
                                    .disabled(!d.dirty),
                            ),
                    ),
            )
            .child(Input::new(&self.tags).small())
            .child(Textarea::new(&self.comment).small())
            .when(!d.issue.is_empty(), |v| {
                v.child(div().text_color(cx.theme().danger).child(d.issue.clone()))
            })
    }

    fn section(cx: &App) -> Div {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(cx.theme().border)
    }

    fn recognition(&self, cx: &App) -> Div {
        let d = &self.data;
        let state = d.recognition.as_str();
        let busy = matches!(state, "queued" | "recognizing");
        let status = match state {
            "queued" => label("等待识别…", "Queued…"),
            "recognizing" => label("正在识别…", "Recognizing…"),
            "empty" => label("没有识别到文字", "No text found"),
            "failed" => &d.failure,
            _ => "",
        };
        let action = match state {
            "failed" => label("重试", "Retry"),
            "pending" => label("开始识别", "Recognize"),
            _ => label("重新识别", "Recognize again"),
        };
        let use_result = |op: &'static str, icon, title: &'static str| {
            let input = d.input.clone();
            tool(op, icon, title).on_click(move |_, _, cx| {
                let Some(source) = input.clone() else { return };
                if op == "inspector.ai" {
                    source.ocr(crate::english());
                } else {
                    super::text::submit(
                        andthen_application::pages::delivery::TextJob::ocr(
                            &source,
                            op == "inspector.qr",
                        ),
                        None,
                        cx,
                    );
                }
            })
        };
        Self::section(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_semibold()
                            .child(label("识别文字", "Recognized text")),
                    )
                    .when(busy, |v| v.child(Spinner::new().small()))
                    .when(!busy && d.offline.is_empty(), |v| {
                        v.child(self.action("inspector.recognize", action))
                    }),
            )
            .when(!status.is_empty(), |v| {
                v.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(status.to_owned()),
                )
            })
            .when(!d.ocr.is_empty(), |v| {
                v.child(Textarea::new(&self.ocr).readonly(true).small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(use_result(
                                "inspector.copy",
                                IconName::Copy,
                                label("复制", "Copy"),
                            ))
                            .child(use_result(
                                "inspector.qr",
                                IconName::QrCode,
                                label("生成二维码", "Make QR code"),
                            ))
                            .child(use_result("inspector.ai", IconName::Sparkles, "AI")),
                    )
            })
    }

    fn timeline(&self, cx: &App) -> Div {
        let d = &self.data;
        let theme = cx.theme();
        let reset = if d.filtered {
            label("恢复筛选", "Use filter")
        } else {
            label("最近复制", "Latest copy")
        };
        Self::section(cx)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_semibold()
                            .child(label("使用时间线", "Usage timeline")),
                    )
                    .when(d.loading, |v| v.child(Spinner::new().small()))
                    .when(d.manual, |v| v.child(self.action("inspector.reset", reset))),
            )
            .when(d.timeline_failed, |v| {
                v.child(self.action("inspector.reload", label("重新加载", "Reload")))
            })
            .child(div().text_color(theme.muted_foreground).child(label(
                "选择一次复制，使用当时的格式和 AI 来源。",
                "Choose a copy to use its format and AI source.",
            )))
            .children(d.events.iter().map(|e| {
                let selected = d.selected == e.id();
                let icon = if selected {
                    IconName::Check
                } else if e.paste() {
                    IconName::ClipboardPaste
                } else {
                    IconName::Circle
                };
                let title = if e.paste() {
                    label("粘贴", "Paste")
                } else {
                    label("复制", "Copy")
                };
                let id = d.id.clone();
                let copy = e.id().to_owned();
                div()
                    .id(SharedString::from(copy.clone()))
                    .flex()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .when(selected, |v| v.bg(theme.primary.opacity(0.09)))
                    .when(!e.paste(), |v| {
                        v.cursor_pointer()
                            .hover(|s| s.bg(theme.accent))
                            .on_click(move |_, _, _| send("inspector.select", &id, &copy))
                    })
                    .child(Icon::new(icon).small().text_color(if selected {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().truncate().child(format!("{title}  {}", e.app())))
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(e.label.clone()),
                            )
                            .when(!e.url().is_empty(), |v| {
                                v.child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .line_clamp(3)
                                        .child(e.url().to_owned()),
                                )
                            }),
                    )
            }))
            .when(d.more, |v| {
                v.child(self.action("inspector.more", label("加载更多", "Load more")))
            })
    }
}

impl Render for Inspector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let d = &self.data;
        let id = d.id.clone();
        let theme = cx.theme();
        div()
            .relative()
            .size_full()
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape"
                    && !s.tags.read(cx).is_composing()
                    && !s.comment.read(cx).is_composing()
                {
                    send("inspector.close", &s.data.id, "");
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .id("inspector-dim")
                    .absolute()
                    .inset_0()
                    .bg(black().opacity(0.15))
                    .on_click(move |_, _, _| send("inspector.close", &id, "")),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(px(348.))
                    .max_w_full()
                    .occlude()
                    .shadow_lg()
                    .bg(theme.background)
                    .text_color(theme.foreground)
                    .text_size(px(13.))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pl_4()
                            .pr_3()
                            .h(px(46.))
                            .flex_none()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .font_semibold()
                                    .text_size(px(15.))
                                    .child(label("详情", "Details")),
                            )
                            .child(command(
                                "inspector.close",
                                IconName::X,
                                label("关闭", "Close"),
                                &d.id,
                            )),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("inspector-{}", d.id)))
                            .flex_1()
                            .min_h_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .p_4()
                                    .child(self.metadata(cx))
                                    .when(d.editable, |v| v.child(self.drafts(cx)))
                                    .when(!d.recognition.is_empty(), |v| {
                                        v.child(self.recognition(cx))
                                    })
                                    .when(
                                        !d.events.is_empty() || d.loading || d.timeline_failed,
                                        |v| v.child(self.timeline(cx)),
                                    ),
                            )
                            .overflow_y_scrollbar(),
                    ),
            )
    }
}
