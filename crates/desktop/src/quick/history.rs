use super::*;

struct QueueDrag(String);
impl Render for QueueDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        style::capsule(cx)
            .px_3()
            .py_1()
            .child(Icon::new(I::GripVertical).small())
            .child(self.0.clone())
    }
}

fn selectable(key: String, text: &str, rich: &str) -> impl IntoElement {
    // No pasted HTML, remote resources, scripts or actionable URLs. Rich
    // contains only our own markup derived from a validated RTF.
    let html = if rich.is_empty() {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\n', "<br>")
    } else {
        rich.into()
    };
    TextView::html(SharedString::from(key), html)
        .selectable(true)
        .scrollable(false)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(|_, _| None)
}

impl Quick {
    fn head(&self, width: f32, cx: &App) -> Div {
        let t = self.token;
        row()
            .h(px(54.))
            .gap(px(10.))
            .px(px(14.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(style::edge(cx))
            .child(action(
                t,
                "close",
                I::CircleX,
                tr("关闭历史", "Close history"),
                "",
            ))
            .when(width > 670., |d| {
                d.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("剪贴板历史", "Clipboard history")),
                )
            })
            .child(self.search(cx))
            .child(self.category())
            .child(
                simple(
                    t,
                    "multiple",
                    if self.data.queue.is_some() {
                        tr("取消多选", "Done")
                    } else {
                        tr("多选", "Select")
                    },
                )
                .ghost(),
            )
            .child(self.clear())
    }
    fn removal(&self, r: &Removal, cx: &App) -> Div {
        let t = self.token;
        let id = r.id.clone();
        let other = id.clone();
        row()
            .absolute()
            .inset_0()
            .justify_center()
            .bg(black().opacity(0.19))
            .occlude()
            .child(
                div()
                    .p_5()
                    .w(px(360.))
                    .max_h(relative(0.9))
                    .rounded(px(17.))
                    .bg(style::paper(cx))
                    .shadow(style::lift(cx, true))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(r.title.clone()),
                    )
                    .child(
                        div()
                            .id("details")
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .text_size(px(12.))
                            .line_height(px(19.))
                            .child(r.details.clone()),
                    )
                    .child(
                        row()
                            .justify_end()
                            .flex_shrink_0()
                            .child(
                                Button::new("cancel")
                                    .small()
                                    .label(tr("取消", "Cancel"))
                                    .on_click(move |_, _, _| send(t, "cancel", &other, "")),
                            )
                            .child(
                                Button::new("delete")
                                    .danger()
                                    .small()
                                    .label(if r.all {
                                        tr("清空全部", "Clear all")
                                    } else {
                                        tr("删除", "Delete")
                                    })
                                    .on_click(move |_, _, _| send(t, "delete", &id, "")),
                            ),
                    ),
            )
    }
    fn queue(&self, entries: &[Queued], cx: &App) -> Div {
        let t = self.token;
        div()
            .max_h(px(128.))
            .min_h(px(30.))
            .pt_1()
            .px_2()
            .border_t_1()
            .border_color(style::edge(cx))
            .child(
                div()
                    .id("queue")
                    .track_scroll(&self.queue)
                    .overflow_y_scroll()
                    .children(entries.iter().enumerate().map(|(i, e)| {
                        let key = e.drag.clone();
                        let dest = key.clone();
                        let current = self.data.selected == e.id;
                        let arrow = |up: bool| {
                            let id = e.drag.clone();
                            let end = if up { i.wrapping_sub(1) } else { i + 1 };
                            let to = entries.get(end).map(|e| e.id.clone());
                            let (op, icon, title) = if up {
                                ("up", I::ChevronUp, tr("上移", "Move up"))
                            } else {
                                ("down", I::ChevronDown, tr("下移", "Move down"))
                            };
                            tool((op, i), icon, title).disabled(to.is_none()).on_click(
                                move |_, _, _| {
                                    if let Some(to) = &to {
                                        send(t, "move", &id, to)
                                    }
                                },
                            )
                        };
                        let remove = key.clone();
                        row()
                            .id(("queued", i))
                            .h(px(30.))
                            .px_1()
                            .rounded(px(7.))
                            .gap_0()
                            .when(current, |d| {
                                d.bg(cx.theme().primary.opacity(0.10))
                                    .text_color(cx.theme().primary)
                            })
                            .on_drop(move |source: &QueueDrag, _, _| {
                                send(t, "drop", &dest, &source.0)
                            })
                            .drag_over::<QueueDrag>(|d, _, _, cx| d.bg(cx.theme().accent))
                            .child(
                                row()
                                    .id(("drag", i))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .child(Icon::new(I::GripVertical).size(px(12.)))
                                    .child((i + 1).to_string())
                                    .child(div().flex_1().truncate().child(e.title.clone()))
                                    .when(!e.format.is_empty(), |d| {
                                        d.child(
                                            Icon::new(if e.format == "plain" {
                                                I::TextAlignStart
                                            } else {
                                                I::FileText
                                            })
                                            .size(px(14.)),
                                        )
                                    })
                                    .on_drag(QueueDrag(key.clone()), move |_, _, _, cx| {
                                        cx.new(|_| QueueDrag((i + 1).to_string()))
                                    })
                                    .on_click(move |_, _, _| send(t, "preview", &key, "")),
                            )
                            .child(arrow(true))
                            .child(arrow(false))
                            .child(
                                tool(("remove", i), I::X, tr("移除", "Remove"))
                                    .on_click(move |_, _, _| send(t, "unqueue", &remove, "")),
                            )
                    })),
            )
    }
    fn footer(&self, cx: &App) -> Div {
        let s = &self.data;
        let t = self.token;
        let mut bar = row()
            .h(px(51.))
            .flex_shrink_0()
            .px_3()
            .border_t_1()
            .border_color(style::edge(cx));
        if s.access {
            bar = bar
                .child(simple(t, "access", tr("设置直接粘贴权限…", "Allow direct paste…")).ghost());
        } else {
            bar = bar.child(subtle(cx).min_w_0().truncate().child(s.target.clone()));
        }
        bar = bar.child(div().flex_1());
        if let Some(q) = &s.queue {
            let key = q.first().map(|e| e.drag.clone()).unwrap_or_default();
            bar = bar
                .child(subtle(cx).child(format!("{} {}", q.len(), tr("项", "selected"))))
                .when(!q.is_empty() && s.preview.is_some(), |bar| {
                    bar.child(action(
                        t,
                        "removeQueue",
                        I::Trash,
                        tr("删除选中记录", "Delete selected items"),
                        &key,
                    ))
                })
                .child(
                    Button::new("batch")
                        .small()
                        .primary()
                        .label(tr("逐条粘贴", "Paste in order"))
                        .disabled(!s.paste || q.is_empty())
                        .on_click(move |_, _, _| send(t, "batch", &key, "")),
                );
        } else if let Some(p) = &s.preview {
            let id = p.id.clone();
            bar = bar.child(p.copy_button(t)).child(
                Button::new("paste")
                    .small()
                    .primary()
                    .label(tr("粘贴", "Paste"))
                    .disabled(!s.paste)
                    .on_click(move |_, _, _| send(t, "paste", &id, "")),
            );
        }
        bar
    }
    fn commands(&self, p: &Preview, cx: &App) -> Div {
        let t = self.token;
        row()
            .px_3()
            .pt_2()
            .flex_shrink_0()
            .gap(px(3.))
            .child(
                action(
                    t,
                    "top",
                    I::ArrowUpToLine,
                    if p.top {
                        tr("取消置顶", "Unpin from top")
                    } else {
                        tr("置顶", "Pin to top")
                    },
                    &p.id,
                )
                .when(p.top, |b| b.text_color(cx.theme().primary)),
            )
            .child(
                action(
                    t,
                    "favorite",
                    I::Star,
                    if p.favorite {
                        tr("取消收藏", "Unfavorite")
                    } else {
                        tr("收藏", "Favorite")
                    },
                    &p.id,
                )
                .when(p.favorite, |b| b.text_color(rgb(0xeb5672))),
            )
            .child(div().flex_1())
            .when(p.kind != "files" || p.video, |d| {
                d.child(p.preview_action(
                    t,
                    "pin",
                    I::Pin,
                    if p.video {
                        tr("贴视频", "Pin video")
                    } else {
                        tr("贴屏", "Pin")
                    },
                ))
            })
            .when(p.kind == "image", |d| {
                d.child(p.preview_action(t, "ocr", I::ScanText, tr("识别文字", "Recognize text")))
                    .child(p.preview_action(
                        t,
                        "chooseAI",
                        I::Sparkles,
                        tr("AI 模板", "AI templates"),
                    ))
            })
            .when(p.kind == "text", |d| {
                d.child(p.preview_action(
                    t,
                    "note",
                    I::NotebookPen,
                    tr("保存为笔记", "Save as note"),
                ))
            })
            .when(p.kind != "files", |d| {
                let (icon, title) = if p.kind == "image" {
                    (I::ScanQrCode, tr("识别二维码", "Read QR code"))
                } else {
                    (I::QrCode, tr("生成二维码", "Generate QR code"))
                };
                d.child(p.preview_action(t, "qr", icon, title))
            })
            .when(self.data.queue.is_none(), |d| {
                d.child(action(
                    t,
                    "remove",
                    I::Trash,
                    tr("删除记录", "Delete item"),
                    &p.id,
                ))
            })
    }
    fn timeline(&self, p: &Preview, width: f32, cx: &App) -> Div {
        let t = self.token;
        div()
            .flex()
            .flex_col()
            .pt_3()
            .border_t_1()
            .border_color(style::edge(cx))
            .when(!p.url.is_empty(), |d| {
                d.child(selectable(format!("url-{}", p.id), &p.url, ""))
            })
            .child(
                row()
                    .py_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!(
                        "{} · {}",
                        tr("使用时间线", "Timeline"),
                        p.event_total
                    ))
                    .when(p.event_offset > 0, |r| {
                        r.child(action(
                            t,
                            "newerEvents",
                            I::ChevronLeft,
                            tr("较新", "Newer"),
                            &p.id,
                        ))
                    })
                    .when(p.event_offset + p.events.len() < p.event_total, |r| {
                        r.child(action(
                            t,
                            "olderEvents",
                            I::ChevronRight,
                            tr("较早", "Earlier"),
                            &p.id,
                        ))
                    }),
            )
            .child(subtle(cx).mb_2().child(format!(
                "{} {}  ·  {} {}",
                tr("首次创建", "Created"),
                p.created,
                tr("最近使用", "Last used"),
                p.last
            )))
            .children(p.events.iter().enumerate().map(|(i, e)| {
                let id = p.id.clone();
                let value = e.id.clone();
                let title = if e.copy {
                    tr("复制", "Copy")
                } else {
                    tr("粘贴", "Paste")
                };
                let icon = if e.selected {
                    I::CircleCheck
                } else if e.copy {
                    I::Copy
                } else {
                    I::ClipboardPaste
                };
                row()
                    .id(("event", i))
                    .rounded(px(7.))
                    .px_2()
                    .py_1()
                    .text_size(px(12.))
                    .when(e.selected, |d| {
                        d.bg(cx.theme().primary.opacity(0.10))
                            .text_color(cx.theme().primary)
                    })
                    .when(e.copy, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(cx.theme().accent))
                            .on_click(move |_, _, _| send(t, "event", &id, &value))
                    })
                    .child(Icon::new(icon).size(px(14.)))
                    .child(
                        row()
                            .flex_1()
                            .when(width < 450., |d| d.flex_col().items_start().gap_0())
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .child(format!("{}  {}  {}", title, e.app, e.format)),
                            )
                            .child(subtle(cx).child(e.date.clone())),
                    )
            }))
    }
    fn detail(&self, p: &Preview, width: f32, cx: &Context<Self>) -> Div {
        let t = self.token;
        let mut body = div().flex().flex_col().gap_3().p_4();
        if p.kind != "image" {
            body = body.child(self.strip(p, width - 32., cx))
        }
        if !p.format.is_empty() {
            let mut selector = row();
            for (format, title) in [
                ("original", tr("原格式", "Original")),
                ("plain", tr("纯文本", "Plain text")),
            ] {
                let id = p.id.clone();
                selector = selector.child(
                    Button::new(format)
                        .small()
                        .label(title)
                        .when(format == p.format, |b| b.primary())
                        .on_click(move |_, _, _| send(t, "format", &id, format)),
                );
            }
            body = body.child(selector);
        }
        if !p.issue.is_empty() {
            body = body.child(
                row()
                    .child(subtle(cx).flex_1().child(p.issue.clone()))
                    .when(p.kind == "image", |d| {
                        d.child(action(
                            t,
                            "retryImage",
                            I::RotateCcw,
                            tr("重试", "Retry"),
                            &p.id,
                        ))
                    }),
            );
        }
        if p.kind == "image" {
            body = body
                .child(
                    div()
                        .w_full()
                        .h(px(274.))
                        .rounded(px(10.))
                        .bg(style::canvas(cx))
                        .map(|body| self.history_photo(body)),
                )
                .when(p.qr, |d| {
                    d.child(subtle(cx).child(tr(
                        "检测到二维码，可从工具栏查看内容。",
                        "QR code detected. Use the toolbar to view it.",
                    )))
                });
        } else if p.kind == "files" {
            body = body.children(p.files.iter().enumerate().map(|(i, f)| {
                let id = p.id.clone();
                row()
                    .child(Icon::new(I::File).size(px(17.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(selectable(format!("file-{id}-{i}"), &f.path, ""))
                            .child(subtle(cx).child(if f.readable {
                                f.detail.clone()
                            } else {
                                tr("原件不可用", "Original unavailable").into()
                            })),
                    )
                    .child(p.reveal_button(t, i).disabled(!f.readable))
            }));
        } else {
            body = body.child(selectable(
                format!("{}-{}", p.id, p.rich.len()),
                &p.text,
                &p.rich,
            ))
        }
        body = body.child(self.timeline(p, width, cx));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.commands(p, cx))
            .child(
                div()
                    .id(SharedString::from(format!("detail-{}", self.data.selected)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }
    pub(super) fn history(&self, width: f32, cx: &Context<Self>) -> Div {
        let s = &self.data;
        let left = (width * 0.4).floor().min(width - 304.).clamp(148., 280.);
        let list = div()
            .flex()
            .flex_col()
            .h_full()
            .w(px(left))
            .flex_shrink_0()
            .bg(style::canvas(cx))
            .p_2()
            .child(self.list(cx));
        let mut right = div().flex().flex_col().flex_1().min_w_0().h_full();
        if let Some(p) = &s.preview {
            right = right.child(self.detail(p, width - left, cx))
        } else {
            right = right.child(
                row()
                    .flex_1()
                    .justify_center()
                    .child(subtle(cx).child(s.empty.clone())),
            )
        }
        if let Some(q) = &s.queue
            && !q.is_empty()
        {
            right = right.child(self.queue(q, cx))
        }
        surface(cx)
            .relative()
            .child(self.head(width, cx))
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .gap_0()
                    .child(list)
                    .child(right.child(self.footer(cx))),
            )
            .when(!s.error.is_empty(), |d| {
                d.child(
                    row()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(60.))
                        .justify_center()
                        .child(style::capsule(cx).px_3().py_2().child(s.error.clone())),
                )
            })
            .when_some(s.deletion.as_ref(), |d, r| d.child(self.removal(r, cx)))
    }
}
