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

use andthen_application::{
    input::output::Write, inspector::Event, library::Work, pages::delivery::ActiveSource,
    workspace::DesktopWorkspace,
};
use andthen_core::browse::drafts::InspectorField;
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
        self.input = ActiveSource::freeze();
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
    input: Option<ActiveSource>,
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
            if matches!(event, InputEvent::Change) && s.data.editable && !f.is_composing() {
                s.edit(InspectorField::Tags, f.value());
            }
        })
        .detach();
        crate::lifecycle::watch_library_input(&comment, TextareaState::is_composing, cx);
        cx.subscribe_in(&comment, w, |s, field, event: &InputEvent, _, cx| {
            let f = field.read(cx);
            if matches!(event, InputEvent::Change) && s.data.editable && !f.is_composing() {
                s.edit(InspectorField::Comment, f.value());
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

    fn edit(&mut self, field: InspectorField, value: SharedString) {
        let buffer = match field {
            InspectorField::Tags => &mut self.tag_buffer,
            InspectorField::Comment => &mut self.comment_buffer,
        };
        if let Some((base, text)) = buffer.change(value) {
            super::routes::schedule(Work::EditInspector {
                id: self.data.id.clone(),
                field,
                base: base.into(),
                text: text.into(),
            });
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
        if changed || d.selected != self.data.selected || d.ocr != self.data.ocr {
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

    fn use_ocr(
        &self,
        op: &'static str,
        require_range: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(source), Some(owner), Some(app)) = (
            self.data.input.clone(),
            super::routes::Binding::active(),
            DesktopWorkspace::application(),
        ) else {
            return;
        };
        let field = self.ocr.clone();
        let state = field.read(cx);
        let ranges = state.selections();
        let stale = label(
            "无法定位所选识别文字，请重新选择。",
            "Select the recognized text again.",
        );
        let [(range, _)] = ranges.as_slice() else {
            return crate::feedback::show(stale.into(), cx);
        };
        if require_range && (range.is_empty() || !state.is_copyable()) {
            return;
        }
        let displayed = self.data.ocr.clone();
        if state.is_composing() || state.value().as_str() != displayed.as_str() {
            return crate::feedback::show(stale.into(), cx);
        }
        let read = source.ocr_job(
            displayed.as_str().into(),
            (!range.is_empty()).then(|| range.clone()),
        );
        let Ok(read) = read else {
            return crate::feedback::show(stale.into(), cx);
        };
        let intent = (op == "inspector.copy").then(crate::platform::copy_intent);
        let window = w.window_handle();
        cx.spawn(async move |_, cx| {
            let result = cx.background_executor().spawn(async move { read() }).await;
            let unchanged = |cx: &App| {
                let state = field.read(cx);
                state.selections() == ranges
                    && state.value().as_str() == displayed.as_str()
                    && !state.is_composing()
            };
            if !owner.current() {
                return;
            }
            let Ok(input) = result else {
                return super::routes::notice(stale, false, cx);
            };
            let current = move || owner.current() && source.is_current();
            if !current() || !cx.update(|cx| unchanged(cx)) {
                return super::routes::notice(stale, false, cx);
            }
            if let Some(intent) = intent {
                let receipt = app
                    .copy_selected_text(&input, |text| {
                        window
                            .update(cx, |_, w, cx| {
                                if current() && unchanged(cx) {
                                    crate::platform::publish_output_checked(w, text, intent)
                                } else {
                                    Write::Failed
                                }
                            })
                            .unwrap_or(Write::Failed)
                    })
                    .await;
                let _ = window.update(cx, |_, w, cx| {
                    crate::platform::show_copy(Some(receipt), w, cx)
                });
                return;
            }
            if op == "inspector.ai" {
                if let Err(message) =
                    andthen_application::pages::delivery::ask_ocr(input, current, crate::english())
                        .await
                    && owner.current()
                {
                    super::routes::notice(message, false, cx);
                }
                return;
            }
            cx.update(|cx| {
                let opened = match op {
                    "inspector.qr" => crate::qr::open_selection(input, cx),
                    "inspector.process" => {
                        return crate::operations::open_selection(input, current, || {}, cx);
                    }
                    _ => false,
                };
                if !opened {
                    crate::feedback::show(crate::feedback::window_error().into(), cx);
                }
            });
        })
        .detach();
    }

    fn recognition(&self, cx: &Context<Self>) -> Div {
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
            tool(op, icon, title).on_click(cx.listener(move |this, _, w, cx| {
                if input.as_ref().is_some_and(ActiveSource::is_current) {
                    this.use_ocr(op, false, w, cx);
                }
            }))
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
                            .child(use_result("inspector.ai", IconName::Sparkles, "AI"))
                            .child(use_result(
                                "inspector.process",
                                IconName::Ellipsis,
                                label("继续处理", "More actions"),
                            )),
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
            .capture_action(cx.listener(|s, _: &gpui_component::input::Copy, w, cx| {
                if s.ocr.focus_handle(cx).is_focused(w) {
                    cx.stop_propagation();
                    s.use_ocr("inspector.copy", true, w, cx);
                }
            }))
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
