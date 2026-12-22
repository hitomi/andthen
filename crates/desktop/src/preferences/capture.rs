use super::*;
use crate::capture::tool_icon;
use gpui_component::{checkbox::Checkbox, spinner::Spinner};

const SLOT: f32 = 30.;

// Translate only the preview until the mouse goes up. Motion across the
// overflow boundary has the same stride as a move within the toolbar.
pub(super) struct Drag {
    source: usize,
    start: Pixels,
    delta: f32,
}
impl Drag {
    pub(super) fn update(&mut self, x: Pixels, count: usize) {
        self.delta = f32::from(x - self.start).clamp(
            -(self.source as f32) * SLOT,
            (count - self.source - 1) as f32 * SLOT,
        );
    }
    fn target(&self) -> usize {
        (self.source as isize + (self.delta / SLOT).round() as isize) as usize
    }
    fn position(&self, index: usize) -> f32 {
        let target = self.target();
        let offset = if index == self.source {
            self.delta
        } else if self.source < index && index <= target {
            -SLOT
        } else if target <= index && index < self.source {
            SLOT
        } else {
            0.
        };
        index as f32 * SLOT + offset
    }
}

impl Preferences {
    fn update_order(&mut self, tools: Vec<String>, cx: &mut Context<Self>) {
        if tools == self.data.order {
            return;
        }
        if let Ok(value) = serde_json::to_string(&tools) {
            send("order", "", &value);
            self.data.order = tools;
            cx.notify()
        }
    }
    fn move_tool(&mut self, source: usize, target: usize, cx: &mut Context<Self>) {
        let mut tools = self.data.order.clone();
        if source == target || target >= tools.len() || source >= tools.len() {
            return;
        }
        let id = tools.remove(source);
        tools.insert(target, id);
        self.update_order(tools, cx);
    }
    pub(super) fn end_drag(&mut self, e: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut d) = self.drag.take() {
            d.update(e.position.x, self.data.order.len());
            self.move_tool(d.source, d.target(), cx);
            cx.notify()
        }
    }
    fn preview(&self, cx: &Context<Self>) -> Div {
        let order = &self.data.order;
        if order.is_empty() {
            return div()
                .h(px(38.))
                .flex()
                .items_center()
                .justify_center()
                .child(small(label("从下方选择常用标注", "Choose tools below"), cx));
        }
        let width = order.len() as f32 * SLOT;
        let capacity = self.data.capacity;
        let mut bar = div()
            .relative()
            .h(px(38.))
            .w(px(width + 8.))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h(px(38.))
                    .w(px(order.len().min(capacity) as f32 * SLOT + 8.))
                    .bg(style::paper(cx))
                    .rounded(px(15.))
                    .border_1()
                    .border_color(style::edge(cx))
                    .shadow(style::lift(cx, false)),
            )
            .when(order.len() > capacity, |v| {
                v.child(
                    div()
                        .absolute()
                        .h(px(18.))
                        .w(px(1.))
                        .top(px(10.))
                        .left(px(capacity as f32 * SLOT + 4.))
                        .bg(cx.theme().muted_foreground.opacity(0.34)),
                )
            });
        let mut indices: Vec<_> = (0..order.len()).collect();
        if let Some(d) = &self.drag {
            indices.swap_remove(d.source);
            indices.push(d.source);
        }
        for i in indices {
            let tool = &order[i];
            let selected = self.selected_tool.as_ref() == Some(tool);
            let name = self
                .data
                .tools
                .iter()
                .find(|t| &t.id == tool)
                .map(|t| t.hint.clone())
                .unwrap_or_default();
            let x = self
                .drag
                .as_ref()
                .map_or(i as f32 * SLOT, |d| d.position(i));
            let hover = cx.theme().foreground.opacity(0.06);
            bar = bar.child(
                div()
                    .id(("move-tool", i))
                    .absolute()
                    .left(px(4. + x.round()))
                    .top(px(4.))
                    .size(px(SLOT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .aria_label(name.clone())
                    .tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(name.clone()).build(w, cx)
                    })
                    .when(selected, |v| {
                        v.bg(cx.theme().primary.opacity(0.13))
                            .text_color(cx.theme().primary)
                    })
                    .when(!selected, |v| v.hover(move |h| h.bg(hover)))
                    .child(Icon::new(tool_icon(tool)).size(px(17.)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                            w.focus(&s.focus, cx);
                            s.selected_tool = s.data.order.get(i).cloned();
                            s.drag = Some(Drag {
                                source: i,
                                start: e.position.x,
                                delta: 0.,
                            });
                            cx.notify()
                        }),
                    ),
            );
        }
        div().flex().justify_center().child(bar)
    }
    fn include_tool(&mut self, id: &str, include: bool, cx: &mut Context<Self>) {
        let mut tools = self.data.order.clone();
        if include && !tools.iter().any(|t| t == id) {
            tools.insert(
                tools.len().min(self.data.capacity.saturating_sub(1)),
                id.to_owned(),
            );
            self.selected_tool = Some(id.to_owned());
        } else if !include {
            tools.retain(|t| t != id);
            if self.selected_tool.as_deref() == Some(id) {
                self.selected_tool = tools.first().cloned();
            }
        }
        self.update_order(tools, cx)
    }

    fn tool_slot(&self, tool: &Tool, cx: &Context<Self>) -> Div {
        let id = tool.id.clone();
        let checked = self.data.order.contains(&id);
        let check = Checkbox::new(SharedString::from(format!("tool-{id}")))
            .checked(checked)
            .small()
            .accessibility_label(tool.title.clone())
            .tooltip(tool.hint.clone())
            .on_change(cx.listener(move |s, on: &bool, _, cx| s.include_tool(&id, *on, cx)));
        let id = tool.id.clone();
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .child(check)
            .child(
                div()
                    .id(SharedString::from(format!("toggle-{id}")))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .child(
                        Icon::new(tool_icon(&id))
                            .size(px(15.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().truncate().child(tool.title.clone()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.include_tool(&id, !s.data.order.contains(&id), cx)
                    })),
            )
    }
    pub(super) fn capture(&self, body: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let d = &self.data;
        let name = label("截图时包含可见贴窗", "Include visible pins in screenshots");
        use andthen_application::preferences::tools::DoubleClick;
        let mut tools = group(cx)
            .child(row(
                label("双击截图选区", "Double-click a screenshot selection"),
                label("始终保存截图。已复制的识别结果或色值会保留。", "Always saves the screenshot. Copied text, codes and colors stay on the clipboard."),
                picker("capture.doubleClick", d.double_click.tag(), &DoubleClick::ALL.map(|mode| {
                    let title = match mode {
                        DoubleClick::Copy => label("复制并关闭", "Copy and close"),
                        DoubleClick::PinAndCopy => label("贴图并复制", "Pin and copy"),
                        DoubleClick::Pin => label("仅贴图", "Pin only"),
                    };
                    (mode.tag(), title)
                })),
                cx,
            ))
            .child(divider(cx))
            .child(row(
                name,
                "",
                toggle("includePins", name, d.include_pins),
                cx,
            ))
            .child(divider(cx));
        let mut edit = div().flex().gap(px(8.)).items_center();
        if let Some(tool) = &self.selected_tool
            && let Some(i) = d.order.iter().position(|id| id == tool)
        {
            let name = d
                .tools
                .iter()
                .find(|t| &t.id == tool)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            edit = edit
                .child(small(name, cx))
                .child(
                    icon_btn("left", IconName::ChevronLeft, label("左移", "Move left"))
                        .disabled(i == 0)
                        .on_click(
                            cx.listener(move |s, _, _, cx| s.move_tool(i, i.saturating_sub(1), cx)),
                        ),
                )
                .child(
                    icon_btn("right", IconName::ChevronRight, label("右移", "Move right"))
                        .disabled(i + 1 == d.order.len())
                        .on_click(cx.listener(move |s, _, _, cx| s.move_tool(i, i + 1, cx))),
                );
        }
        let hint = if crate::english() {
            format!(
                "Drag to reorder. The first {} appear in the toolbar, or just one on narrow screens. All tools are in More Markup.",
                d.capacity
            )
        } else {
            format!(
                "拖动图标调整顺序。前 {} 项显示在工具栏，窄屏只显示首项。全部工具可从「更多标注」打开。",
                d.capacity
            )
        };
        tools = tools
            .child(
                line()
                    .py(px(10.))
                    .child(label("常用标注", "Favorite tools"))
                    .child(
                        edit.child(
                            action("restoreTools", label("恢复默认", "Restore Defaults"))
                                .disabled(d.standard),
                        ),
                    ),
            )
            .child(self.preview(cx))
            .child(small(hint, cx).pt(px(10.)).pb(px(8.)));
        for row in d.tools.chunks(3) {
            let mut items = div().flex().gap(px(8.)).py(px(6.));
            for tool in row {
                items = items.child(self.tool_slot(tool, cx))
            }
            tools = tools.child(items);
        }
        tools = tools.child(divider(cx).mt(px(6.))).child(
            div()
                .py(px(10.))
                .child(action("shortcuts", label("编辑快捷键…", "Edit Shortcuts…"))),
        );
        let paths = group(cx).child(
            line()
                .py(px(11.))
                .child(
                    Icon::new(IconName::Folder)
                        .size(px(17.))
                        .text_color(cx.theme().primary),
                )
                .child(
                    div()
                        .id("folder")
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(label("录屏保存位置", "Recording location"))
                        .child(small(d.folder.clone(), cx).truncate())
                        .tooltip({
                            let path = d.path.clone();
                            move |w, cx| {
                                gpui_component::tooltip::Tooltip::new(path.clone()).build(w, cx)
                            }
                        }),
                )
                .when(d.checking, |v| v.child(Spinner::new().small()))
                .child(
                    Button::new("choose")
                        .small()
                        .rounded(px(8.))
                        .label(label("选择…", "Choose…"))
                        .disabled(d.checking)
                        .on_click(cx.listener(|view, _, w, cx| view.select_folder(w, cx))),
                )
                .child(
                    Button::new("resetFolder")
                        .small()
                        .rounded(px(8.))
                        .label(label("恢复默认", "Restore Default"))
                        .disabled(!d.can_reset_folder)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.folder_task = None;
                            view.finish_folder(Ok(None), cx);
                        })),
                ),
        );
        body.child(section(label("截图", "Screenshots"), tools))
            .child(section(label("录屏", "Screen Recording"), paths))
    }
}

impl Preferences {
    fn select_folder(&mut self, w: &Window, cx: &mut Context<Self>) {
        let Some(profile) = machine() else { return };
        let window = w.window_handle();
        self.data.checking = true;
        self.data.can_reset_folder = true;
        self.notice.clear();
        cx.notify();
        self.folder_task = Some(cx.spawn(async move |weak, cx| {
            let result = crate::recording_output::choose(window, cx).await;
            let _ = weak.update(cx, |view, cx| {
                if view.data.tab != "tab.capture"
                    || !machine().is_some_and(|p| std::rc::Rc::ptr_eq(&p, &profile))
                {
                    return;
                }
                if let Some(result) = result {
                    view.finish_folder(result.map(Some), cx);
                } else {
                    view.data.checking = false;
                    view.data.project(&profile);
                    cx.notify();
                }
            });
        }));
    }
    fn finish_folder(
        &mut self,
        result: Result<Option<andthen_application::recording::output::Folder>, &'static str>,
        cx: &mut Context<Self>,
    ) {
        self.data.checking = false;
        let Some(profile) = machine() else { return };
        profile.dismiss();
        self.data.feedback = result
            .and_then(|folder| {
                profile
                    .save_recording_folder(folder)
                    .map_err(|_| label("无法保存录屏位置。", "Could not save recording location."))
            })
            .err()
            .unwrap_or_default()
            .into();
        self.notice.clear();
        self.data.project(&profile);
        cx.notify();
    }
}
