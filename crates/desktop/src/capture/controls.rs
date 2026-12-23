pub(crate) mod panel;
mod templates;
use super::*;
#[derive(Default, Clone)]
struct Style {
    width: f32,
    font_size: f32,
    strength: f32,
    magnification: f32,
    opacity: f32,
    dashed: bool,
    double_arrow: bool,
}
#[derive(Clone)]
pub(super) struct Item {
    id: String,
    title: String,
}
#[derive(Default, Clone)]
pub(super) struct Bar {
    pub(super) tools: Vec<Item>,
    visible: Vec<String>,
    tool: String,
    active: String,
    pub(super) confirm: String,
    display_mode: bool,
    hint: String,
    picker: String,
    pub(super) ink: String,
    style: Style,
    next: u32,
    selected: bool,
    pub(super) picking: bool,
    compact: bool,
    narrow: bool,
    undo: bool,
    redo: bool,
    correction: bool,
    deletable: String,
    frozen: bool,
    pub(super) pins: bool,
    pub(super) no_pin_layer: bool,
    pub(super) detected: bool,
    copied: bool,
    pub(super) busy: bool,
    window: bool,
    editing: bool,
    templates: templates::Shortcuts,
}
pub(crate) fn tool_icon(id: &str) -> I {
    match id {
        "画笔" => I::Pencil,
        "矩形" => I::RectangleHorizontal,
        "椭圆" => I::Circle,
        "箭头" => I::ArrowUpRight,
        "直线" => I::Slash,
        "文字" => I::Type,
        "序号" => I::Hash,
        "马赛克" => I::Grid3x3,
        "模糊" => I::Droplet,
        "实色遮挡" => I::Square,
        "聚光灯" => I::Sun,
        "局部放大镜" => I::ZoomIn,
        "尺寸标注" => I::Ruler,
        "图片水印" => I::Stamp,
        _ => I::MousePointer,
    }
}
fn popover(cx: &App) -> Div {
    div()
        .size_full()
        .bg(style::paper(cx))
        .rounded(px(15.))
        .border_1()
        .border_color(style::edge(cx))
        .text_color(cx.theme().foreground)
        .text_size(px(13.))
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .overflow_hidden()
}
fn separator(cx: &App) -> Div {
    div()
        .w(px(1.))
        .h(px(18.))
        .flex_shrink_0()
        .mx(px(1.))
        .bg(cx.theme().border)
}
impl Bar {
    fn tool(
        &self,
        token: u64,
        id: impl Into<ElementId>,
        icon: I,
        title: impl Into<SharedString>,
    ) -> Button {
        if self.editing {
            return tool(id, icon, title);
        }
        let id = id.into();
        let title = title.into();
        let mut button = crate::overlay::tool_button(id.clone(), icon, title.clone());
        // The strip and its palettes are only as large as their controls.
        // Bind hover directly so disabled buttons keep their descriptions.
        button
            .interactivity()
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent);
        button.interactivity().on_hover(move |over, w, cx| {
            panel::notice::hover(token, &id, &title, *over, w, cx);
        });
        button.on_mouse_down(MouseButton::Left, move |_, _, _| {
            panel::notice::cancel_hover(token)
        })
    }

    fn use_tools(&mut self, tools: andthen_application::markup::tools::Toolbar) {
        let ink = tools.ink;
        self.tool = tools.tool.into();
        self.active = tools.active.into();
        self.undo = tools.undo;
        self.redo = tools.redo;
        self.correction = tools.correction;
        if !self.picking
            && let Some(id) = tools.delete
        {
            self.deletable = id.to_string().to_ascii_uppercase();
        }
        self.next = ink.next;
        self.ink = andthen_application::markup::viewport::hex(ink.color);
        self.style = Style {
            width: ink.width as f32,
            font_size: ink.font as f32,
            strength: ink.strength as f32,
            magnification: ink.magnification as f32,
            opacity: ink.opacity as f32,
            dashed: ink.dashed,
            double_arrow: ink.double_arrow,
        };
    }
    fn preferences(&mut self, capture: andthen_application::preferences::tools::Capture) {
        use andthen_application::preferences::tools;
        let title = |id: &str| {
            let label = tools::label(id, crate::english());
            if let Some(key) = capture.keys.get(id) {
                format!("{label} ({key})")
            } else {
                label.into()
            }
        };
        self.picker = title("取色");
        if self.picking {
            self.hint = label("单击复制颜色", "Click to copy color").into();
            if self.frozen
                && let Some(key) = capture.keys.get(tools::CYCLE_COLOR_FORMAT)
            {
                self.hint
                    .push_str(&format!(" · {key} {}", label("切换格式", "Format")));
            }
            self.hint.push_str(label(" · Esc 取消", " · Esc to cancel"));
        } else if !self.selected {
            let mut parts = vec![if self.display_mode {
                if self.compact {
                    label("整屏 · 回车复制", "Display · Enter to copy").into()
                } else {
                    label(
                        "整屏 · 回车复制并保存 · 单击编辑",
                        "Display · Enter to copy & save · Click to edit",
                    )
                    .into()
                }
            } else if self.compact {
                label("窗口", "Window").into()
            } else {
                label("单击选窗或拖动框选", "Click a window or drag").into()
            }];
            let switch = if self.display_mode {
                label("选窗", "Window")
            } else {
                label("选屏", "Display")
            };
            for (action, name) in [
                (tools::TOGGLE_DISPLAY, switch),
                (tools::REFRESH_CAPTURE, label("刷新", "Refresh")),
                (tools::TOGGLE_LOUPE, label("放大镜", "Loupe")),
                (tools::CYCLE_COLOR_FORMAT, label("色值格式", "Color format")),
            ] {
                if let Some(key) = capture.keys.get(action) {
                    parts.push(format!("{key} {name}"));
                }
            }
            if !self.compact && !self.display_mode {
                parts.push(label("空格实时截窗", "Space Live").into());
                parts.push(if cfg!(windows) {
                    label("Alt 暂停吸附", "Alt Free").into()
                } else {
                    label("⌥ 暂停吸附", "⌥ Free").into()
                });
            }
            if !self.compact
                && let Some(key) = capture.keys.get("上次选区")
            {
                parts.push(format!("{key} {}", label("上次选区", "Previous")));
            }
            self.hint = parts.join(" · ");
        }
        if self.selected {
            self.tools = tools::TOOLS
                .iter()
                .map(|&id| Item {
                    id: id.into(),
                    title: title(id),
                })
                .collect();
            self.visible = capture
                .tools
                .into_iter()
                .take(if self.compact { 1 } else { tools::VISIBLE })
                .collect();
        }
    }

    pub(super) fn button(&self, token: u64, id: &'static str) -> Button {
        let (symbol, title) = match id {
            "cancel" => (I::X, label("取消", "Cancel")),
            "tools" => (I::LayoutGrid, label("全部标注工具", "All tools")),
            "style" => (I::Palette, label("样式与颜色", "Style & color")),
            "correct" => (I::Wand, label("修正手绘形状", "Correct shape")),
            "undo" => (I::Undo2, label("撤销", "Undo")),
            "redo" => (I::Redo2, label("重做", "Redo")),
            "delete" => (I::Trash, label("删除标注", "Delete annotation")),
            "picker" => (I::Pipette, self.picker.as_str()),
            "ocr" => (I::ScanText, label("识别文字", "Read text")),
            "qr" => (
                I::ScanQrCode,
                if self.detected {
                    label("已发现二维码", "QR code detected")
                } else {
                    label("识别二维码", "Scan QR code")
                },
            ),
            "ai" => (I::Sparkles, label("AI 模板", "AI templates")),
            "more" => (I::Ellipsis, label("更多操作", "More actions")),
            "editor" => (I::AppWindow, label("在窗口中编辑", "Open in editor")),
            "record" => (
                I::Video,
                if self.window {
                    label("录制窗口", "Record window")
                } else {
                    label("录制选区", "Record region")
                },
            ),
            "pin" => (I::Pin, label("贴屏", "Pin")),
            "export" => (I::Save, label("保存文件…", "Save as…")),
            "pins" => {
                if self.pins {
                    (I::PinOff, label("排除贴窗", "Exclude pins"))
                } else {
                    (I::Pin, label("包含贴窗", "Include pins"))
                }
            }
            "process" => (I::ArrowRight, label("继续处理", "Continue processing")),
            "alternate" => {
                if self.copied {
                    (I::Copy, label("复制图片并保存", "Copy image & save"))
                } else {
                    (I::Archive, label("收入资料库", "Save to library"))
                }
            }
            "watermark" => (
                tool_icon("图片水印"),
                label("选取水印图片…", "Choose watermark…"),
            ),
            _ => (I::Check, self.confirm.as_str()),
        };
        let on = match id {
            "qr" => self.detected,
            "more" => self.compact && self.detected,
            "picker" => self.picking,
            "pins" => self.pins,
            _ => false,
        };
        let enabled = match id {
            "correct" => self.correction,
            "undo" => self.undo,
            "redo" => self.redo,
            "delete" => !self.deletable.is_empty(),
            _ => true,
        };
        let target = if id == "delete" {
            self.deletable.clone()
        } else {
            String::new()
        };
        self.tool(token, id, symbol, title.to_owned())
            .selected(on)
            .disabled(!enabled || self.busy)
            .when(id == "confirm", |b| b.primary().rounded_full())
            .on_click({
                let menu = id == "ai" && self.templates.available();
                move |_, _, _| match id {
                    "ai" if menu => send(token, "expand", "templates", ""),
                    "style" | "tools" | "more" => send(token, "expand", id, ""),
                    _ => send(token, id, &target, ""),
                }
            })
    }
    pub(super) fn mark(&self, token: u64, item: &Item) -> Button {
        let id = item.id.clone();
        self.tool(
            token,
            SharedString::from(id.clone()),
            tool_icon(&id),
            item.title.clone(),
        )
        .disabled(self.busy)
        .selected(id == self.tool)
        .on_click(move |_, _, _| send(token, "tool", &id, ""))
    }
    pub(super) fn row(&self, token: u64, cx: &App) -> Div {
        let key = |id| self.button(token, id);
        let mut row = toolbar(cx).justify_center().child(key("cancel"));
        if self.picking || !self.selected {
            return row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_center()
                        .child(self.hint.clone()),
                )
                .child(key("picker"))
                .when(self.frozen && !self.no_pin_layer, |d| d.child(key("pins")));
        }
        row = row.child(separator(cx));
        for id in &self.visible {
            if let Some(item) = self.tools.iter().find(|i| i.id == *id) {
                row = row.child(self.mark(token, item));
            }
        }
        row = row.child(key("tools")).child(key("style"));
        if !self.narrow {
            row = row
                .child(key("correct"))
                .child(key("undo"))
                .child(key("redo"));
        }
        row = row.child(separator(cx));
        if !self.compact {
            row = row.children(["picker", "ocr", "qr"].map(key));
        }
        row = self.shortcuts(row, token);
        if !self.compact {
            row = row.child(key("ai"));
        }
        row = row.child(key("more"));
        if !self.narrow && !self.editing {
            row = row
                .child(separator(cx))
                .when(self.frozen, |d| d.child(key("record")))
                .child(key("editor"));
        }
        row.child(separator(cx))
            .child(key("pin"))
            .child(key("export"))
            .when_else(
                self.busy,
                |d| {
                    d.child(
                        div()
                            .w(px(29.))
                            .flex()
                            .justify_center()
                            .child(gpui_component::spinner::Spinner::new().small()),
                    )
                },
                |d| d.child(key("confirm")),
            )
    }
    pub(super) fn tools(&self, token: u64, cx: &App) -> Div {
        popover(cx)
            .justify_center()
            .children(self.tools.chunks(5).map(|items| {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .children(
                        items
                            .iter()
                            .map(|i| self.mark(token, i).w(px(45.)).h(px(40.))),
                    )
            }))
    }
    fn more_actions(&self) -> Vec<&'static str> {
        let mut ids = vec![];
        if self.narrow {
            ids.extend(["correct", "undo", "redo"]);
            if self.frozen {
                ids.push("record");
            }
            ids.push("editor");
        }
        if self.compact {
            ids.extend(["picker", "ocr", "qr", "ai"])
        }
        if self.frozen && !self.no_pin_layer {
            ids.push("pins");
        }
        ids.extend(["process", "alternate"]);
        ids
    }

    pub(super) fn more(&self, token: u64, cx: &App) -> Div {
        popover(cx).children(self.more_actions().into_iter().map(|id| {
            let title = match id {
                "correct" => label("修正形状", "Correct shape"),
                "undo" => label("撤销", "Undo"),
                "redo" => label("重做", "Redo"),
                "picker" => &self.picker,
                "ocr" => label("识别文字", "Read text"),
                "qr" => label("识别二维码", "Scan QR code"),
                "ai" => label("AI 模板", "AI templates"),
                "process" => label("继续处理", "Continue processing"),
                "record" => label("切到录屏", "Record"),
                "editor" => label("在窗口中编辑", "Open in editor"),
                "pins" if self.pins => label("排除贴窗", "Exclude pins"),
                "pins" => label("包含贴窗", "Include pins"),
                _ if self.copied => label("复制图片并保存", "Copy image & save"),
                _ => label("收入资料库", "Save to library"),
            };
            self.button(token, id)
                .label(title.to_owned())
                .w_full()
                .justify_start()
                .h(px(30.))
        }))
    }
    pub(super) fn styles(&self, token: u64, colors: Option<&colors::Colors>, cx: &App) -> Div {
        let style = &self.style;
        let tool_id = self.active.as_str();
        let (ink, stroke, font) = self.style_rows();
        let mut card = popover(cx).p(px(14.)).gap(px(8.)).child(
            div()
                .flex()
                .justify_between()
                .child(
                    self.tools
                        .iter()
                        .find(|t| t.id == tool_id)
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                )
                .items_center()
                .h(px(24.))
                .when_some(colors.filter(|_| ink), |d, c| d.child(c.control(0))),
        );
        if ink {
            card = card.child(
                div().flex().justify_between().items_center().children(
                    [
                        "FF3830", "FF9500", "FFCC00", "34C759", "0096FF", "845EF7", "FF60B2",
                        "FFFFFF", "19191D",
                    ]
                    .map(|hex| {
                        let on = self.ink.trim_start_matches('#').eq_ignore_ascii_case(hex);
                        div()
                            .id(hex)
                            .flex()
                            .justify_center()
                            .items_center()
                            .size(px(26.))
                            .rounded_full()
                            .cursor_pointer()
                            .when(on, |d| d.border_2().border_color(cx.theme().primary))
                            .child(
                                div()
                                    .size(px(18.))
                                    .rounded_full()
                                    .bg(rgb(u32::from_str_radix(hex, 16).unwrap_or(0)))
                                    .border_1()
                                    .border_color(style::edge(cx)),
                            )
                            .on_click(move |_, _, _| send(token, "style", "color", hex))
                    }),
                ),
            );
        }
        let step = |id: &'static str, title: &'static str, val: f32, step: f32| {
            let change =
                move |factor: f32| send(token, "style", id, &(val + step * factor).to_string());
            div()
                .id(id)
                .flex()
                .items_center()
                .h(px(30.))
                .gap(px(4.))
                .child(div().flex_1().child(title))
                .child(
                    self.tool(
                        token,
                        SharedString::from(format!("dec-{id}")),
                        I::Minus,
                        label("减小", "Decrease"),
                    )
                    .on_click(move |_, _, _| change(-1.)),
                )
                .child(div().w(px(56.)).text_center().child(if step >= 1. {
                    format!("{val:.0}")
                } else {
                    format!("{val:.2}")
                }))
                .child(
                    self.tool(
                        token,
                        SharedString::from(format!("inc-{id}")),
                        I::Plus,
                        label("增大", "Increase"),
                    )
                    .on_click(move |_, _, _| change(1.)),
                )
        };
        if stroke {
            card = card.child(step("width", label("线宽", "Stroke"), style.width, 1.));
        }
        if font {
            card = card.child(step("fontSize", label("字号", "Font"), style.font_size, 2.));
        }
        if tool_id == "序号" {
            card = card.child(step(
                "next",
                label("下个序号", "Next number"),
                self.next as f32,
                1.,
            ))
        }
        if tool_id == "局部放大镜" {
            card = card
                .child(step(
                    "strength",
                    label("镜面大小", "Lens size"),
                    style.strength,
                    1.,
                ))
                .child(step(
                    "magnification",
                    label("放大倍率", "Magnification"),
                    style.magnification,
                    0.1,
                ));
        }
        if matches!(tool_id, "马赛克" | "模糊") {
            card = card.child(step(
                "strength",
                label("强度", "Strength"),
                style.strength,
                1.,
            ));
        }
        if matches!(tool_id, "聚光灯" | "图片水印") {
            card = card.child(step(
                "opacity",
                label("不透明度", "Opacity"),
                style.opacity,
                0.05,
            ));
        }
        if tool_id == "图片水印" {
            card = card.child(
                self.button(token, "watermark")
                    .w_full()
                    .label(label("选取水印图片…", "Choose watermark…")),
            );
        }
        if stroke {
            let toggle = |id: &'static str, title: &'static str, on: bool| {
                Button::new(id)
                    .small()
                    .label(title)
                    .selected(on)
                    .on_click(move |_, _, _| send(token, "style", id, ""))
            };
            card = card.child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(toggle("dashed", label("虚线", "Dashed"), style.dashed))
                    .when(tool_id == "箭头", |d| {
                        d.child(toggle(
                            "doubleArrow",
                            label("双向箭头", "Double-ended"),
                            style.double_arrow,
                        ))
                    }),
            );
        }
        card
    }
}

impl Bar {
    fn style_rows(&self) -> (bool, bool, bool) {
        let id = self.active.as_str();
        (
            !matches!(id, "马赛克" | "模糊" | "聚光灯" | "图片水印"),
            matches!(
                id,
                "选择" | "画笔" | "直线" | "箭头" | "尺寸标注" | "矩形" | "椭圆" | "局部放大镜"
            ),
            matches!(id, "选择" | "文字" | "序号" | "尺寸标注"),
        )
    }

    pub(super) fn extent(&self, mode: &str) -> usize {
        match mode {
            "style" => {
                let (ink, stroke, font) = self.style_rows();
                let extra = match self.active.as_str() {
                    "序号" | "马赛克" | "模糊" | "聚光灯" => 1,
                    "局部放大镜" | "图片水印" => 2,
                    _ => 0,
                };
                // Border, padding, title and the exact rows rendered above.
                54 + 34 * usize::from(ink)
                    + 70 * usize::from(stroke)
                    + 38 * (extra + usize::from(font))
            }
            "tools" => 18 + 44 * self.tools.len().div_ceil(5),
            "more" => 18 + 34 * self.more_actions().len(),
            _ if self.picking => 416,
            _ if !self.selected => {
                if self.compact {
                    480
                } else {
                    782
                }
            }
            _ => {
                let mut buttons = 7 + self.visible.len();
                let mut dividers = 3;
                if !self.compact {
                    buttons += 4;
                }
                if !self.narrow {
                    buttons += 3;
                }
                if !self.narrow && !self.editing {
                    buttons += 1 + usize::from(self.frozen);
                    dividers += 1;
                }
                // 29pt cells, 3pt gap and 3pt dividers. Keep margins symmetric.
                16 + buttons * 32 + dividers * 6 + self.templates.width()
            }
        }
    }
}
