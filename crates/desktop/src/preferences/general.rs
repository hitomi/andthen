use super::*;
use gpui_component::{menu::ShowContextMenu, native_menu::NativeMenu};

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = andthen, no_json, no_register)]
pub(super) struct RemoveApp {
    tab: String,
    list: String,
    id: String,
}

impl RemoveApp {
    fn current(&self, data: &Snapshot) -> bool {
        self.tab == data.tab
            && self.list == data.list
            && data.apps.iter().any(|app| app.id == self.id)
    }

    fn show(self, position: Point<Pixels>, w: &mut Window, cx: &mut App) {
        NativeMenu::new()
            .menu(label("移除", "Remove"), Box::new(self))
            .show(position, w, cx);
    }
}

fn remove(list: &str, ids: &BTreeSet<String>) {
    if !ids.is_empty()
        && let Some(profile) = machine()
        && profile.remove_applications(list, ids, crate::english())
    {
        resume_history(&profile);
    }
}

impl Preferences {
    pub(super) fn remove_app(
        &mut self,
        action: &RemoveApp,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.confirm.is_none()
            && action.current(&self.data)
            && crate::shell::settings_tab(cx, &action.tab) == Some(w.window_handle().window_id())
        {
            remove(&action.list, &BTreeSet::from([action.id.clone()]));
        }
    }

    pub(super) fn keyboard_menu(
        &mut self,
        _: &ShowContextMenu,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focus.is_focused(w)
            && self.confirm.is_none()
            && self.selected.len() == 1
            && let Some(id) = self.selected.first()
        {
            RemoveApp {
                tab: self.data.tab.clone(),
                list: self.data.list.clone(),
                id: id.clone(),
            }
            .show(w.visual_viewport_bounds().center(), w, cx);
        } else {
            cx.propagate();
        }
    }

    pub(super) fn remove_selected(&self) {
        remove(&self.data.list, &self.selected)
    }
    fn select_app(
        &mut self,
        index: usize,
        mods: Modifiers,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        w.focus(&self.focus, cx);
        let Some(entry) = self.data.apps.get(index) else {
            return;
        };
        if !mods.platform {
            self.selected.clear();
        }
        if mods.shift
            && let Some(anchor) = self
                .data
                .apps
                .iter()
                .position(|a| Some(&a.id) == self.anchor.as_ref())
        {
            self.selected.extend(
                self.data.apps[anchor.min(index)..=anchor.max(index)]
                    .iter()
                    .map(|a| a.id.clone()),
            );
        } else {
            if !self.selected.insert(entry.id.clone()) {
                self.selected.remove(&entry.id);
            }
            self.anchor = Some(entry.id.clone());
        }
        cx.notify()
    }

    fn applications(&self, cx: &Context<Self>) -> Div {
        let d = &self.data;
        let list = d.list.clone();
        let caption = match (list.as_str(), d.apps.is_empty()) {
            ("allowlist", true) => label(
                "白名单为空，不会自动显示气泡",
                "No apps allowed. The bubble won’t appear automatically.",
            ),
            ("allowlist", false) => label(
                "只在以下应用中自动显示",
                "Only show automatically in these apps",
            ),
            (_, true) => label("未排除任何应用", "No excluded apps"),
            ("history", false) => {
                label("不记录以下应用的复制内容", "Exclude copies from these apps")
            }
            _ => label("在以下应用中关闭气泡", "Hide the bubble in these apps"),
        };
        let head = line().child(small(caption, cx)).child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .when(!d.apps.is_empty(), |v| {
                    v.child(
                        icon_btn(
                            "remove",
                            IconName::Minus,
                            label("移除所选应用", "Remove selected apps"),
                        )
                        .disabled(self.selected.is_empty())
                        .on_click(cx.listener(|s, _, _, _| s.remove_selected())),
                    )
                })
                .child(
                    Button::new("add")
                        .small()
                        .rounded(px(8.))
                        .label(label("添加应用…", "Add Apps…"))
                        .icon(IconName::Plus)
                        .on_click(move |_, _, _| send("add", &list, "")),
                ),
        );
        let group = div().flex().flex_col().gap(px(7.)).py(px(10.)).child(head);
        if d.apps.is_empty() {
            return group;
        }
        let mut rows = div()
            .id("app-list")
            .flex()
            .flex_col()
            .gap(px(2.))
            .p(px(4.))
            .rounded(px(8.))
            .max_h(px(104.))
            .overflow_y_scrollbar()
            .bg(style::canvas(cx));
        let tint = cx.theme().primary.opacity(0.14);
        let hover = cx.theme().foreground.opacity(0.055);
        for (index, app) in d.apps.iter().enumerate() {
            let chosen = self.selected.contains(&app.id);
            let icon = self.apps.get(&app.id).cloned();
            let entry = div()
                .id(("app", index))
                .h(px(30.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .px(px(8.))
                .gap(px(9.))
                .rounded(px(6.))
                .when(chosen, |v| v.bg(tint))
                .when(!chosen, |v| v.hover(move |s| s.bg(hover)))
                .when(icon.is_none(), |v| {
                    v.child(Icon::new(IconName::AppWindow).size(px(17.)))
                })
                .when_some(icon, |v, i| v.child(img(i).size(px(18.))))
                .child(div().flex_1().min_w_0().truncate().child(app.name.clone()))
                .child(
                    div()
                        .min_w_0()
                        .max_w(relative(0.53))
                        .truncate()
                        .text_size(px(11.))
                        .text_color(cx.theme().muted_foreground)
                        .child(app.id.clone()),
                )
                .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                    s.select_app(index, e.modifiers(), w, cx)
                }));
            let target = RemoveApp {
                tab: d.tab.clone(),
                list: d.list.clone(),
                id: app.id.clone(),
            };
            rows = rows.child(entry.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    if target.current(&s.data) {
                        w.focus(&s.focus, cx);
                        target.clone().show(e.position, w, cx);
                        cx.stop_propagation();
                    }
                }),
            ));
        }
        group.child(rows)
    }

    pub(super) fn general(&self, body: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let d = &self.data;
        let language = label("界面语言", "Interface language");
        let lang = if d.trial {
            row(
                language,
                label(
                    "试用期间沿用当前语言。",
                    "Trial sessions keep the current language.",
                ),
                label("简体中文", "English"),
                cx,
            )
        } else {
            row(
                language,
                label(
                    "下次启动时生效，不影响识别或翻译语言。",
                    "Takes effect at launch. OCR and translation are unaffected.",
                ),
                picker(
                    "language",
                    &d.language,
                    &[
                        ("system", label("跟随系统", "System")),
                        ("zh-Hans", "简体中文"),
                        ("en", "English"),
                    ],
                ),
                cx,
            )
        };
        let history = label("自动记录剪贴板", "Save clipboard history");
        let hint = label("复制后显示快览气泡", "Show Quick Look after copying");
        let bubble = label(
            "选中文字时自动显示气泡",
            "Show a bubble when selecting text",
        );
        let fold = label("双击贴窗折叠为图标", "Double-click a pin to collapse it");
        let wheel = row(
            label("鼠标滚轮行为", "Mouse wheel"),
            label(
                "编辑和取色时暂停，文字区仍可滚动。",
                "Pauses while editing or picking colors. Text still scrolls.",
            ),
            picker(
                "pin.wheel",
                d.pin_wheel.tag(),
                &PinWheel::ALL.map(|mode| {
                    let title = match mode {
                        PinWheel::Zoom => label("缩放贴窗", "Resize pin"),
                        PinWheel::Opacity => label("调整透明度", "Adjust opacity"),
                        PinWheel::Disabled => label("不执行操作", "Do nothing"),
                    };
                    (mode.tag(), title)
                }),
            ),
            cx,
        );
        let notify = label(
            "后台录屏或 AI 回答完成时通知我",
            "Notify me when a background recording or AI reply finishes",
        );
        let mut mode = div()
            .flex()
            .items_center()
            .p(px(2.))
            .rounded(px(9.))
            .bg(style::canvas(cx));
        for (id, title) in [
            ("blocklist", label("黑名单", "Blocklist")),
            ("allowlist", label("白名单", "Allowlist")),
        ] {
            mode = mode.child(
                Button::new(id)
                    .small()
                    .ghost()
                    .rounded(px(7.))
                    .label(title)
                    .when(d.list == id, |b| {
                        b.bg(style::paper(cx))
                            .shadow_sm()
                            .text_color(cx.theme().primary)
                    })
                    .on_click(move |_, _, _| send("list", "", id)),
            );
        }
        body.child(group(cx).child(lang))
            .child(section(label("剪贴板与选文","Clipboard & Selection"),group(cx)
                .child(row(history,if d.trial {label("仅保存到临时资料库，退出前请另存重要内容。","Temporary storage only. Save important items before quitting.")}
                        else {label("普通复制会长期保存在本机。可在「隐私」中排除应用。","Keep ordinary copies on this device until deleted. Exclude apps in Privacy.")},
                    toggle("history",history,d.history),cx))
                .child(divider(cx))
                .child(row(hint,label("点按右下角的图标或缩略图打开快览。","Click the icon or thumbnail in the lower-right corner to preview."),
                    toggle("hint",hint,d.hint).disabled(!d.history),cx).pl(px(20.)).when(!d.history,|v|v.opacity(0.54)))
                .child(divider(cx)).child(row(bubble,"",toggle("bubble",bubble,d.bubble),cx))
                .child(row(label("划词气泡的应用范围","Selection bubble in apps"),"",mode,cx))
                .child(self.applications(cx))))
            .child(section(label("贴窗","Pins"),group(cx)
                .child(row(fold,label("双击图片、视频或文字贴窗的边缘可折叠，单击图标恢复。","Double-click an image, video, or the edge of a text pin. Click the icon to restore."),
                    toggle("fold",fold,d.fold),cx))
                .child(divider(cx))
                .child(wheel)))
            .child(group(cx)
                .child(row(label("后续操作","Follow-up actions"),"",action("manage",label("在资料库中管理…","Manage in Library…")),cx))
                .when(cfg!(target_os="macos"), |v| v.child(divider(cx)).child(row(notify,"",toggle("notifications",notify,d.notifications).disabled(d.requesting),cx))))
    }

    pub(super) fn privacy(&self, body: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        body.when(cfg!(target_os="macos"), |v|v.child(div().flex().flex_col().gap(px(8.)).flex_shrink_0()
            .child(line().child(title(label("按功能查看权限","Permissions by Feature"))).child(div().flex().gap(px(8.))
                .child(icon_btn("check",IconName::RefreshCw,label("重新检查","Check again")).on_click(|_,_,_|command("check")))
                .child(action("guide",label("打开权限引导…","Open Setup Guide…")))))
            .child(self.data.access.settings(cx))))
            .child(section(label("剪贴板记录","Clipboard History"),group(cx)
                .child(self.applications(cx)).child(divider(cx))
                .child(small(if cfg!(windows) {label("按程序文件名排除。使用相同文件名的应用都会被排除。","Exclusions apply to all apps with the same executable name.")} else {label("专用复制仍可临时处理输入。主动发送的 AI 请求仍会保留历史。划词气泡请在「通用」中单独设置。",
                    "Special Copy still works temporarily. Deliberate AI requests stay in history. Configure selection bubbles separately in General.")},cx).py(px(10.)))))
    }
}

#[cfg(test)]
mod tests {
    use super::{Application, RemoveApp, Snapshot};

    #[test]
    fn app_menu_removal_cannot_follow_a_changed_list_or_replacement_row() {
        let mut data = Snapshot {
            tab: "tab.general".into(),
            list: "allowlist".into(),
            apps: vec![Application {
                id: "test.app".into(),
                name: String::new(),
                icon: None,
            }],
            ..Default::default()
        };
        let action = RemoveApp {
            tab: data.tab.clone(),
            list: data.list.clone(),
            id: data.apps[0].id.clone(),
        };
        assert!(action.current(&data));
        data.list = "blocklist".into();
        assert!(!action.current(&data));
        data.list.clone_from(&action.list);
        data.tab = "tab.privacy".into();
        assert!(!action.current(&data));
        data.tab.clone_from(&action.tab);
        data.apps[0].id = "other.app".into();
        assert!(!action.current(&data));
    }
}
