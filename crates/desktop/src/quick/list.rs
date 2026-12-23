use super::*;

impl Quick {
    pub(super) fn search(&self, cx: &App) -> Div {
        row()
            .h(px(30.))
            .px(px(9.))
            .rounded_full()
            .bg(style::canvas(cx))
            .flex_1()
            .min_w_0()
            .child(
                Icon::new(I::Search)
                    .size(px(14.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.field)
                        .small()
                        .appearance(false)
                        .focus_bordered(false)
                        .cleanable(true),
                ),
            )
    }
    fn entry(&self, i: usize, cx: &App) -> Div {
        let t = self.token;
        let history = self.data.mode == "history";
        let container = div()
            .w_full()
            .h(px(if history { 66. } else { 34. }))
            .flex()
            .items_center();
        let Some(r) = i
            .checked_sub(self.data.previous as usize)
            .and_then(|i| self.data.rows.get(i))
        else {
            let (op, title) = if i == 0 {
                ("previous", tr("载入前面的记录", "Load earlier items"))
            } else {
                ("more", tr("载入更多", "Load more"))
            };
            return container
                .justify_center()
                .child(simple(t, op, title).ghost());
        };
        let selected = r.id == self.data.selected;
        let accent = cx.theme().primary;
        let muted = if selected {
            cx.theme().primary_foreground.opacity(0.8)
        } else {
            cx.theme().muted_foreground
        };
        let side = if history { 30. } else { 21. };
        let icon = row()
            .flex_shrink_0()
            .justify_center()
            .size(px(side))
            .rounded(px(5.))
            .overflow_hidden()
            .when_some(self.images.get(&r.id), |d, img| d.child(picture(img)))
            .when(!self.images.contains_key(&r.id), |d| {
                d.text_color(muted)
                    .child(Icon::new(kind_icon(&r.kind)).size(px(if history { 18. } else { 15. })))
            });
        let summary = div()
            .when(r.code, |d| d.font_family("monospace").text_size(px(12.)))
            .when(history, |d| d.line_clamp(2).line_height(px(16.)))
            .when(!history, |d| d.truncate())
            .child(r.text.clone());
        let info = row()
            .text_size(px(10.))
            .text_color(muted)
            .when(r.pinned, |d| {
                d.child(Icon::new(I::ArrowUpToLine).size(px(11.)))
            })
            .when(r.favorite, |d| d.child(Icon::new(I::Star).size(px(11.))))
            .child(div().flex_1().truncate().child(r.app.clone()))
            .child(div().flex_shrink_0().child(r.date.clone()));
        let id = r.id.clone();
        let cycling = self.data.mode == "cycle";
        let multiple = self.data.queue.is_some();
        #[cfg(feature = "operation-probe")]
        let container = if self.data.mode == "quick" {
            crate::operations::probe::measure(container, 0, format!("paste-row-{i}"))
        } else {
            container
        };
        let content = row()
            .id(("clipboard-entry", i))
            .size_full()
            .px(px(8.))
            .rounded(px(9.))
            .cursor_pointer()
            .when(selected, |d| {
                d.bg(accent).text_color(cx.theme().primary_foreground)
            })
            .when(!selected && !cycling, |d| {
                d.hover(|d| d.bg(cx.theme().accent))
            })
            // A hover must not clear an error or dismiss a retry button
            // while the pointer is crossing the list to reach the footer.
            .when(
                !selected && self.data.mode == "quick" && self.data.error.is_empty(),
                |d| {
                    let id = id.clone();
                    // Only a real pointer move selects a row. Repainting a stationary
                    // pointer after keyboard navigation must not take selection back.
                    d.on_mouse_move(move |event, _, _| {
                        if event.pressed_button.is_none() {
                            andthen_application::input::bubbles::surface::panel_event(
                                t, "pick", &id,
                            );
                        }
                    })
                },
            )
            .when_some(self.data.queue.as_ref(), |d, q| {
                let index = q.iter().position(|item| item.id == r.id);
                d.child(
                    row()
                        .size(px(18.))
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(muted)
                        .text_size(px(10.))
                        .when_some(index, |d, i| d.child((i + 1).to_string())),
                )
            })
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(summary)
                    .when(history, |d| d.child(info)),
            )
            .when(selected && !history && !cycling, |d| {
                d.child(Icon::new(I::CornerDownLeft).size(px(13.)))
            })
            .on_click(move |e, _, _| {
                if cycling {
                    return;
                }
                if !history || (!multiple && e.click_count() == 2) {
                    send(t, "confirm", &id, "")
                } else if e.click_count() == 1 {
                    let m = e.modifiers();
                    send(
                        t,
                        "pick",
                        &id,
                        if m.shift {
                            "range"
                        } else if m.platform {
                            "toggle"
                        } else {
                            ""
                        },
                    )
                }
            });
        container
            .py(px(if history { 1. } else { 0. }))
            .child(content)
    }
    pub(super) fn list(&self, cx: &Context<Self>) -> Div {
        let n = self.data.rows.len();
        if n == 0 {
            return row()
                .flex_1()
                .justify_center()
                .child(subtle(cx).child(tr("没有匹配的历史", "No matches")));
        }
        let count = n + self.data.more as usize + self.data.previous as usize;
        let view = cx.entity();
        div().flex_1().min_h_0().min_w_0().child(
            uniform_list("clipboard-list", count, move |range, _, cx| {
                view.update(cx, |s, cx| {
                    if s.data.more && range.end >= count && s.loading != n {
                        s.loading = n;
                        send(s.token, "more", "", "");
                    }
                    range.map(|i| s.entry(i, cx)).collect()
                })
            })
            .size_full()
            .track_scroll(&self.scroll),
        )
    }
    pub(super) fn quick(&self, cx: &Context<Self>) -> Div {
        let s = &self.data;
        let t = self.token;
        let mut footer = row()
            .h(px(35.))
            .px(px(5.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(style::edge(cx));
        if !s.error.is_empty() {
            footer = footer
                .child(
                    Icon::new(I::CircleAlert)
                        .size(px(14.))
                        .text_color(rgb(0xe18b37)),
                )
                .child(div().flex_1().text_size(px(11.)).line_clamp(2).child(
                    if s.retry_plain.is_none() {
                        s.error.clone()
                    } else {
                        tr("原格式不可用", "Original format unavailable").into()
                    },
                ))
                .when_some(s.retry_plain, |d, id| {
                    let id = id.to_string();
                    d.child(
                        Button::new("retry")
                            .small()
                            .label(tr("粘贴纯文本", "Paste plain"))
                            .on_click(move |_, _, _| send(t, "plainRetry", &id, "")),
                    )
                })
                .child(action(
                    t,
                    "history",
                    I::ClipboardClock,
                    tr("历史详情", "History"),
                    "",
                ));
        } else if s.mode == "cycle" {
            footer = footer.child(subtle(cx).child(format!(
                "{} · {}",
                s.cycle,
                tr(
                    "松开修饰键粘贴，Esc 取消",
                    "Release to paste · Esc to cancel"
                )
            )));
        } else {
            let (op, title, icon, key) = if s.searching {
                ("history", tr("历史详情", "History"), I::ClipboardClock, "↗")
            } else {
                (
                    "focus",
                    tr("搜索历史…", "Search history…"),
                    I::Search,
                    if cfg!(windows) { "Ctrl+F" } else { "⌘F" },
                )
            };
            footer = footer.child(
                row()
                    .id("search")
                    .cursor_pointer()
                    .size_full()
                    .text_color(cx.theme().muted_foreground)
                    .hover(|s| s.text_color(cx.theme().foreground))
                    .child(Icon::new(icon).size(px(14.)))
                    .child(div().flex_1().child(title))
                    .child(key)
                    .on_click(move |_, _, _| send(t, op, "", "")),
            );
        }
        surface(cx)
            .p(px(8.))
            .gap_1()
            .when(s.searching, |d| {
                d.child(row().h(px(30.)).flex_shrink_0().child(self.search(cx)))
            })
            .child(self.list(cx))
            .child(footer)
    }
}
