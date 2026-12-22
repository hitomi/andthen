use super::*;
use andthen_core::pins::Motion;
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Sliders {
    states: HashMap<&'static str, Entity<SliderState>>,
    dragging: Option<&'static str>,
}

impl Sliders {
    fn track(
        &mut self,
        key: &'static str,
        range: (f32, f32, f32),
        value: f32,
        w: &mut Window,
        cx: &mut Context<Pin>,
    ) {
        if self.dragging == Some(key) {
            return;
        }
        let (min, max, step) = range;
        if max <= min {
            return;
        }
        let state = self.states.entry(key).or_insert_with(|| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(min)
                    .max(max)
                    .step(step)
                    .default_value(value)
            });
            cx.subscribe(&state, move |pin, _, event: &SliderEvent, cx| {
                let value = match event {
                    SliderEvent::Change(SliderValue::Single(v)) => {
                        pin.sliders.dragging = Some(key);
                        *v
                    }
                    SliderEvent::Release(SliderValue::Single(v)) => {
                        pin.sliders.dragging = None;
                        *v
                    }
                    _ => return,
                };
                if key != "seek" || pin.sliders.dragging.is_none() {
                    send(pin.token, key, &value.to_string(), "");
                }
                cx.notify();
            })
            .detach();
            state
        });
        if state.read(cx).value() != SliderValue::Single(value) {
            state.update(cx, |s, cx| s.set_value(value, w, cx));
        }
    }

    pub(super) fn sync(&mut self, data: &Snapshot, w: &mut Window, cx: &mut Context<Pin>) {
        if data.surface == "menu" {
            self.track("opacity", (0.15, 1., 0.01), data.opacity, w, cx);
            self.track("speed", (0.25, 3., 0.25), data.speed, w, cx);
            if data.kind == "text" {
                self.track("font", (10., 48., 1.), data.font, w, cx);
            }
        } else if data.surface == "tools" && data.kind == "video" {
            self.track("seek", (0., data.duration, 0.1), data.seconds, w, cx);
        }
    }

    fn slider(&self, key: &str, title: &'static str) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .mx(px(6.))
            .when_some(self.states.get(key), |d, state| {
                d.child(Slider::new(state).accessibility_label(title))
            })
    }

    fn line(&self, key: &str, title: &'static str, value: String, cx: &App) -> Div {
        row()
            .gap(px(7.))
            .w_full()
            .min_h(px(27.))
            .child(title)
            .child(self.slider(key, title))
            .child(
                div()
                    .w(px(42.))
                    .text_right()
                    .text_color(cx.theme().muted_foreground)
                    .child(value),
            )
    }
}

fn time(s: f32) -> String {
    let secs = s.min(999_999_999.) as u32;
    format!("{}:{:02}", secs / 60, secs % 60)
}

impl Pin {
    fn playback(&self, full: bool) -> Div {
        let s = &self.data;
        let play = if s.playing {
            label("暂停", "Pause")
        } else {
            label("播放", "Play")
        };
        let seek = label("播放位置", "Playhead");
        row()
            .flex_1()
            .min_w_0()
            .child(
                self.button(
                    "play",
                    if s.playing {
                        IconName::Pause
                    } else {
                        IconName::Play
                    },
                    play,
                )
                .disabled(s.duration <= 0.),
            )
            .when(full, |r| {
                r.child(div().text_size(px(11.)).child(time(s.seconds)))
                    .child(self.sliders.slider("seek", seek))
                    .child(div().text_size(px(11.)).child(time(s.duration)))
            })
            .child(
                self.button(
                    "mute",
                    if s.muted {
                        IconName::VolumeX
                    } else {
                        IconName::Volume2
                    },
                    label("静音", "Mute"),
                )
                .selected(s.muted),
            )
            .child(
                self.button("loop", IconName::Repeat, label("循环播放", "Loop"))
                    .selected(s.looping),
            )
    }

    fn icon(&self, key: &'static str, cx: &App) -> Button {
        use IconName::*;
        let s = &self.data;
        match key {
            "fold" => self.button(
                key,
                icons::fold(s.folded),
                if s.folded {
                    label("展开", "Expand")
                } else {
                    label("折叠为图标", "Collapse")
                },
            ),
            "edit" => self.button(key, PencilLine, label("编辑标注", "Annotate")),
            "sample" => self
                .button(key, Pipette, label("取色", "Sample colors"))
                .selected(s.sampling),
            "gray" => self
                .button(key, Contrast, label("灰度预览", "Grayscale"))
                .selected(s.effect == "gray"),
            "ocr" => self.button(key, ScanText, label("识别文字", "Read text")),
            "qr" => {
                let (icon, title) = if s.kind == "text" {
                    (QrCode, label("生成二维码", "Generate QR code"))
                } else {
                    (ScanQrCode, label("识别二维码", "Read QR code"))
                };
                self.button(key, icon, title).when(s.detected, |b| {
                    b.text_color(cx.theme().primary).selected(true)
                })
            }
            "copy" => self.button(key, Copy, label("复制", "Copy")),
            "ai" => self.button(key, Sparkles, label("AI 模板", "AI templates")),
            "toggleEdit" => self
                .button(
                    key,
                    if s.editing { Check } else { SquarePen },
                    if s.editing {
                        label("完成编辑", "Finish editing")
                    } else {
                        label("编辑笔记", "Edit note")
                    },
                )
                .selected(s.editing)
                .disabled(s.composing),
            "task" => self
                .button(key, ListChecks, label("插入待办事项", "Insert task"))
                .disabled(!s.editing || s.composing),
            "convert" => self
                .button(key, NotebookPen, label("转为笔记并编辑", "Convert to note"))
                .disabled(!s.can_convert),
            "options" => self.button(key, Ellipsis, label("贴窗选项", "Pin options")),
            "hide" => self.button(key, EyeOff, label("隐藏", "Hide")),
            "close" => self.button(key, X, label("关闭贴窗", "Close pin")),
            _ => unreachable!(),
        }
    }

    fn keys(&self) -> &'static [&'static str] {
        match self.data.kind.as_str() {
            "image" => &["edit", "sample", "gray", "ocr", "qr", "copy", "ai"],
            "text" if self.data.note.is_empty() => &["convert", "copy", "qr", "ai"],
            "text" => &["toggleEdit", "task", "copy", "qr", "ai"],
            _ => &[],
        }
    }

    pub(super) fn tools(&self, w: &Window, cx: &App) -> Div {
        let full = w.viewport_size().width >= px(306.);
        let mut bar = toolbar(cx)
            .justify_between()
            .child(self.icon("fold", cx))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(1.))
                    .h(px(16.))
                    .bg(style::edge(cx)),
            );
        if self.data.kind == "video" {
            bar = bar.child(self.playback(full));
        } else {
            let capacity = ((f32::from(w.viewport_size().width) - 88.) / 32.).max(0.) as usize;
            for &key in self.keys().iter().take(capacity) {
                bar = bar.child(self.icon(key, cx));
            }
        }
        bar.child(self.icon("options", cx))
    }

    pub(super) fn effect(&self) -> impl IntoElement {
        let s = &self.data;
        let token = self.token;
        let current = s.effect.clone();
        let profiles = s.profiles.clone();
        let original = label("原色", "Original");
        let grayscale = label("灰度", "Grayscale");
        let caption = match current.as_str() {
            "gray" => grayscale.to_owned(),
            "proof" => s.profile.clone(),
            _ => original.to_owned(),
        };
        Button::new("effect")
            .small()
            .ghost()
            .dropdown_caret(true)
            .child(div().max_w(px(114.)).min_w_0().truncate().child(caption))
            .dropdown_menu(move |mut menu, w, cx| {
                for (id, title) in [("original", original), ("gray", grayscale)] {
                    menu = menu.item(
                        PopupMenuItem::new(title)
                            .checked(current == id)
                            .on_click(move |_, _, _| send(token, "effect", id, "")),
                    );
                }
                let profiles = profiles.clone();
                menu.submenu(
                    label("ICC 软打样", "ICC soft proof"),
                    w,
                    cx,
                    move |mut sub, _, _| {
                        for (index, name) in profiles.iter().enumerate() {
                            sub = sub.item(PopupMenuItem::new(name.clone()).on_click(
                                move |_, _, _| send(token, "effect", &index.to_string(), ""),
                            ));
                        }
                        sub.item(
                            PopupMenuItem::new(label("选择其他配置…", "Choose profile…"))
                                .on_click(move |_, _, _| send(token, "effect", "browse", "")),
                        )
                    },
                )
            })
    }

    fn action_line(&self, op: &'static str, icon: IconName, title: &'static str) -> Button {
        self.command(
            Button::new(op)
                .small()
                .ghost()
                .w_full()
                .justify_start()
                .icon(icon)
                .label(title),
            op,
            "",
        )
    }

    pub(super) fn menu(&self, cx: &App) -> Div {
        use IconName::*;
        let s = &self.data;
        let mut keys = row().w_full().justify_between();
        for &key in self.keys() {
            keys = keys.child(self.icon(key, cx));
        }
        let mut body = stack()
            .w_full()
            .p(px(12.))
            .gap(px(7.))
            .child(
                row()
                    .w_full()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.title.clone()),
                    )
                    .when(!s.editing, |row| {
                        row.child(
                            self.button(
                                "operations",
                                ArrowUpRight,
                                label("继续处理", "Open actions"),
                            )
                            .disabled(s.turning),
                        )
                    })
                    .child(self.icon("fold", cx))
                    .child(self.icon("hide", cx))
                    .child(self.icon("close", cx)),
            )
            .child(if s.kind == "video" {
                self.playback(false)
            } else {
                keys
            })
            .child(divider(cx))
            .child(self.sliders.line(
                "opacity",
                label("透明度", "Opacity"),
                format!("{:.0}%", 100. * s.opacity),
                cx,
            ));
        let mut modes = style::capsule(cx).w_full().justify_between();
        for (i, (id, title, mode)) in [
            ("0", label("静止", "Still"), Motion::Still),
            ("1", label("DVD 弹跳", "DVD bounce"), Motion::Bounce),
            ("2", label("跟随鼠标", "Follow cursor"), Motion::Follow),
            ("3", label("躲避鼠标", "Dodge cursor"), Motion::Dodge),
        ]
        .into_iter()
        .enumerate()
        {
            modes = modes.child(
                self.command(
                    crate::overlay::floating_tool(("motion", i), icons::motion(mode), title)
                        .selected(i == s.mode)
                        .w(px(53.)),
                    "mode",
                    id,
                ),
            );
        }
        body = body
            .child(
                row()
                    .justify_between()
                    .child(label("移动方式", "Motion"))
                    .child(
                        self.button(
                            "speedDefault",
                            RotateCcw,
                            label("恢复默认速度", "Default speed"),
                        )
                        .disabled(!s.custom_speed),
                    ),
            )
            .child(modes)
            .child(
                self.sliders
                    .line("speed", label("速度", "Speed"), format!("{}×", s.speed), cx),
            )
            .child(divider(cx));
        if s.kind == "image" {
            let mut orientation = style::capsule(cx).w_full().justify_between();
            for (action, icon, title) in [
                (
                    "rotateLeft",
                    RotateCcwSquare,
                    label("左转 90°", "Rotate left 90°"),
                ),
                (
                    "rotateRight",
                    RotateCwSquare,
                    label("右转 90°", "Rotate right 90°"),
                ),
                (
                    "flipHorizontal",
                    FlipHorizontal2,
                    label("水平翻转", "Flip horizontally"),
                ),
                (
                    "flipVertical",
                    FlipVertical2,
                    label("垂直翻转", "Flip vertically"),
                ),
                (
                    "resetDirection",
                    Undo2,
                    label("恢复原始方向", "Reset orientation"),
                ),
            ] {
                orientation = orientation.child(self.button(action, icon, title).disabled(
                    s.turning
                        || !s.ready
                        || s.editing
                        || (action == "resetDirection" && !s.reoriented),
                ));
            }
            body = body
                .child(
                    row()
                        .justify_between()
                        .child(label("预览效果", "Effect"))
                        .child(self.effect()),
                )
                .when(!s.folded, |menu| {
                    menu.child(orientation)
                        .child(self.action_line(
                            "scale",
                            Expand,
                            label("恢复原尺寸", "Actual size"),
                        ))
                        .child(self.action_line(
                            "duplicate",
                            CopyPlus,
                            label("新建实例", "Duplicate pin"),
                        ))
                })
                .child(self.action_line("save", Save, label("另存为新截图", "Save as new capture")))
                .child(self.action_line("export", Download, label("导出 PNG…", "Export PNG…")));
        } else if s.kind == "text" {
            body = body.child(self.sliders.line(
                "font",
                label("字号", "Font size"),
                format!("{:.0} pt", s.font),
                cx,
            ));
        }
        let title = if s.pass {
            label("关闭鼠标穿透", "Disable click-through")
        } else {
            label("开启鼠标穿透", "Enable click-through")
        };
        body = body
            .child(self.action_line("pass", MousePointerClick, title))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child(if crate::english() {
                        format!("Hold {} to interact with all pins.", s.pause_key)
                    } else {
                        format!("按住 {} 可操作全部贴窗。", s.pause_key)
                    }),
            );
        stack()
            .size_full()
            .bg(style::paper(cx))
            .rounded(px(15.))
            .border_1()
            .border_color(style::edge(cx))
            .overflow_hidden()
            .child(
                div()
                    .id("menu")
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }
}
