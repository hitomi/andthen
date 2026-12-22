use super::*;
use gpui_component::tooltip::Tooltip;

fn color(code: &str) -> Option<Hsla> {
    u32::from_str_radix(code.trim_start_matches('#'), 16)
        .ok()
        .map(|v| rgb(v).into())
}

impl Pin {
    pub(super) fn loupe(&self, cx: &App) -> Div {
        let s = &self.data;
        let mut glass = div()
            .relative()
            .size(px(132.))
            .overflow_hidden()
            .rounded_full()
            .shadow(style::lift(cx, true));
        for (i, hex) in s.cells.iter().enumerate() {
            let bg = color(hex).unwrap_or_else(|| {
                if i % 2 == 0 {
                    rgb(0x979797).into()
                } else {
                    white()
                }
            });
            glass = glass.child(
                div()
                    .absolute()
                    .left(px((i % 11) as f32 * 12.))
                    .top(px((i / 11) as f32 * 12.))
                    .size(px(12.))
                    .bg(bg)
                    .border_b_1()
                    .border_r_1()
                    .border_color(black().opacity(0.22)),
            );
        }
        glass = glass
            .child(
                div()
                    .absolute()
                    .left(px(57.))
                    .top(px(57.))
                    .size(px(18.))
                    .border_2()
                    .border_color(black())
                    .child(
                        row()
                            .size_full()
                            .justify_center()
                            .border_2()
                            .border_color(white())
                            .when(s.value.is_empty(), |r| r.text_color(black()).child("×")),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .border_2()
                    .border_color(white())
                    .rounded_full(),
            );
        stack()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(glass)
            .child(
                stack()
                    .items_center()
                    .w(px(160.))
                    .h(px(46.))
                    .justify_center()
                    .rounded(px(13.))
                    .bg(style::paper(cx))
                    .shadow(style::lift(cx, true))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if s.value.is_empty() {
                                label("不可取样", "Unavailable").to_owned()
                            } else {
                                s.value.clone()
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .max_w_full()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.source.clone()),
                    ),
            )
    }

    fn segment(
        &self,
        op: &'static str,
        items: [(&'static str, &'static str); 2],
        right: bool,
        cx: &App,
    ) -> Div {
        let mut group = style::capsule(cx);
        for (i, (name, value)) in items.into_iter().enumerate() {
            let button = Button::new((op, i))
                .ghost()
                .small()
                .rounded(px(12.))
                .h(px(24.))
                .label(name)
                .selected(right == (i == 1));
            group = group.child(self.command(button, op, value));
        }
        group
    }

    fn samples(&self, cx: &App) -> Div {
        let s = &self.data;
        let token = self.token;
        let mut card = stack()
            .flex_1()
            .min_h_0()
            .rounded(px(12.))
            .border_1()
            .border_color(style::edge(cx))
            .bg(style::paper(cx))
            .shadow(style::lift(cx, false))
            .overflow_hidden();
        if s.samples.is_empty() {
            card = card
                .items_center()
                .justify_center()
                .gap(px(5.))
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::Pipette).size(px(20.)))
                .child(label("点按贴图添加取色点", "Click the image to sample"))
                .child(div().text_size(px(11.)).child(label(
                    "方向键微调 · ⌥ 拖动或缩放",
                    "Arrow keys to nudge · ⌥ to move or resize",
                )));
        } else {
            let mut rows = stack()
                .id("samples")
                .size_full()
                .p(px(4.))
                .track_scroll(&self.rows)
                .overflow_y_scrollbar();
            for (i, item) in s.samples.iter().enumerate() {
                let selected = i == s.selected;
                let point = format!("{},{}", item.point.x, item.point.y);
                let caption = if item.label.is_empty() {
                    label("不可取样", "Unavailable").to_owned()
                } else {
                    item.label.clone()
                };
                let help = format!("({}, {})", item.point.x, item.point.y);
                let copy = point.clone();
                let choose = Button::new(("choose", i))
                    .ghost()
                    .small()
                    .min_w_0()
                    .flex_1()
                    .justify_start()
                    .disabled(!s.ready)
                    .tooltip(help.clone())
                    .child(
                        row()
                            .w_full()
                            .min_w_0()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .w(px(22.))
                                    .text_right()
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child((i + 1).to_string()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .rounded(px(6.))
                                    .size(px(22.))
                                    .bg(color(&item.color).unwrap_or_else(|| style::edge(cx)))
                                    .border_1()
                                    .border_color(style::edge(cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_left()
                                    .truncate()
                                    .text_size(px(12.))
                                    .when(!item.color.is_empty(), |d| {
                                        d.font_family(cx.theme().mono_font_family.clone())
                                    })
                                    .child(caption),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(help),
                            ),
                    )
                    .on_click(move |_, _, _| send(token, "choose", &i.to_string(), &point));
                rows = rows.child(
                    row()
                        .flex_shrink_0()
                        .h(px(34.))
                        .w_full()
                        .rounded(px(8.))
                        .when(selected, |r| r.bg(cx.theme().primary.opacity(0.13)))
                        .child(choose)
                        .child(
                            tool(("copy", i), IconName::Copy, label("复制色值", "Copy color"))
                                .disabled(item.color.is_empty())
                                .on_click(move |_, _, _| {
                                    send(token, "copyPoint", &i.to_string(), &copy)
                                }),
                        ),
                );
            }
            card = card.child(rows);
        }
        card
    }

    fn swatches(&self, cx: &App) -> Div {
        let s = &self.data;
        let token = self.token;
        let band = row()
            .gap_0()
            .w_full()
            .h(px(36.))
            .rounded(px(9.))
            .overflow_hidden()
            .bg(style::edge(cx));
        if s.palette.is_empty() {
            return band
                .justify_center()
                .text_size(px(11.))
                .text_color(cx.theme().muted_foreground)
                .child(if s.choosing {
                    label(
                        "拖动贴图选择提色范围",
                        "Drag on the image to select an area",
                    )
                } else if !s.ready {
                    label("正在准备颜色…", "Preparing colors…")
                } else {
                    label("没有可用颜色", "No colors")
                });
        }
        let mut strip = row()
            .id("swatches")
            .size_full()
            .gap_0()
            .track_scroll(&self.strip)
            .overflow_x_scroll();
        for (i, hex) in s.palette.iter().enumerate() {
            let value = s.values.get(i).cloned().unwrap_or_else(|| hex.clone());
            let hex = hex.clone();
            let item = div()
                .id(("swatch", i))
                .flex_1()
                .min_w(px(26.))
                .h_full()
                .cursor_pointer()
                .bg(color(&hex).unwrap_or_else(|| style::edge(cx)))
                .aria_label(value.clone())
                .when(s.swatch == i as isize, |r| {
                    r.p(px(3.)).child(
                        div()
                            .size_full()
                            .rounded(px(5.))
                            .border_2()
                            .border_color(black().opacity(0.8))
                            .child(
                                div()
                                    .rounded(px(3.))
                                    .size_full()
                                    .border_1()
                                    .border_color(white()),
                            ),
                    )
                })
                .tooltip(move |w, cx| Tooltip::new(value.clone()).build(w, cx))
                .on_click(move |_, _, _| send(token, "swatch", &i.to_string(), &hex));
            strip = strip.child(item);
        }
        band.child(strip)
    }

    pub(super) fn inspector(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = &self.data;
        let available = !s.palette.is_empty() && s.ready && !s.choosing;
        let header = chrome::header(w, cx, false).child(
            div()
                .ml(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label("颜色参考", "Color reference")),
        );
        let source = self.segment(
            "source",
            [
                (label("当前预览", "Preview"), "preview"),
                (label("原图", "Original"), "original"),
            ],
            s.original,
            cx,
        );
        let format = self.segment(
            "format",
            [("HEX", "HEX"), ("RGB", "RGB")],
            s.format == "RGB",
            cx,
        );
        let mode = self.segment(
            "automatic",
            [(label("手选", "Manual"), "0"), (label("自动", "Auto"), "1")],
            s.automatic,
            cx,
        );
        let mut panel = stack()
            .min_h_0()
            .flex_1()
            .px(px(14.))
            .pb(px(13.))
            .gap(px(7.))
            .text_size(px(12.));
        panel = panel
            .child(
                row()
                    .w_full()
                    .gap(px(8.))
                    .when_some(self.texture.as_ref().filter(|_| s.image), |r, image| {
                        r.child(
                            img(image.clone())
                                .size(px(36.))
                                .rounded(px(7.))
                                .object_fit(ObjectFit::Cover),
                        )
                    })
                    .child(
                        stack()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(s.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(s.source.clone()),
                            ),
                    )
                    .child(self.effect()),
            )
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(label("取色来源", "Sample from"))
                    .child(source),
            )
            .child(divider(cx))
            .child(
                row()
                    .w_full()
                    .gap(px(2.))
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{}  {}",
                        label("取色点", "Points"),
                        s.samples.len()
                    )))
                    .child(format)
                    .child(self.button(
                        "visible",
                        if s.visible {
                            IconName::Eye
                        } else {
                            IconName::EyeOff
                        },
                        label("显示或隐藏取色点", "Toggle markers"),
                    ))
                    .child(
                        self.button(
                            "delete",
                            IconName::Trash,
                            label("删除取色点", "Remove point"),
                        )
                        .disabled(s.samples.is_empty() || !s.ready),
                    ),
            )
            .child(self.samples(cx))
            .child(
                row().w_full().justify_between().child(mode).child(
                    self.command(
                        Button::new("values")
                            .small()
                            .icon(IconName::Copy)
                            .label(format!("{} {}", label("复制", "Copy"), s.format))
                            .disabled(!available),
                        "copyValues",
                        "",
                    ),
                ),
            );
        if s.automatic {
            panel = panel.child(
                row()
                    .w_full()
                    .justify_between()
                    .child(
                        self.command(
                            Button::new("full")
                                .small()
                                .ghost()
                                .label(label("全图", "Whole image"))
                                .disabled(!s.ready),
                            "full",
                            "",
                        ),
                    )
                    .child(
                        self.command(
                            Button::new("chooseRange")
                                .small()
                                .ghost()
                                .icon(IconName::SquareDashed)
                                .label(if s.choosing {
                                    label("取消框选", "Cancel selection")
                                } else {
                                    label("框选提色", "From area")
                                })
                                .selected(s.choosing)
                                .disabled(!s.ready),
                            "chooseRange",
                            "",
                        ),
                    ),
            );
        }
        panel = panel.child(self.swatches(cx)).child(
            row()
                .justify_between()
                .w_full()
                .child(
                    self.command(
                        Button::new("labels")
                            .small()
                            .ghost()
                            .label(label("附带 HEX", "HEX labels"))
                            .selected(s.labels),
                        "labels",
                        "",
                    ),
                )
                .child(
                    self.command(
                        Button::new("copyPalette")
                            .small()
                            .label(label("复制色板图片", "Copy image"))
                            .disabled(!available),
                        "copyPalette",
                        "",
                    ),
                )
                .child(
                    self.button(
                        "exportPalette",
                        IconName::Download,
                        label("另存色板 PNG", "Save palette PNG"),
                    )
                    .disabled(!available),
                ),
        );
        stack()
            .size_full()
            .bg(style::canvas(cx))
            .child(header)
            .child(panel)
    }
}
