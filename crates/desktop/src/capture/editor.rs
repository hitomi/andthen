use super::*;
use crate::chrome;
use crate::library::Editor;
use andthen_application::{markup::presets::Style, workspace::DesktopWorkspace};
use gpui_component::{WindowExt, notification::Notification};
use gpui_component::{
    input::Input,
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
};

pub(super) struct Snapshot {
    pub(super) bar: controls::Bar,
    pub(super) scene: andthen_application::markup::viewport::Scene,
}
impl std::ops::Deref for Snapshot {
    type Target = andthen_application::markup::viewport::Scene;
    fn deref(&self) -> &Self::Target {
        &self.scene
    }
}

impl Capture {
    pub(crate) fn document(&self) -> String {
        format!("capture-{}", self.token)
    }
    pub(crate) fn focused_editor(&self, w: &Window, cx: &App) -> Option<Editor> {
        if let Some(input) = &self.input {
            let editor = &input.editor;
            return editor
                .focus_handle(cx)
                .is_focused(w)
                .then(|| Editor::Area(editor.clone()));
        }
        if let Some(field) = self.colors.as_ref().and_then(|s| s.focused(w, cx)) {
            return Some(Editor::Input(field));
        }
        let name = self.name.as_ref()?;
        name.focus_handle(cx)
            .is_focused(w)
            .then(|| Editor::Input(name.clone()))
    }
    pub(super) fn editor(&self, w: &mut Window, cx: &mut App) -> Div {
        let (Some(data), Some(name)) = (&self.state.editor, &self.name) else {
            return div();
        };
        let token = self.token;
        let key = |id| data.bar.button(token, id);
        let width = f32::from(w.viewport_size().width);
        let mut root = div()
            .relative()
            .size_full()
            .bg(style::canvas(cx))
            .text_color(cx.theme().foreground)
            .text_size(px(13.))
            .overflow_hidden();
        if let Some(image) = &self.base {
            root = root
                .child(area(data.region).shadow(style::lift(cx, true)))
                .child(texture(image.clone(), Some(data.output), Some(data.region)));
        }
        if let Some(crop) = data.crop {
            root = root.child(mask(data.output, crop));
        } else if let Some(selection) = data.selection {
            root = root.child(selection_outline(selection, w.scale_factor(), cx));
        }
        // Only the canvas handles drawing. An open menu or a text input gets
        // first refusal even when it overlaps the image.
        let pointer =
            move |kind: &'static str, p: Point<Pixels>, modifiers: Modifiers, count: usize| {
                super::host::pointer(token, kind, p, modifiers, count);
            };
        let field = name.clone();
        root = root.child(
            div()
                .id("editor-surface")
                .absolute()
                .top(px(48.))
                .bottom_0()
                .left(px(56.))
                .right(px(if data.inspector { 280. } else { 0. }))
                .cursor_crosshair()
                .on_mouse_down(MouseButton::Left, move |e, w, cx| {
                    if field.focus_handle(cx).is_focused(w) {
                        w.blur(cx);
                    }
                    pointer("down", e.position, e.modifiers, e.click_count);
                })
                .on_mouse_down(MouseButton::Right, move |_, _, _| {
                    send(token, "escape", "", "")
                })
                .on_mouse_move(move |e, _, _| {
                    if e.dragging() {
                        pointer("drag", e.position, e.modifiers, 1)
                    } else if cfg!(windows) {
                        pointer("move", e.position, e.modifiers, 1)
                    }
                })
                .on_mouse_up(MouseButton::Left, move |e, _, _| {
                    pointer("up", e.position, e.modifiers, 1)
                })
                .on_mouse_up_out(MouseButton::Left, move |e, _, _| {
                    pointer("up", e.position, e.modifiers, 1)
                }),
        );
        let rail = div()
            .absolute()
            .left_0()
            .top(px(48.))
            .bottom_0()
            .w(px(56.))
            .py(px(10.))
            .bg(style::paper(cx))
            .border_r_1()
            .border_color(style::edge(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .children(data.bar.tools.iter().map(|item| {
                        data.bar
                            .mark(token, item)
                            .w(px(34.))
                            .h(px(32.))
                            .disabled(data.bar.busy || data.bar.picking || data.crop.is_some())
                    }))
                    .overflow_y_scrollbar(),
            );
        root = root.child(rail);
        if data.inspector && !data.bar.picking {
            let block = div()
                .absolute()
                .right_0()
                .top(px(48.))
                .bottom_0()
                .w(px(280.))
                .bg(style::paper(cx))
                .border_l_1()
                .border_color(style::edge(cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .pb(px(16.))
                        .child(
                            data.bar
                                .styles(token, self.colors.as_ref(), cx)
                                .border_0()
                                .h_auto()
                                .flex_shrink_0(),
                        )
                        .child(data.canvas(token, name, self.colors.as_ref(), cx))
                        .overflow_y_scrollbar(),
                );
            root = root.child(block);
        }
        let mut header = chrome::header(w, cx, true)
            .when(cfg!(windows), |d| d.h(px(48.)))
            .px(px(7.))
            .gap(px(if width < 880. { 2. } else { 4. }))
            .bg(style::paper(cx))
            .border_b_1()
            .border_color(style::edge(cx));
        let caption = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_center()
            .text_color(cx.theme().muted_foreground)
            .text_size(px(12.))
            .child(if data.crop.is_some() && width >= 820. {
                let hint = label(
                    "拖动框选，拖动手柄调整大小",
                    "Drag to select or resize with the handles",
                );
                format!("{}  ·  {hint}", data.size)
            } else {
                data.size.clone()
            });
        if data.bar.picking {
            return root.child(
                header
                    .child(
                        tool(
                            "stop-picking",
                            I::X,
                            label("取消取色", "Cancel color picker"),
                        )
                        .on_click(move |_, _, _| send(token, "picker", "", "")),
                    )
                    .child(label(
                        "点按复制颜色 · Esc 取消",
                        "Click to copy color · Esc to cancel",
                    ))
                    .child(caption),
            );
        }
        if data.crop.is_some() {
            return root.child(
                header
                    .child(caption)
                    .child(
                        Button::new("fitCrop")
                            .small()
                            .label(label("适合窗口", "Fit window"))
                            .on_click(move |_, _, _| send(token, "zoom", "0", "")),
                    )
                    .children(["resetCrop", "cancelCrop", "applyCrop"].map(|op| {
                        let title = match op {
                            "resetCrop" => label("完整图片", "Full image"),
                            "cancelCrop" => label("取消", "Cancel"),
                            _ => label("应用裁剪", "Apply crop"),
                        };
                        Button::new(op)
                            .small()
                            .label(title)
                            .when(op == "applyCrop", |b| b.primary())
                            .on_click(move |_, _, _| send(token, op, "", ""))
                    })),
            );
        }
        let scale = data.scale;
        header = header
            .children(["undo", "redo", "delete", "correct"].map(key))
            .child(
                Button::new("crop")
                    .small()
                    .ghost()
                    .w(px(72.))
                    .h(px(29.))
                    .px(px(6.))
                    .icon(I::Crop)
                    .label(label("裁剪", "Crop"))
                    .disabled(data.bar.busy)
                    .on_click(move |_, _, _| send(token, "crop", "", "")),
            )
            .child(caption)
            .child(
                tool("smaller", I::Minus, label("缩小", "Zoom out"))
                    .on_click(move |_, _, _| send(token, "zoom", &(scale / 1.25).to_string(), "")),
            )
            .child(
                Button::new("zoom")
                    .ghost()
                    .small()
                    .w(px(78.))
                    .label(format!("{:.0}%", scale * 100.))
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        for factor in [0., 0.25, 0.5, 0.75, 1., 1.5, 2., 3., 4., 8., 16.] {
                            let title = if factor == 0. {
                                label("适合窗口", "Fit window").to_owned()
                            } else {
                                format!("{:.0}%", factor * 100.)
                            };
                            menu = menu.item(
                                PopupMenuItem::new(title)
                                    .checked((scale - factor).abs() < 0.001)
                                    .on_click(move |_, _, _| {
                                        send(token, "zoom", &factor.to_string(), "")
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .child(
                tool("larger", I::Plus, label("放大", "Zoom in"))
                    .on_click(move |_, _, _| send(token, "zoom", &(scale * 1.25).to_string(), "")),
            )
            .child(
                tool(
                    "actual",
                    I::Focus,
                    label("实际大小 · 100%", "Actual size · 100%"),
                )
                .on_click(move |_, _, _| send(token, "zoom", "1", "")),
            )
            .child(key("picker"));
        if !data.pin {
            header = header
                .children(["ocr", "qr", "ai", "process", "alternate", "pin", "export"].map(key));
        }
        #[cfg(windows)]
        if data.pin {
            header = header.child(key("export"));
        }
        if width >= 820. {
            header = header.child(
                tool(
                    "inspector",
                    I::PanelRight,
                    label("样式与画布", "Style & canvas"),
                )
                .selected(data.inspector)
                .on_click(move |_, _, _| send(token, "inspector", "", "")),
            );
        }
        let header = header.child(key("confirm"));
        #[cfg(windows)]
        let header = header.child(key("cancel"));
        root.child(header)
    }
}

fn selection_outline(
    selection: andthen_application::markup::viewport::Selection,
    backing: f32,
    cx: &App,
) -> Div {
    let accent = cx.theme().primary;
    let snap = |n: f32| (n * backing).round() / backing;
    let [x, y, w, h] = selection.outline;
    let [left, top, right, bottom] = [x - 3., y - 3., x + w + 3., y + h + 3.].map(snap);
    let mut view = div().absolute().inset_0().child(
        area([left, top, right - left, bottom - top])
            .rounded(px(3.))
            .border_1()
            .border_color(accent.opacity(0.9))
            .shadow_sm(),
    );
    if let Some(handles) = selection.handles {
        for [x, y] in handles {
            view = view.child(
                area([snap(x) - 4., snap(y) - 4., 8., 8.])
                    .rounded_full()
                    .bg(white())
                    .border_1()
                    .border_color(accent)
                    .shadow_sm(),
            );
        }
    }
    view
}

fn mask([x, y, w, h]: Box4, [a, b, d, t]: Box4) -> Div {
    let mut layer = div().absolute().inset_0();
    for cell in [
        [x, y, w, b - y],
        [x, b + t, w, y + h - b - t],
        [x, b, a - x, t],
        [a + d, b, x + w - a - d, t],
    ] {
        if cell[2] > 0. && cell[3] > 0. {
            layer = layer.child(area(cell).bg(black().opacity(0.55)));
        }
    }
    layer = layer.child(area([a, b, d, t]).border_1().border_color(white()));
    for v in [1. / 3., 2. / 3.] {
        layer = layer
            .child(area([a + v * d, b, 1., t]).bg(white().opacity(0.4)))
            .child(area([a, b + v * t, d, 1.]).bg(white().opacity(0.4)));
    }
    for u in [0., 0.5, 1.] {
        for v in [0., 0.5, 1.] {
            if u != 0.5 || v != 0.5 {
                layer = layer.child(
                    area([a + u * d - 4., b + v * t - 4., 8., 8.])
                        .rounded(px(2.))
                        .bg(white())
                        .shadow_sm(),
                );
            }
        }
    }
    layer
}
fn update_preset(name: &str, value: Option<Style>, w: &mut Window, cx: &mut App) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let Some(store) = app.store() else {
        return false;
    };
    let ok = if name.is_empty() && value.is_none() {
        app.presets.reload(&store)
    } else {
        app.presets.update(&store, name, value)
    };
    if !ok {
        w.push_notification(
            Notification::error(label(
                "无法更新画布预设，原数据已保留。",
                "Could not update canvas presets. Existing data was preserved.",
            )),
            cx,
        );
    }
    cx.refresh_windows();
    ok
}

impl Snapshot {
    pub(super) fn save(&self, name: &str, w: &mut Window, cx: &mut App) -> bool {
        update_preset(name, Some(self.beauty), w, cx)
    }

    fn canvas(
        &self,
        token: u64,
        name: &Entity<InputState>,
        colors: Option<&colors::Colors>,
        cx: &App,
    ) -> Div {
        let command = move |id: &str, value: &str| send(token, "canvas", id, value);
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label("画布", "Canvas")),
            )
            .child(
                Button::new("background")
                    .small()
                    .ghost()
                    .label(if self.enabled {
                        label("启用", "On")
                    } else {
                        label("关闭", "Off")
                    })
                    .selected(self.enabled)
                    .on_click(move |_, _, _| command("enabled", "")),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(10.))
            .border_t_1()
            .border_color(style::edge(cx))
            .child(heading)
            .child(
                div().flex().justify_between().children(
                    [
                        (0xeaf0f5, 0xa6bdd4),
                        (0xb3cbe2, 0x6d80b8),
                        (0xfce7d8, 0xe6a192),
                        (0xdad3ed, 0x9483bb),
                        (0xcadfd7, 0x789d92),
                        (0x4e5568, 0x1c202b),
                        (0xffffff, 0xf0f0f0),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (a, b))| {
                        div()
                            .id(("color", i))
                            .cursor_pointer()
                            .size(px(30.))
                            .overflow_hidden()
                            .rounded(px(9.))
                            .bg(linear_gradient(
                                145.,
                                linear_color_stop(rgb(a), 0.),
                                linear_color_stop(rgb(b), 1.),
                            ))
                            .border_1()
                            .border_color(style::edge(cx))
                            .on_click(move |_, _, _| command("colors", &format!("{a:06X},{b:06X}")))
                    }),
                ),
            );
        let key = name.read(cx).value().trim().to_owned();
        let names = DesktopWorkspace::application().and_then(|app| app.presets.names());
        let can_save = names.is_some();
        let presets = names.unwrap_or_default();
        let exists = presets.contains(&key);
        let style = self.beauty;
        let field = name.clone();
        body = body.child(
            Button::new("presets")
                .small()
                .w_full()
                .label(if exists {
                    key.clone()
                } else {
                    label("画布预设", "Presets").to_owned()
                })
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    let reset = field.clone();
                    menu = menu.item(
                        PopupMenuItem::new(label("恢复默认参数", "Restore defaults")).on_click(
                            move |_, w, cx| {
                                reset.update(cx, |s, cx| s.set_value("", w, cx));
                                command("reset", "")
                            },
                        ),
                    );
                    for title in &presets {
                        let id = title.clone();
                        let field = field.clone();
                        menu =
                            menu.item(PopupMenuItem::new(id.clone()).on_click(move |_, w, cx| {
                                field.update(cx, |s, cx| s.set_value(id.clone(), w, cx));
                                command("preset", &id);
                            }));
                    }
                    menu
                }),
        );
        if !self.enabled {
            return body;
        }
        let b = &self.beauty.paint;
        if let Some(fields) = colors {
            body = body.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(fields.control(1))
                    .when(b.gradient, |d| {
                        d.child(gpui_component::Icon::new(I::ArrowRight).size(px(14.)))
                            .child(fields.control(2))
                    }),
            );
        }
        body = body
            .child(
                Button::new("gradient")
                    .small()
                    .ghost()
                    .label(label("渐变", "Gradient"))
                    .selected(b.gradient)
                    .on_click(move |_, _, _| command("gradient", "")),
            )
            .child(
                div().flex().items_center().justify_between().children(
                    [
                        (label("自动", "Auto"), 0.),
                        ("1:1", 1.),
                        ("4:3", 4. / 3.),
                        ("16:9", 16. / 9.),
                        ("9:16", 9. / 16.),
                    ]
                    .into_iter()
                    .map(|(title, ratio): (&'static str, f64)| {
                        Button::new(title)
                            .xsmall()
                            .ghost()
                            .label(title)
                            .selected((ratio - b.ratio).abs() < 0.001)
                            .on_click(move |_, _, _| command("ratio", &ratio.to_string()))
                    }),
                ),
            );
        for (id, title, v, step) in [
            ("padding", label("边距", "Inset"), b.padding, 4.),
            ("radius", label("圆角", "Radius"), b.radius, 1.),
            ("shadow", label("阴影", "Shadow"), b.shadow, 1.),
        ] {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().flex_1().child(title))
                    .child(
                        tool(
                            SharedString::from(format!("less-{id}")),
                            I::Minus,
                            label("减小", "Decrease"),
                        )
                        .on_click(move |_, _, _| command(id, &(v - step).to_string())),
                    )
                    .child(div().w(px(56.)).text_center().child(format!("{v:.0}")))
                    .child(
                        tool(
                            SharedString::from(format!("more-{id}")),
                            I::Plus,
                            label("增大", "Increase"),
                        )
                        .on_click(move |_, _, _| command(id, &(v + step).to_string())),
                    ),
            );
        }
        if !can_save {
            return body.child(
                Button::new("reload-presets")
                    .small()
                    .label(label("重新读取预设", "Reload presets"))
                    .on_click(move |_, w, cx| {
                        update_preset("", None, w, cx);
                    }),
            );
        }
        let save = key.clone();
        let delete = name.clone();
        body.child(Input::new(name).small()).child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    Button::new("save")
                        .small()
                        .label(if exists {
                            label("更新预设", "Update preset")
                        } else {
                            label("保存预设", "Save preset")
                        })
                        .disabled(key.is_empty())
                        .on_click(move |_, w, cx| {
                            update_preset(&save, Some(style), w, cx);
                        }),
                )
                .child(
                    tool(
                        "delete-preset",
                        I::Trash,
                        label("删除预设", "Delete preset"),
                    )
                    .disabled(!exists)
                    .dropdown_menu(move |menu, _, _| {
                        let id = key.clone();
                        let field = delete.clone();
                        menu.item(
                            PopupMenuItem::new(label("确认删除预设", "Confirm deletion")).on_click(
                                move |_, w, cx| {
                                    if field.read(cx).value().trim() == id
                                        && update_preset(&id, None, w, cx)
                                    {
                                        field.update(cx, |s, cx| s.set_value("", w, cx));
                                    }
                                },
                            ),
                        )
                    }),
                ),
        )
    }
}
