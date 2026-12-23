use super::*;
use andthen_application::preferences::tools;

// A jump from Capture scrolls to this child, independent of the number of
// global shortcuts, pin preferences, and the window's current scale.
pub(super) const EDIT_SECTION: usize = 3;

impl Preferences {
    fn key_button(&self, key: &Key, cx: &Context<Self>) -> Div {
        let active = self.data.listening == key.id;
        let id = key.id.clone();
        let issue = key.issue.clone();
        let title = if active {
            label("键入组合键", "Press keys…").to_owned()
        } else {
            key.value.clone()
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .when(!issue.is_empty(), |v| {
                v.child(
                    Button::new(SharedString::from(format!("issue-{id}")))
                        .ghost()
                        .small()
                        .icon(IconName::TriangleAlert)
                        .text_color(rgb(0xd78918))
                        .tooltip(issue.clone())
                        .accessibility_label(issue.clone())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.notice = issue.clone();
                            cx.notify()
                        })),
                )
            })
            .child(
                Button::new(SharedString::from(format!("record-{id}")))
                    .small()
                    .w(px(132.))
                    .rounded(px(8.))
                    .label(title)
                    .accessibility_label(key.title.clone())
                    .when(active, |b| b.primary())
                    .on_click(move |_, w, _| crate::platform::listen_shortcut(&id, w)),
            )
    }
    fn bindings(&self, mut g: Div, keys: &[Key], cx: &Context<Self>) -> Div {
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                g = g.child(divider(cx));
            }
            let controls = self.key_button(key, cx);
            if key.id.starts_with("template.") || key.id.starts_with("script.") {
                let icon = if key.id.starts_with("template.") {
                    IconName::Sparkles
                } else {
                    IconName::Code
                };
                g = g.child(
                    line()
                        .min_h(px(41.))
                        .child(Icon::new(icon).size(px(16.)).text_color(cx.theme().primary))
                        .child(div().flex_1().min_w_0().truncate().child(key.title.clone()))
                        .child(controls),
                );
            } else {
                g = g.child(row(key.title.clone(), &key.detail, controls, cx));
            }
        }
        g
    }
    pub(super) fn shortcuts(&self, body: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let data = &self.data;
        let globals = group(cx).when(data.can_retry_keys, |g| {
            g.child(
                warning(
                    label(
                        "部分快捷键未能注册。",
                        "Some shortcuts couldn’t be registered.",
                    ),
                    cx,
                )
                .child(action("retryKeys", label("重试注册", "Retry Registration"))),
            )
            .child(divider(cx))
        });
        let globals = self
            .bindings(globals, &data.globals, cx)
            .child(divider(cx))
            .child(
                line()
                    .py(px(11.))
                    .child(small(
                        label(
                            "点按后录入组合键，按 Delete 清除，Esc 取消。",
                            "Click to record a shortcut. Delete clears it, Esc cancels.",
                        ),
                        cx,
                    ))
                    .child(
                        Button::new("resetKeys")
                            .small()
                            .rounded(px(8.))
                            .label(label("恢复默认…", "Restore Defaults…"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.confirm = Some(Confirm::Reset);
                                w.focus(&s.focus, cx);
                                cx.notify()
                            })),
                    ),
            );
        let mut cycle = group(cx).py(px(11.)).gap(px(7.));
        if let Some(binding) = &data.cycle {
            let name = label("循环选择并粘贴", "Cycle and paste");
            cycle=cycle.child(line()
                .child(toggle("cycle",name,data.cycling).label(name))
                .child(self.key_button(binding,cx)))
                .when(!data.cycling && !data.previous.is_empty(),|v|v.child(small(format!("{} {}",label("上次使用","Last used"),data.previous),cx)))
                .child(small(label("设置快捷键即开启。按住修饰键，重复按主键切换，松开修饰键粘贴。",
                    "Assigning a shortcut enables cycling. Hold modifiers and press the key repeatedly, then release the modifiers to paste."),cx));
        }
        let pins=group(cx).py(px(10.)).gap(px(9.)).child(self.motion.clone())
            .child(small(label("按住暂停键时，所有贴窗暂停移动并临时解除鼠标穿透。单独调过速度的贴窗保留自己的速度。",
                "Hold to pause motion and disable click-through on all pins. Individual speed overrides are preserved."),cx));
        let mut edit = group(cx);
        for key in &data.edit {
            let id = key.id.clone();
            let value = key.value.clone();
            let none = label("未设置", "Unassigned");
            let control = Button::new(SharedString::from(format!("edit-{id}")))
                .small()
                .rounded(px(8.))
                .w(px(125.))
                .accessibility_label(key.title.clone())
                .label(if key.value.is_empty() {
                    none.to_owned()
                } else {
                    value.clone()
                })
                .dropdown_caret(true)
                .dropdown_menu(move |mut m, _, _| {
                    let clear = id.clone();
                    m = m
                        .item(
                            PopupMenuItem::new(none)
                                .checked(value.is_empty())
                                .on_click(move |_, _, _| send("edit", &clear, "")),
                        )
                        .separator();
                    for text in tools::edit_keys(&id) {
                        let id = id.clone();
                        m = m.item(
                            PopupMenuItem::new(text.clone())
                                .checked(value == text)
                                .on_click(move |_, _, _| send("edit", &id, &text)),
                        );
                    }
                    m
                });
            let detail = match key.id.as_str() {
                tools::TOGGLE_LOUPE => label(
                    "截图时默认显示指针下的像素和色值。",
                    "Shows the pixels and color under the pointer by default during capture.",
                ),
                tools::CYCLE_COLOR_FORMAT => label(
                    "适用于截图时的跟随放大镜和取色工具。",
                    "Applies to the cursor magnifier and color picker during capture.",
                ),
                _ => "",
            };
            edit = edit
                .child(row(key.title.clone(), detail, control, cx))
                .child(divider(cx));
        }
        edit=edit.child(line().py(px(10.)).child(small(label("框选前可切换窗口吸附与整屏选择，或恢复上次选区。框选后，按方向键每次移动选区一个像素。",
            "Before selecting, switch between a window and an entire display or recall the previous region. Arrow keys move the selection one pixel at a time."),cx))
            .child(action("restoreEdit",label("恢复默认","Restore Defaults"))));
        body.child(section(label("全局快捷键", "Global Shortcuts"), globals))
            .child(cycle)
            .child(section(label("贴窗", "Pins"), pins))
            .child(section(
                label("截图与贴图标注", "Capture & Pin Markup"),
                edit,
            ))
            .when(!data.actions.is_empty(), |v| {
                v.child(section(
                    label("后续操作", "Follow-up Actions"),
                    self.bindings(group(cx), &data.actions, cx),
                ))
            })
    }
}
