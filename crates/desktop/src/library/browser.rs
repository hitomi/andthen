use super::*;
use gpui_component::{ElementExt, menu::ShowContextMenu, native_menu::NativeMenu};

#[derive(Clone, Copy, PartialEq)]
enum CardOption {
    Item(&'static str, &'static str, &'static str),
    Separator,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = andthen, no_json, no_register)]
pub(super) struct CardAction {
    owner: routes::Binding,
    section: String,
    id: String,
    version: i64,
    option: CardOption,
}

impl Row {
    fn icon(&self) -> IconName {
        match self.kind.as_str() {
            "recording" => IconName::Video,
            "draft" | "conversation" => IconName::MessagesSquare,
            "note" => IconName::NotebookPen,
            _ if self.picture => IconName::Images,
            _ if self.files => IconName::Files,
            _ => IconName::Clipboard,
        }
    }
    fn title(&self) -> String {
        if self.title.is_empty() {
            label("未命名", "Untitled").to_owned()
        } else {
            self.title.clone()
        }
    }

    fn excerpt(&self) -> String {
        if self.kind != "note" {
            return self.title();
        }
        self.title
            .lines()
            .take(6)
            .map(|line| {
                if let Some(text) = line.strip_prefix("- [ ] ") {
                    format!("☐  {text}")
                } else if let Some(text) = line
                    .strip_prefix("- [x] ")
                    .or_else(|| line.strip_prefix("- [X] "))
                {
                    format!("☑  {text}")
                } else {
                    line.strip_prefix("# ").unwrap_or(line).to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    // The toolbar dropdown and the system context menu offer the same commands.
    fn options(&self) -> Vec<CardOption> {
        use CardOption::{Item, Separator};
        if self.kind == "draft" {
            return vec![Item(label("丢弃草稿", "Discard draft"), "delete", "")];
        }
        let mut menu = Vec::new();
        if self.kind == "recording" {
            menu.push(Item(label("播放", "Play"), "player.play", ""));
            menu.push(Item(label("贴屏", "Pin"), "pin", ""));
        } else {
            if self.kind != "conversation" {
                if !self.offline {
                    menu.push(Item(label("复制", "Copy"), "copy", ""));
                    if !self.files {
                        menu.push(Item(label("贴屏", "Pin"), "pin", ""));
                    }
                }
                if self.files {
                    menu.push(Item(label("复制路径", "Copy paths"), "paths", ""));
                } else if self.picture {
                    if !self.offline {
                        menu.push(Item(label("编辑标注", "Edit image"), "edit", ""));
                        menu.push(Item(label("取色", "Sample color"), "sample", ""));
                        menu.push(Item(label("导出 PNG…", "Export PNG…"), "export", ""));
                        menu.push(Item(label("重新识别文字", "Run OCR again"), "ocr", "force"));
                        menu.push(Item(label("识别二维码", "Read QR code"), "qr", ""));
                    }
                    menu.push(Item(label("AI 模板", "AI template"), "ai", ""));
                } else {
                    menu.push(Item(
                        label("复制纯文本", "Copy plain text"),
                        "copy",
                        "plain",
                    ));
                    menu.push(Item(label("生成二维码", "Create QR code"), "qr", ""));
                    menu.push(Item(label("AI 模板", "AI template"), "ai", ""));
                    menu.push(Item(label("本地脚本", "Local script"), "script", ""));
                    if self.kind != "note" {
                        menu.push(Item(label("保存为笔记", "Save as note"), "asNote", ""));
                    }
                }
                if self.kind == "clipboard" {
                    menu.push(Item(
                        label("在剪贴板历史中显示", "Show in history"),
                        "history",
                        "",
                    ));
                }
            }
            menu.push(Item(
                if self.favorite {
                    label("取消收藏", "Remove favorite")
                } else {
                    label("收藏", "Favorite")
                },
                "star",
                "",
            ));
        }
        #[cfg(windows)]
        if self.video {
            menu.push(Item(
                label("在资源管理器中显示", "Show in Explorer"),
                "revealMovie",
                "",
            ));
        }
        menu.push(Separator);
        menu.push(Item(label("显示详情", "Show info"), "info", ""));
        menu.push(Item(label("删除…", "Delete…"), "delete", ""));
        menu
    }

    fn dropdown(&self, mut menu: PopupMenu) -> PopupMenu {
        for option in self.options() {
            menu = match option {
                CardOption::Separator => menu.separator(),
                CardOption::Item(title, op, value) => {
                    menu.item(menu_item(title, op, &self.id, value))
                }
            };
        }
        menu
    }

    fn context_menu(&self, section: &str, position: Point<Pixels>, w: &mut Window, cx: &mut App) {
        let Some(owner) = routes::Binding::active() else {
            return;
        };
        let mut menu = NativeMenu::new();
        for option in self.options() {
            menu = match option {
                CardOption::Separator => menu.separator(),
                CardOption::Item(title, ..) => menu.menu(
                    title,
                    Box::new(CardAction {
                        owner,
                        section: section.to_owned(),
                        id: self.id.clone(),
                        version: self.version,
                        option,
                    }),
                ),
            };
        }
        menu.show(position, w, cx);
    }

    fn accepts(&self, id: &str, version: i64, option: CardOption) -> bool {
        self.id == id && self.version == version && self.options().contains(&option)
    }
}

fn match_label(hit: &andthen_application::pages::Hit) -> String {
    let field = match hit.field.as_deref() {
        Some("title") => label("标题", "Title"),
        Some("text") => label("正文", "Text"),
        Some("source") => label("来源应用", "Source app"),
        Some("url") => label("网址", "URL"),
        Some("ocr") => label("识别文字", "OCR"),
        Some("comment") => label("备注", "Comment"),
        Some("filePaths") => label("文件路径", "File path"),
        Some("tags") => label("标签", "Tag"),
        Some("searchTerms") => label("关键词", "Keyword"),
        Some("prompt") => label("提问", "Question"),
        Some("answer") => label("回答", "Answer"),
        Some("failure") => label("错误信息", "Error"),
        Some("model") => label("模型", "Model"),
        Some("status") => label("状态", "Status"),
        _ => label("命中", "Match"),
    };
    let mut name = field.to_owned();
    if let Some(range) = &hit.range {
        name.push_str(&format!(" · {}–{}", range.start, range.end));
    }
    name
}

impl Library {
    #[cfg(all(feature = "operation-probe", target_os = "macos"))]
    pub(crate) fn probe_search(&self) -> Entity<InputState> {
        self.search.clone()
    }

    fn match_page(&self, backwards: bool, cx: &mut Context<Self>) {
        use andthen_application::workspace::DesktopWorkspace;
        let Some(library) = DesktopWorkspace::library() else {
            return;
        };
        let owner = self.data.focus.clone();
        cx.spawn(async move |this, cx| {
            if !library.read_matches(&owner, backwards).await
                || !DesktopWorkspace::library().is_some_and(|l| std::rc::Rc::ptr_eq(&library, &l))
            {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                if view.data.focus == owner {
                    view.data.hits =
                        andthen_application::pages::delivery::ActiveSource::matches(&library);
                    view.data.match_status = library.match_status();
                    view.data.navigation_matches = library.navigation_matches();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn active(&self) -> Option<&Row> {
        self.rows.iter().find(|r| r.id == self.data.focus)
    }

    pub(super) fn card_action(
        &mut self,
        action: &CardAction,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        // Native menu tracking outlives the click. The library or the record may have changed.
        if action.owner.current()
            && self.data.section == action.section
            && self.processing.is_none()
            && self.data.sheet.id.is_empty()
            && let CardOption::Item(_, op, value) = action.option
            && self
                .active()
                .is_some_and(|row| row.accepts(&action.id, action.version, action.option))
        {
            send(op, &action.id, value);
        }
    }

    pub(super) fn keyboard_menu(
        &mut self,
        _: &ShowContextMenu,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.browsing.is_focused(w)
            && self.processing.is_none()
            && self.data.sheet.id.is_empty()
            && let Some(row) = self.active()
        {
            row.context_menu(&self.data.section, self.scroll.bounds().center(), w, cx);
        } else {
            cx.propagate();
        }
    }

    pub(super) fn keyboard(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.processing.is_some() {
            return;
        }
        if !self.data.sheet.id.is_empty() {
            self.sheet
                .update(cx, |sheet, cx| sheet.keyboard(event, w, cx));
            return;
        }
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        if mods.secondary(cx) && key == "w" {
            if crate::shell::allow_close(w, cx) {
                w.remove_window();
            }
            cx.stop_propagation();
            return;
        }
        if self.data.inspector.visible
            || self.data.filters.visible
            || self.data.preview.visible
            || self.data.player.visible && self.gallery()
        {
            return;
        }
        if self.data.section == "followUps" {
            if self
                .actions
                .update(cx, |view, cx| view.keyboard(event, w, cx))
            {
                cx.stop_propagation()
            }
            return;
        }
        if self.data.section == "storage" {
            return;
        }
        if mods.secondary(cx) && key == "f" {
            w.focus(&self.search.focus_handle(cx), cx);
            cx.stop_propagation();
            return;
        }
        if self.search.focus_handle(cx).is_focused(w)
            && key == "escape"
            && !self.search.read(cx).is_composing()
        {
            if self.search.read(cx).value().is_empty() {
                w.focus(&self.browsing, cx)
            } else {
                self.search
                    .update(cx, |input, cx| input.set_value("", w, cx));
                send("search", &self.data.section, "")
            }
            cx.stop_propagation();
            return;
        }
        if self.data.section == "notes" && mods.secondary(cx) && key == "s" {
            send("saveNote", &self.data.focus, "");
            cx.stop_propagation();
            return;
        }
        if !self.browsing.is_focused(w) {
            return;
        }
        let id = &self.data.focus;
        match key {
            "escape" => send("select", "", ""),
            "space" | "enter" if self.active().is_some_and(|row| row.video) => send(
                if self.data.player.visible {
                    "player.toggle"
                } else {
                    "player.play"
                },
                id,
                "",
            ),
            "space" | "enter" if !id.is_empty() => send("open", id, ""),
            "backspace" | "delete" if mods.secondary(cx) => send("delete", id, ""),
            #[cfg(windows)]
            "delete" if !mods.modified() => send("delete", id, ""),
            "c" if mods.secondary(cx)
                && self.active().is_some_and(|r| {
                    !matches!(r.kind.as_str(), "recording" | "conversation" | "draft")
                }) =>
            {
                send("copy", id, "")
            }
            "left" | "right" | "up" | "down" if !self.rows.is_empty() && !mods.secondary(cx) => {
                let current = self.rows.iter().position(|r| r.id == *id);
                let next = if let Some(i) = current {
                    if matches!(key, "up" | "down") && self.columns > 1 {
                        let groups = self.groups();
                        let (group, offset) = groups
                            .iter()
                            .enumerate()
                            .find_map(|(g, v)| v.iter().position(|&k| k == i).map(|x| (g, x)))
                            .unwrap();
                        let adjacent = if key == "up" {
                            group.saturating_sub(1)
                        } else {
                            (group + 1).min(groups.len() - 1)
                        };
                        let step = andthen_core::browse::andthen_grid_step(
                            offset,
                            groups[group].len(),
                            if group == adjacent {
                                0
                            } else {
                                groups[adjacent].len()
                            },
                            self.columns,
                            self.preferred_column.unwrap_or(0),
                            self.preferred_column.is_some(),
                            key == "down",
                        );
                        self.preferred_column = Some(step.column);
                        groups[if step.crossed { adjacent } else { group }][step.offset]
                    } else {
                        self.preferred_column = None;
                        if matches!(key, "up" | "left") {
                            i.saturating_sub(1)
                        } else {
                            (i + 1).min(self.rows.len() - 1)
                        }
                    }
                } else {
                    0
                };
                let next = &self.rows[next].id;
                if id != next {
                    send("select", next, if mods.shift { "s" } else { "" });
                }
            }
            _ => return,
        }
        cx.stop_propagation()
    }

    fn groups(&self) -> Vec<Vec<usize>> {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        let mut index = HashMap::new();
        for (i, row) in self.rows.iter().enumerate() {
            let k = if self.gallery() { row.day.as_str() } else { "" };
            let g = *index.entry(k).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[g].push(i);
        }
        groups
    }

    fn empty(&self, cx: &App) -> Div {
        let filtered = self.data.restricted || !self.data.query.is_empty();
        let (icon, title, action, op) = if filtered {
            (
                IconName::Search,
                label("没有匹配的内容", "No results"),
                label("清除筛选", "Clear filters"),
                "reset",
            )
        } else {
            match self.data.section.as_str() {
                "favorites" => (
                    IconName::Star,
                    label("还没有收藏", "No favorites yet"),
                    "",
                    "",
                ),
                "notes" => (
                    IconName::NotebookPen,
                    label("记下一个想法", "Capture a thought"),
                    label("新建笔记", "New note"),
                    "note",
                ),
                "clipboard" => {
                    let (action, op) = if self.data.paste_denied {
                        (label("检查访问权限", "Check permissions"), "pasteAccess")
                    } else if self.data.history_paused {
                        (label("打开通用设置", "Open General Settings"), "general")
                    } else {
                        ("", "")
                    };
                    (
                        IconName::Clipboard,
                        label("还没有剪贴板记录", "No clipboard history"),
                        action,
                        op,
                    )
                }
                "conversations" => (
                    IconName::MessagesSquare,
                    label("开始一段对话", "Start a conversation"),
                    label("新建对话", "New chat"),
                    "chat",
                ),
                "recordings" => (
                    IconName::Video,
                    label("还没有录屏", "No recordings"),
                    label("开始录屏", "Record screen"),
                    "record",
                ),
                _ => (
                    IconName::Images,
                    label("还没有内容", "No items yet"),
                    label("截图", "Screenshot"),
                    "capture",
                ),
            }
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .gap(px(15.))
            .child(
                Icon::new(icon)
                    .size(px(36.))
                    .text_color(cx.theme().muted_foreground.opacity(0.6)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(title),
            )
            .when(!filtered && self.data.section == "clipboard", |d| {
                let hint = if self.data.paste_denied {
                    label(
                        "请先允许 AndThen 读取剪贴板。",
                        "Allow AndThen to read the clipboard first.",
                    )
                } else if self.data.history_paused {
                    label(
                        "在「设置 → 通用」开启自动记录后，复制的内容会保存在这里。",
                        "Turn on clipboard history in Settings → General to see copied items here.",
                    )
                } else {
                    label(
                        "自动记录已开启。试着复制一段文字或一张图片。",
                        "History is on. Try copying text or an image.",
                    )
                };
                d.child(
                    div()
                        .max_w(px(360.))
                        .text_center()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .when(!op.is_empty(), |d| {
                        d.child(
                            Button::new("empty")
                                .small()
                                .label(action)
                                .on_click(move |_, _, _| send(op, "", "")),
                        )
                    })
                    .when(op == "capture", |d| {
                        d.child(
                            Button::new("import-file")
                                .small()
                                .label(label("导入图片…", "Import images…"))
                                .on_click(|_, _, _| send("import", "", "")),
                        )
                    }),
            )
    }

    fn tile(&self, i: usize, grid: bool, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.rows[i];
        let selected = self.data.chosen.contains(&item.id);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let tint = theme.primary;
        let hover = theme.foreground.opacity(0.05);
        let edge = style::edge(cx);
        let id = item.id.clone();
        let right = id.clone();
        let mut card = div()
            .id(SharedString::from(id.clone()))
            .aria_label(item.title())
            .relative()
            .flex()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .rounded(px(if grid { 13. } else { 8. }))
            .border_1()
            .border_color(if selected {
                tint
            } else if grid {
                edge
            } else {
                transparent_black()
            })
            .when(grid, |d| {
                let mut shadows = style::lift(cx, selected);
                if selected {
                    shadows.push(BoxShadow::new(px(0.), px(0.), tint).spread_radius(px(1.)));
                }
                d.bg(style::paper(cx)).shadow(shadows)
            })
            .when(!grid && selected, |d| {
                d.bg(tint.opacity(0.10)).border_color(transparent_black())
            })
            .when(!selected && !grid, |d| d.hover(move |h| h.bg(hover)))
            .when(!selected && grid, |d| {
                d.hover(move |h| h.border_color(tint.opacity(0.35)))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, w, cx| {
                    if let Some(row) = this.rows.iter().find(|row| row.id == right) {
                        w.focus(&this.browsing, cx);
                        if this.data.focus != right {
                            send("select", &right, "");
                        }
                        row.context_menu(&this.data.section, e.position, w, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                w.focus(&this.browsing, cx);
                this.narrow_list = false;
                this.preferred_column = None;
                cx.notify();
                let mods = e.modifiers();
                if e.click_count() == 2 {
                    send("open", &id, "");
                } else {
                    let mode = match (mods.secondary(cx), mods.shift) {
                        (true, true) => "cs",
                        (true, false) => "c",
                        (_, true) => "s",
                        _ => "",
                    };
                    send("select", &id, mode);
                }
            }));
        let mut picture = div()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when(grid, |d| d.w_full().h(px(130.)))
            .when(!grid, |d| {
                d.flex_shrink_0()
                    .size(px(38.))
                    .rounded(px(7.))
                    .bg(theme.muted.opacity(0.68))
            });
        picture = if let Some(thumb) = self.images.get(&item.id) {
            picture.bg(theme.foreground.opacity(0.04)).child(
                img(thumb.image.clone())
                    .object_fit(ObjectFit::Contain)
                    .size_full(),
            )
        } else if grid && !item.title.is_empty() {
            picture.child(
                div()
                    .size_full()
                    .p(px(13.))
                    .overflow_hidden()
                    .line_height(px(19.))
                    .child(item.excerpt()),
            )
        } else {
            picture.child(Icon::new(item.icon()).size(px(18.)).text_color(muted))
        };
        #[cfg(feature = "operation-probe")]
        let picture = crate::operations::probe::measure(picture, 0, format!("library-card-{i}"));
        let info = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(11.))
            .text_color(muted)
            .when(grid && !item.favorite, |d| {
                d.child(
                    Icon::new(item.icon())
                        .size(px(13.))
                        .text_color(if selected { tint } else { muted }),
                )
            })
            .when(item.favorite, |d| {
                d.child(
                    Icon::new(IconName::Star)
                        .size(px(12.))
                        .text_color(rgb(0xe7a21a)),
                )
            })
            .when(item.offline, |d| d.child(label("离线", "Offline")))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(if item.subtitle.is_empty() {
                        item.day.clone()
                    } else {
                        item.subtitle.clone()
                    }),
            )
            .child(item.time.clone());
        if grid {
            card = card.flex_col().child(picture).child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .bg(if selected {
                        tint.opacity(0.10)
                    } else {
                        theme.foreground.opacity(0.022)
                    })
                    .child(info),
            );
        } else {
            card = card
                .h(px(60.))
                .items_center()
                .px(px(10.))
                .gap(px(10.))
                .child(picture)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(item.excerpt().replace(['\r', '\n'], " ")),
                        )
                        .child(info),
                );
        }
        card.into_any_element()
    }

    fn selected_tools(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let mut bar = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .py(px(7.))
            .px(px(8.))
            .bg(style::paper(cx))
            .rounded(px(21.))
            .border_1()
            .border_color(style::edge(cx))
            .shadow(style::lift(cx, true))
            .occlude();
        let count = self.data.chosen.len();
        let id = &self.data.focus;
        if count > 1 {
            return bar
                .child(div().text_size(px(12.)).px(px(8.)).child(format!(
                    "{} {}",
                    count,
                    label("项", "selected")
                )))
                .child(
                    tool(
                        "batch",
                        IconName::Layers,
                        label("批量操作", "Batch actions"),
                    )
                    .dropdown_menu(|menu, _, _| {
                        menu.item(menu_item(label("添加标签", "Add tags"), "batch", "", "tag"))
                            .item(menu_item(
                                label("导出图片", "Export images"),
                                "batch",
                                "",
                                "export",
                            ))
                            .item(menu_item(
                                label("合并文本", "Merge text"),
                                "batch",
                                "",
                                "merge",
                            ))
                            .item(menu_item(
                                label("多图发送", "Ask with images"),
                                "batch",
                                "",
                                "ai",
                            ))
                    }),
                )
                .child(command(
                    "delete",
                    IconName::Trash,
                    label("删除所选项", "Delete selected"),
                    id,
                ))
                .child(command(
                    "select",
                    IconName::X,
                    label("取消选择", "Deselect"),
                    "",
                ));
        }
        let Some(item) = self.active() else {
            return div();
        };
        if item.video {
            bar = bar.child(command(
                "player.play",
                IconName::Play,
                label("快速播放", "Quick play"),
                id,
            ));
        }
        if item.kind == "conversation" {
            bar = bar.child(command(
                "open",
                IconName::MessagesSquare,
                label("打开对话", "Open chat"),
                id,
            ));
        }
        if item.kind != "draft" {
            if let Some(input) = self.data.input.clone() {
                bar = bar.child(
                    div()
                        .child(self.process_button(input, cx))
                        .keep_text_selection("process-note-selection"),
                );
                #[cfg(feature = "operation-probe")]
                {
                    bar = crate::operations::probe::measure(bar, 0, "process");
                }
            }
            if self.data.searchable {
                if self.data.match_status.is_some_and(|(prev, _)| prev) {
                    bar = bar.child(
                        Button::new("previous-matches")
                            .small()
                            .label(label("上页命中", "Previous matches"))
                            .on_click(cx.listener(|view, _, _, cx| view.match_page(true, cx))),
                    );
                }
                if self.data.match_status.is_none_or(|(_, more)| more) {
                    let name = if self.data.match_status.is_none() {
                        label("展开命中", "Show matches")
                    } else {
                        label("下页命中", "Next matches")
                    };
                    let next = Button::new("next-matches")
                        .small()
                        .label(name)
                        .on_click(cx.listener(|view, _, _, cx| view.match_page(false, cx)));
                    #[cfg(feature = "operation-probe")]
                    let next =
                        crate::operations::probe::measure(div().child(next), 0, "next-matches");
                    bar = bar.child(next);
                }
            }
            if !self.data.hits.is_empty() || !self.data.navigation_matches.is_empty() {
                let mut hits = div()
                    .id("retained-matches")
                    .flex()
                    .gap_1()
                    .max_w(px(220.))
                    .overflow_x_scroll();
                for (index, hit) in self.data.navigation_matches.iter().cloned().enumerate() {
                    let Some(turn) = hit.turn else { continue };
                    let title = format!(
                        "{} · {} · {}",
                        label("定位轮次", "Go to turn"),
                        match_label(&hit),
                        &turn.simple().to_string()[..8]
                    );
                    let target = Button::new(("navigate-hit", index))
                        .small()
                        .label(title)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(library) =
                                andthen_application::workspace::DesktopWorkspace::library()
                                && library.choose_navigation(&hit)
                            {
                                if library.section() == "conversations" {
                                    view.chat.update(cx, |chat, cx| chat.reveal_match(cx));
                                } else {
                                    send("open", &hit.owner.to_string().to_ascii_uppercase(), "")
                                }
                            }
                        }));
                    #[cfg(feature = "operation-probe")]
                    let target = crate::operations::probe::measure(
                        div().child(target),
                        0,
                        format!("navigate-hit-{index}"),
                    );
                    hits = hits.child(target);
                }
                for (index, source) in self.data.hits.iter().cloned().enumerate() {
                    let Some(hit) = source.hit() else { continue };
                    let Some(reference) = hit.reference() else {
                        continue;
                    };
                    let Some(version) = reference.version() else {
                        continue;
                    };
                    let mut name = format!("{} · v{version}", match_label(hit));
                    if let Some(event) = hit.event() {
                        name.push_str(&format!(
                            " · {} #{}",
                            event.simple().to_string().get(..8).unwrap_or(""),
                            hit.member.unwrap_or_default() + 1
                        ));
                    }
                    if let Some(turn) = hit.turn {
                        name.push_str(&format!(
                            " · {}",
                            turn.simple().to_string().get(..8).unwrap_or("")
                        ));
                    }
                    let button = Button::new(("match-version", index))
                        .small()
                        .label(name)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_processing(Some(source.clone()), window, cx)
                        }));
                    let target = div().child(button);
                    #[cfg(feature = "operation-probe")]
                    let target =
                        crate::operations::probe::measure(target, 0, format!("hit-{}", index + 1));
                    hits = hits.child(target);
                }
                bar = bar.child(hits);
            }
        }
        if !matches!(item.kind.as_str(), "draft" | "conversation" | "recording") {
            if !item.files && !item.picture {
                bar = bar.child(strip::render(
                    &self.data.strip,
                    cx,
                    (width - 344.).clamp(40., 240.),
                ));
            }
            if !item.offline {
                bar = bar.child(command("copy", IconName::Copy, label("复制", "Copy"), id));
                if !item.files || item.video {
                    bar = bar.child(command("pin", IconName::Pin, label("贴屏", "Pin"), id));
                }
                if item.picture {
                    bar = bar
                        .child(command(
                            "edit",
                            IconName::PencilLine,
                            label("编辑标注", "Edit image"),
                            id,
                        ))
                        .when(width > 425., |d| {
                            d.child(command(
                                "sample",
                                IconName::Pipette,
                                label("取色", "Sample color"),
                                id,
                            ))
                        })
                        .child(command(
                            "ocr",
                            IconName::ScanText,
                            label("识别文字", "Extract text"),
                            id,
                        ));
                }
                if !item.files && (width > 340. || !item.picture) {
                    let (icon, title) = if item.picture {
                        (IconName::ScanQrCode, label("识别二维码", "Read QR code"))
                    } else {
                        (IconName::QrCode, label("生成二维码", "Create QR code"))
                    };
                    bar = bar.child(command("qr", icon, title, id).when(
                        self.data.detail.as_ref().is_some_and(|d| d.qr),
                        |b| {
                            b.bg(cx.theme().primary.opacity(0.14))
                                .text_color(cx.theme().primary)
                        },
                    ));
                }
            }
            if item.picture {
                bar = bar.child(command(
                    "ai",
                    IconName::Sparkles,
                    label("AI 模板", "AI template"),
                    id,
                ));
            }
            if item.kind == "note" && self.gallery() {
                bar = bar.child(command(
                    "open",
                    IconName::SquarePen,
                    label("编辑笔记", "Edit note"),
                    id,
                ));
            }
        } else {
            bar = bar.child(command("pin", IconName::Pin, label("贴屏", "Pin"), id));
        }
        if item.kind != "recording" && (width > 375. || !item.picture) {
            bar = bar.child(
                command(
                    "star",
                    IconName::Star,
                    if item.favorite {
                        label("取消收藏", "Remove favorite")
                    } else {
                        label("收藏", "Favorite")
                    },
                    id,
                )
                .when(item.favorite, |b| b.text_color(rgb(0xd48b14))),
            );
        }
        let entity = cx.weak_entity();
        let expected = id.clone();
        bar.child(
            tool(
                "options",
                IconName::Ellipsis,
                label("更多操作", "More actions"),
            )
            .dropdown_menu(move |menu, _, cx| {
                if let Some(lib) = entity.upgrade()
                    && let Some(item) = lib.read(cx).active()
                    && item.id == expected
                {
                    item.dropdown(menu)
                } else {
                    menu
                }
            }),
        )
    }

    fn records(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        let grid = self.gallery() && !self.data.compact;
        self.columns = if grid {
            andthen_core::browse::andthen_grid_columns((width - 36.) as f64, 187., 12.)
        } else {
            1
        };
        let mut content = div()
            .id("records")
            .flex_1()
            .min_h_0()
            .p(px(if grid { 16. } else { 9. }))
            .flex()
            .flex_col()
            .gap(px(if grid { 12. } else { 3. }))
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        if self.gallery() {
            content = content.pb(px(78.));
        }
        if self.data.newer {
            content = content.child(
                Button::new("newer")
                    .ghost()
                    .small()
                    .label(label("加载较新的记录", "Load newer"))
                    .on_click(|_, _, _| send("newer", "", "")),
            );
        }
        let mut line = usize::from(self.data.newer);
        for group in self.groups() {
            if self.gallery() {
                content = content.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .h(px(24.))
                        .px(px(3.))
                        .text_color(cx.theme().muted_foreground)
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(self.rows[group[0]].day.clone())
                        .child(div().flex_1().h(px(1.)).bg(cx.theme().border.opacity(0.6))),
                );
                line += 1;
            }
            for chunk in group.chunks(self.columns) {
                let mut row = div().flex().flex_shrink_0().w_full().gap(px(12.));
                for &i in chunk {
                    if self.reveal && self.rows[i].id == self.data.focus {
                        self.scroll.scroll_to_item(line);
                        self.reveal = false;
                    }
                    row = row.child(self.tile(i, grid, cx));
                }
                for _ in chunk.len()..self.columns {
                    row = row.child(div().flex_1().min_w_0());
                }
                content = content.child(row);
                line += 1;
            }
        }
        if self.data.more {
            content = content.child(
                Button::new("older")
                    .ghost()
                    .small()
                    .label(label("加载更早的记录", "Load earlier"))
                    .disabled(self.data.loading)
                    .on_click(|_, _, _| send("more", "", "")),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(content.vertical_scrollbar(&self.scroll))
    }

    fn note_view(&self, detail: &Detail, cx: &mut Context<Self>) -> Div {
        let id = detail.id.clone();
        let mut view = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.));
        view = view.child(
            div()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            self.active()
                                .map(|r| format!("{}   {}", r.day, r.time))
                                .unwrap_or_default(),
                        ),
                )
                .child(
                    tool(
                        "markdown",
                        if self.note_preview.is_some() {
                            IconName::SquarePen
                        } else {
                            IconName::BookOpenText
                        },
                        if self.note_preview.is_some() {
                            label("编辑", "Edit")
                        } else {
                            label("预览 Markdown", "Preview Markdown")
                        },
                    )
                    .on_click(cx.listener(|this, _, w, cx| {
                        if this.note.read(cx).is_composing() {
                            return;
                        }
                        if this.note_preview.take().is_none() {
                            this.note_preview = this
                                .data
                                .detail
                                .as_ref()
                                .map(|detail| chat::reply_state(&detail.text, cx));
                            w.focus(&this.browsing, cx)
                        } else {
                            w.focus(&this.note.focus_handle(cx), cx)
                        }
                        cx.notify();
                    })),
                )
                .child(command(
                    "saveNote",
                    IconName::Save,
                    label("保存", "Save"),
                    &id,
                )),
        );

        if let Some(preview) = &self.note_preview {
            let source = detail.text.clone();
            let version = detail.version;
            let text = chat::reply_view(preview).on_task_toggle(move |event, _, _| {
                let range = event.marker_range();
                if matches!(source.get(range.clone()), Some("[ ]" | "[x]" | "[X]")) {
                    let mut next = source.to_string();
                    next.replace_range(range, if event.checked() { "[x]" } else { "[ ]" });
                    edit_note(&id, version, source.clone(), next.into());
                }
            });
            view.child(
                div()
                    .id("markdown-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(text),
            )
        } else {
            view.child(
                div().flex_1().min_h_0().child(
                    Textarea::new(&self.note)
                        .aria_label(label("笔记", "Note"))
                        .appearance(false)
                        .bordered(false)
                        .h(relative(1.))
                        .w_full(),
                ),
            )
        }
    }

    fn detail_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(detail) = &self.data.detail else {
            return div()
                .flex_1()
                .flex()
                .justify_center()
                .items_center()
                .text_color(cx.theme().muted_foreground)
                .child(label("选择一条记录", "Select an item"));
        };
        if self.data.section == "notes" {
            return self.note_view(detail, cx);
        }
        let id = detail.id.clone();
        if self.reading_visible() {
            return div().flex_1().min_h_0().p(px(16.)).child(
                Textarea::new(&self.reading)
                    .aria_label(label("剪贴板内容", "Clipboard content"))
                    .readonly(true)
                    .appearance(false)
                    .bordered(false)
                    .h(relative(1.))
                    .w_full(),
            );
        }
        let mut body = div()
            .id("active-content")
            .flex_1()
            .min_h_0()
            .p(px(20.))
            .overflow_y_scroll()
            .text_size(px(14.))
            .line_height(px(22.));
        if let Some(thumb) = self.images.get(&id) {
            let open = id.clone();
            body = body.child(
                div()
                    .id("picture")
                    .h(px(245.))
                    .w_full()
                    .mb(px(12.))
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .overflow_hidden()
                    .cursor_pointer()
                    .child(
                        img(thumb.image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .on_click(move |_, _, _| send("open", &open, "")),
            );
        }
        if !detail.text.is_empty() {
            body = body.child(div().min_w_0().child(detail.text.clone()));
        }
        for (name, value) in [
            (label("识别文字", "Recognized text"), &detail.ocr),
            (label("标签", "Tags"), &detail.tags),
            (label("备注", "Comment"), &detail.comment),
        ] {
            if !value.is_empty() {
                body = body
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .text_size(px(12.))
                            .mt(px(16.))
                            .child(name),
                    )
                    .child(value.clone());
            }
        }
        div().flex_1().min_h_0().flex().flex_col().child(body)
    }

    pub(super) fn browser(&mut self, width: f32, _w: &mut Window, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden();
        if self.rows.is_empty() {
            return if self.data.loading {
                body.justify_center().items_center().child(Spinner::new())
            } else {
                body.child(self.empty(cx))
            };
        }
        let gallery = self.gallery();
        let list_w = (width * 0.31).round().clamp(194., 316.);
        let list_only =
            !gallery && width < 620. && (self.narrow_list || self.data.focus.is_empty());
        if !gallery && ((!self.list_hidden && width >= 620.) || list_only) {
            let width = if list_only { width } else { list_w };
            body = body.child(div().h_full().w(px(width)).child(self.records(width, cx)));
            if list_only {
                return body;
            }
        }
        let mut main = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!gallery, |d| {
                d.mr(px(12.))
                    .my(px(6.))
                    .mb(px(12.))
                    .ml(px(6.))
                    .rounded(px(14.))
                    .bg(style::paper(cx))
                    .border_1()
                    .border_color(style::edge(cx))
                    .shadow(style::lift(cx, false))
                    .overflow_hidden()
            });
        let available = if gallery || self.list_hidden || width < 620. {
            width
        } else {
            width - list_w
        };
        let multiple = self.data.chosen.len() > 1;
        if gallery {
            main = main.child(self.records(width, cx));
        } else if multiple {
            main = main.child(
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(label("选择要进行的批量操作", "Choose a batch action")),
            );
        } else if self.data.section == "conversations" {
            main = main.child(self.chat.clone());
        } else if self.data.player.visible {
            main = main.child(self.player.clone());
        } else {
            main = main.child(self.detail_view(cx));
        }
        if self.data.section == "notes"
            && let Some(detail) = &self.data.detail
            && !detail.issue.is_empty()
        {
            main = main.child(
                div()
                    .absolute()
                    .bottom(px(68.))
                    .mx(px(16.))
                    .occlude()
                    .p(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .bg(style::paper(cx))
                    .shadow(style::lift(cx, true))
                    .gap(px(6.))
                    .child(detail.issue.clone())
                    .child(command(
                        "saveCopy",
                        IconName::CopyPlus,
                        label("另存为新笔记", "Save as new note"),
                        &detail.id,
                    )),
            );
        }
        if self.data.recording_warning && self.data.section == "recordings" {
            main = main.child(command(
                "warning",
                IconName::TriangleAlert,
                label("录屏提醒", "Recording warning"),
                "",
            ));
        }
        if multiple
            || self.active().is_some()
                && (gallery
                    || self.data.input.is_some()
                    || self.data.searchable
                    || (!self.data.player.visible && self.data.section != "conversations"))
        {
            main = main.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .py(px(12.))
                    .when(gallery, |d| d.absolute().bottom_0().w_full())
                    .child(self.selected_tools(available - 24., cx)),
            );
        }
        body.child(main)
    }
}

#[cfg(test)]
mod tests {
    use super::{CardOption, Row, label};

    #[test]
    fn card_menu_preserves_command_variants_and_rejects_stale_targets() {
        let mut row = Row {
            id: "first".into(),
            version: 5,
            kind: "clipboard".into(),
            ..Default::default()
        };
        let plain = CardOption::Item(label("复制纯文本", "Copy plain text"), "copy", "plain");
        let ocr = CardOption::Item(label("重新识别文字", "Run OCR again"), "ocr", "force");
        assert!(row.accepts("first", 5, plain));
        assert!(!row.accepts("other", 5, plain));
        assert!(!row.accepts("first", 4, plain));
        row.picture = true;
        assert!(!row.accepts("first", 5, plain));
        assert!(row.accepts("first", 5, ocr));
        row.offline = true;
        assert!(!row.accepts("first", 5, ocr));
        let favorite = CardOption::Item(label("收藏", "Favorite"), "star", "");
        assert!(row.accepts("first", 5, favorite));
        row.favorite = true;
        assert!(!row.accepts("first", 5, favorite));
    }

    #[test]
    fn draft_menu_only_discards_the_target_draft() {
        let draft = Row {
            kind: "draft".into(),
            ..Default::default()
        };
        assert!(matches!(
            draft.options().as_slice(),
            [CardOption::Item(_, "delete", "")]
        ));
    }
}
