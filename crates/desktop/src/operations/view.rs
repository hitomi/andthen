use super::*;
use andthen_application::{
    content::Kind, content::Representation, content::Selected, operations::Reason,
};
use andthen_core::ParameterKind;
use gpui_component::input::Textarea;
use gpui_component::{
    ActiveTheme, Disableable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .flex_shrink_0()
}

fn preview(value: &str, limit: usize) -> String {
    let Some((end, _)) = value.char_indices().nth(limit) else {
        return value.to_owned();
    };
    format!("{}…", &value[..end])
}

fn title(item: &Selected, limit: usize) -> String {
    if let Some(text) = item.text() {
        return preview(text, limit);
    }
    match item.kind() {
        Kind::Image => label("图片", "Image"),
        Kind::Files => label("文件", "Files"),
        Kind::Video => label("视频", "Video"),
        Kind::Text => label("文字", "Text"),
    }
    .to_owned()
}

fn representation(value: Representation) -> &'static str {
    match value {
        Representation::PlainText => label("纯文本", "Plain text"),
        Representation::RichText => label("富文本", "Rich text"),
        Representation::RenderedImage => label("成图", "Rendered image"),
        Representation::OriginalImage => label("原图", "Original image"),
        Representation::Video => label("视频", "Video"),
        Representation::Files => label("文件", "Files"),
        Representation::FilePaths => label("文件路径", "File paths"),
        Representation::OcrText => label("识别文字", "Recognized text"),
    }
}

fn role(value: andthen_application::content::Role) -> &'static str {
    match value {
        andthen_application::content::Role::Primary => label("主要内容", "Primary"),
        andthen_application::content::Role::Attachment => label("附件", "Attachment"),
        andthen_application::content::Role::Context => label("上下文", "Context"),
    }
}

pub(super) fn reason(reason: Reason) -> &'static str {
    use Reason::*;
    match reason {
        Disabled => label("操作未启用", "Action disabled"),
        Stale | Replaced => label(
            "内容已更新，请重新选择",
            "Content changed. Select it again.",
        ),
        InvalidDefinition => label("操作定义无效", "Invalid definition"),
        InvalidParameters => label("请检查参数", "Check parameters"),
        Quantity => label("所选数量不符", "Select a different number of items"),
        Role => label("所选角色不符", "Unsupported input role"),
        Representation | TemplateInput => label("所选内容格式不符", "Unsupported format"),
        Fragment => label("请选取完整内容", "Select the entire item"),
        ReadOnly => label("只读内容", "Read-only content"),
        Empty => label("内容为空", "Empty content"),
        TooLarge | ImageLimit => label("超出处理限制", "Input exceeds the limit"),
        UnknownSize => label("无法确定大小", "Size unavailable"),
        Offline => label("内容离线", "Offline"),
        Missing => label("找不到所选内容", "Missing content"),
        Unreadable => label("无法读取", "Unreadable"),
        ExplicitInvocation => label("需要手动发起", "Manual invocation required"),
        Library => label("资料库不可写", "Library is not writable"),
        ClipboardRead => label("无法读取剪贴板", "Cannot read clipboard"),
        ClipboardWrite => label("无法写入剪贴板", "Cannot write clipboard"),
        PasteTarget => label("未选择粘贴目标", "Choose a paste target"),
        ExportTarget => label("未选择导出位置", "Choose an export location"),
        Pin => label("贴窗不可用", "Pin unavailable"),
        Ocr => label("文字识别不可用", "Text recognition unavailable"),
        Barcode => label("条码识别不可用", "Barcode reader unavailable"),
        Video => label("视频不可用", "Video unavailable"),
        Scripts => label("脚本服务不可用", "Script worker unavailable"),
        Ai | Model => label("模型不可用", "Model unavailable"),
    }
}

impl Panel {
    fn receipts(&self, cx: &App) -> Div {
        let body = div().text_sm().text_color(cx.theme().muted_foreground);
        let Page::Content(Materials {
            watch: Some(watch), ..
        }) = &self.page
        else {
            return body;
        };
        let frame = match watch.subscription.snapshot() {
            Ok(frame) => frame,
            Err(e) => return body.child(e.message(crate::english())),
        };
        use andthen_application::workspace::tasks::Persistence;
        let status = match &frame.state {
            State::Running if frame.persistence == Persistence::Saving => {
                label("内容已就绪 · 正在保存", "Ready · Saving")
            }
            State::Running => label("正在处理", "Processing"),
            State::Delivered => label("交付完成", "Delivery finished"),
            State::HandedOff => label("已打开会话", "Conversation opened"),
            State::Complete(_) if frame.persistence == Persistence::Stored => {
                label("内容已就绪 · 已保存到资料库", "Ready · Saved to library")
            }
            State::Complete(_) => label("处理完成", "Completed"),
            State::PendingSave(_) => label(
                "临时结果可用 · 保存失败，可在待处理任务中重试",
                "Ready · Save failed. Retry from Pending actions.",
            ),
            State::CommittedUnavailable(_) => {
                label("已保存 · 内容不可用", "Saved · Content unavailable")
            }
            State::Cancelled => label("已取消", "Cancelled"),
            State::Failed(_) => label("处理失败", "Failed"),
        };
        body.child(status)
    }

    fn restrictions(&self, index: usize, item: &Selected, cx: &Context<Self>) -> impl IntoElement {
        use andthen_application::{content::Representation::*, content::Role::*};
        let mut options = vec![];
        if item.restriction().is_none() {
            for rep in [
                PlainText,
                RichText,
                RenderedImage,
                OriginalImage,
                Video,
                Files,
                FilePaths,
                OcrText,
            ] {
                if item.supports(rep) || rep == FilePaths && item.kind() == Kind::Files {
                    options.push((representation(rep), Edit::Representation(rep)));
                }
            }
        }
        if item.role_restriction().is_none() {
            options.extend([Primary, Attachment, Context].map(|r| (role(r), Edit::Role(r))));
        }
        let caption = match (item.restriction(), item.role_restriction()) {
            (Some(rep), Some(r)) => format!("{} · {}", representation(rep), role(r)),
            (Some(rep), _) => representation(rep).into(),
            (_, Some(r)) => role(r).into(),
            _ => label("限定输入", "Limit input").into(),
        };
        let revision = self.revision;
        let weak = cx.weak_entity();
        Button::new(("limit-material", index))
            .small()
            .ghost()
            .label(caption)
            .disabled(options.is_empty())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for &(caption, edit) in &options {
                    let weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(caption).on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |panel, cx| panel.edit(revision, index, edit, cx));
                    }));
                }
                menu
            })
    }

    fn actions(&self, input: &Selection, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let revision = self.revision;
        if let Page::Content(content) = &self.page
            && (!input.valid() || content.view.revision() == 0)
        {
            let mut missing = vec![];
            for (index, (id, item)) in content.view.positions().enumerate() {
                let caption = match item {
                    Some(item) => title(item, 64),
                    None => {
                        missing.push(id);
                        label("内容已失效", "Content no longer available").to_owned()
                    }
                };
                body = body.child(format!("{} · {}", index + 1, caption));
            }
            if !missing.is_empty() && missing.len() < input.items().len() {
                let control = div().child(
                    Button::new("remove-unavailable")
                        .small()
                        .label(label("移除失效项", "Remove unavailable items"))
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel.remove_unavailable(revision, &missing, cx)
                        })),
                );
                #[cfg(feature = "operation-probe")]
                let control = probe::measure(control, 0, "remove-unavailable");
                body = body.child(control)
            }
            return body;
        }
        let mut controls = row();
        if let Some(item) = input.single() {
            controls = controls.child(div().flex_1().text_sm().child(match item.retention() {
                andthen_application::content::Retention::Session => {
                    label("临时内容", "Temporary content")
                }
                andthen_application::content::Retention::Library => {
                    label("资料库内容", "Library content")
                }
            }));
            if let Some(reading) = &self.reading {
                // The default Textarea copy bypasses clipboard ownership and
                // could let the history observer persist a temporary result.
                let field = div()
                    .child(Textarea::new(reading).readonly(true).h(px(86.)).w_full())
                    .capture_action(cx.listener(
                        move |panel, _: &gpui_component::input::Copy, window, cx| {
                            cx.stop_propagation();
                            if let Some(selection) = panel.fragment(revision, cx) {
                                crate::platform::copy_selected_text(&selection, window, cx);
                            }
                        },
                    ));
                #[cfg(feature = "operation-probe")]
                let field = probe::measure(field, 0, "fragment-field");
                body = body.child(field);
                let button = div().child(
                    Button::new("fragment")
                        .small()
                        .label(label("使用选中文字", "Use selected text"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(selection) = this.fragment(revision, cx) {
                                this.chosen(selection, cx);
                            }
                        })),
                );
                #[cfg(feature = "operation-probe")]
                let button = probe::measure(button, 0, "fragment");
                controls = controls.child(button);
            } else {
                body = body.child(title(item, 100));
            }
        }
        if !self.shared
            && let Some(item) = input.single()
        {
            body = body.child(row().child(self.restrictions(0, item, cx)));
        } else {
            for (index, item) in input.items().iter().enumerate() {
                let mut line = row()
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{} · {}",
                        index + 1,
                        title(item, 64)
                    )))
                    .child(self.restrictions(index, item, cx));
                for (action, caption, visible) in [
                    (Edit::Up, label("上移", "Move up"), index > 0),
                    (Edit::Duplicate, label("重复", "Repeat"), true),
                    (
                        Edit::Remove,
                        label("移除", "Remove"),
                        input.items().len() > 1,
                    ),
                ] {
                    if !visible {
                        continue;
                    }
                    let control = div().child(
                        Button::new((caption, index))
                            .small()
                            .ghost()
                            .label(caption)
                            .on_click(
                                cx.listener(move |p, _, _, cx| p.edit(revision, index, action, cx)),
                            ),
                    );
                    #[cfg(feature = "operation-probe")]
                    let control = probe::measure(control, 0, format!("{caption}-{index}"));
                    line = line.child(control);
                }
                body = body.child(line);
            }
        }
        if !self.shared {
            let send = div().child(
                Button::new("share")
                    .small()
                    .label(label("加入结果窗", "Add to results"))
                    .on_click(cx.listener(move |p, _, _, cx| p.share(revision, None, cx))),
            );
            #[cfg(feature = "operation-probe")]
            let send = probe::measure(send, 0, "share");
            controls = controls.child(send);
        }
        body = body.child(controls);
        let choices = self.choices();
        if choices.is_empty() {
            return body.child(label(
                "所选内容暂无可用操作",
                "No actions available for this selection",
            ));
        }
        let revision = self.revision;
        #[cfg(feature = "operation-probe")]
        let mut body = probe::measure_actions(body, &choices);
        for choice in choices {
            let plan = choice.alternative().unwrap_or_default();
            let mut name = choice.label(crate::english()).to_owned();
            if choice.alternative().is_some()
                && let Some(uses) = choice.uses()
            {
                let uses = uses
                    .iter()
                    .map(|u| {
                        format!(
                            "{} {} {}",
                            u.position + 1,
                            role(u.role),
                            representation(u.representation)
                        )
                    })
                    .collect::<Vec<_>>();
                name.push_str(&format!(" · {}", uses.join(", ")));
            }
            let button = Button::new(SharedString::from(format!(
                "{}-{plan}",
                choice.offer.id.key()
            )))
            .small()
            .outline()
            .label(name);
            let button =
                if let Status::Unavailable(why) | Status::Forbidden(why) = choice.offer.status {
                    button
                        .disabled(true)
                        .tooltip(reason(why))
                        .into_any_element()
                } else if let [field] = choice.parameters()
                    && field.kind == ParameterKind::Choice
                {
                    let key = field.key.clone();
                    let options = field.options.clone();
                    let tasks = self.tasks.clone();
                    let weak = cx.weak_entity();
                    button
                        .dropdown_caret(true)
                        .dropdown_menu(move |mut menu, _, _| {
                            for value in &options {
                                let (weak, choice, key, value) =
                                    (weak.clone(), choice.clone(), key.clone(), value.clone());
                                let status = tasks.preflight_choice(
                                    &choice,
                                    &HashMap::from([(key.clone(), value.clone())]),
                                );
                                let item = match status {
                                    Status::Ready => PopupMenuItem::new(value.clone()),
                                    Status::Unavailable(why) | Status::Forbidden(why) => {
                                        PopupMenuItem::new(format!("{value} · {}", reason(why)))
                                            .disabled(true)
                                    }
                                    Status::Parameters(_) => {
                                        PopupMenuItem::new(value.clone()).disabled(true)
                                    }
                                };
                                menu = menu.item(item.on_click(move |_, _, cx| {
                                    let _ = weak.update(cx, |panel, cx| {
                                        panel.submit(
                                            revision,
                                            &choice,
                                            HashMap::from([(key.clone(), value.clone())]),
                                            cx,
                                        );
                                    });
                                }));
                            }
                            menu
                        })
                        .into_any_element()
                } else {
                    button
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.choose(revision, &choice, window, cx)
                        }))
                        .into_any_element()
                };
            body = body.child(button);
        }
        body
    }

    fn results(&self, view: &View, cx: &mut Context<Self>) -> Div {
        const PAGE: usize = 40;
        let mut body = div().flex().flex_col().gap_2();
        let revision = self.revision;
        let count = view.positions().count();
        if count == 0 {
            return body.child(label("处理完成，没有结果", "Completed with no results"));
        }
        if count > 1 {
            let picks = view.picks();
            body = body.child(
                row().child(
                    Button::new("use-all-results")
                        .small()
                        .label(format!(
                            "{} ({count})",
                            label("处理全部结果", "Use all results")
                        ))
                        .on_click(
                            cx.listener(move |panel, _, _, cx| panel.select(revision, &picks, cx)),
                        ),
                ),
            );
        }
        for (index, (id, item)) in view.positions().enumerate().skip(self.offset).take(PAGE) {
            let pick = [view.row(id)];
            let Some(item) = item else {
                body = body.child(format!(
                    "{} · {}",
                    index + 1,
                    label("内容已失效", "Content no longer available")
                ));
                continue;
            };
            #[cfg(not(feature = "operation-probe"))]
            let line = row();
            #[cfg(feature = "operation-probe")]
            let line =
                probe::measure_pair(row(), format!("result-{index}"), format!("share-{index}"));
            body = body.child(
                line.p_2()
                    .rounded_md()
                    .bg(cx.theme().secondary)
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child((index + 1).to_string()),
                    )
                    .child(div().flex_1().min_w_0().child(title(item, 750)))
                    .child(
                        Button::new(("use-result", index))
                            .small()
                            .label(label("继续处理", "Continue"))
                            .on_click(cx.listener(move |panel, _, _, cx| {
                                panel.select(revision, &pick, cx)
                            })),
                    )
                    .when(!self.shared, |line| {
                        line.child(
                            Button::new(("share-result", index))
                                .small()
                                .label(label("加入结果窗", "Add to results"))
                                .on_click(
                                    cx.listener(move |p, _, _, cx| p.share(revision, Some(id), cx)),
                                ),
                        )
                    }),
            );
        }
        if count > PAGE {
            body = body.child(
                row()
                    .justify_between()
                    .when(self.offset > 0, |d| {
                        d.child(
                            Button::new("previous-results")
                                .small()
                                .label(label("上一页", "Previous"))
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    if panel.revision == revision {
                                        panel.offset = panel.offset.saturating_sub(PAGE);
                                        panel.revision += 1;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(self.offset + PAGE < count, |d| {
                        d.child(
                            Button::new("next-results")
                                .small()
                                .label(label("下一页", "Next"))
                                .on_click(cx.listener(move |panel, _, _, cx| {
                                    if panel.revision == revision {
                                        panel.offset += PAGE;
                                        panel.revision += 1;
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            );
        }
        body
    }

    fn pending(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_2();
        let items = self.tasks.pending();
        if items.is_empty() {
            return body.child(label("没有待处理任务", "No pending actions"));
        }
        for (index, item) in items.into_iter().enumerate() {
            let mut line = row();
            if item.can_retry() {
                line = line.child(
                    Button::new(("retry-operation", index))
                        .small()
                        .label(label("重试", "Retry"))
                        .on_click(cx.listener(move |panel, _, _, cx| panel.retry(item, cx))),
                );
            }
            if let Some(id) = item.execution() {
                let view = div().child(
                    Button::new(("pending-result", index))
                        .small()
                        .label(label("查看结果", "View results"))
                        .on_click(cx.listener(move |p, _, _, cx| {
                            if p.busy()
                                || !matches!(p.page, Page::Pending)
                                || !p.tasks.pending().contains(&item)
                            {
                                return;
                            }
                            match p.tasks.subscribe(id) {
                                Ok(observer) => p.watch(observer, cx),
                                Err(e) => p.failed(e, cx),
                            }
                        })),
                );
                #[cfg(feature = "operation-probe")]
                let view = probe::measure(view, 0, format!("view-{index}"));
                line = line.child(view);
            }
            if item.can_abandon() {
                let caption = if self.confirm == Some(item) {
                    label("确认放弃", "Confirm discard")
                } else {
                    label("放弃", "Discard")
                };
                line = line.child(
                    Button::new(("abandon-operation", index))
                        .small()
                        .ghost()
                        .label(caption)
                        .on_click(cx.listener(move |panel, _, _, cx| panel.abandon(item, cx))),
                );
            }
            #[cfg(feature = "operation-probe")]
            let line = probe::measure(line, 0, format!("retry-{index}"));
            body = body.child(
                div()
                    .p_2()
                    .rounded_md()
                    .bg(cx.theme().secondary)
                    .child(div().mb_2().text_sm().child(item.label(crate::english())))
                    .child(line),
            );
        }
        body
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Page::Content(content) = &self.page
            && content
                .selected
                .as_ref()
                .is_some_and(|s| !s.valid() || content.view.revision() == 0)
        {
            self.reading = None;
            self.form = None;
        }
        if self.reading.is_none()
            && self.running.is_none()
            && self.form.is_none()
            && let Page::Content(Materials {
                selected: Some(selection),
                ..
            }) = &self.page
            && selection.valid()
            && self.source_current()
            && let Some(text) = selection.single().and_then(Selected::text)
        {
            self.reading = Some(cx.new(|cx| {
                let mut state = TextareaState::new(window, cx).soft_wrap(true).rows(3);
                state.set_value(text.to_owned(), window, cx);
                state
            }));
        }
        let heading = if self.running.is_some() {
            label("正在处理", "Processing")
        } else {
            match self.page {
                Page::Pending => label("待处理任务", "Pending actions"),
                Page::Content(Materials { selected: None, .. }) => label("处理结果", "Results"),
                _ => label("处理内容", "Process content"),
            }
        };
        let mut top = row();
        if self.running.is_none() && (self.form.is_some() || !self.back.is_empty()) {
            let back = div().child(
                Button::new("back-operation")
                    .small()
                    .ghost()
                    .label(label("返回", "Back"))
                    .on_click(cx.listener(|panel, _, window, cx| panel.back(window, cx))),
            );
            #[cfg(feature = "operation-probe")]
            let back = probe::measure(back, 0, "back");
            top = top.child(back);
        }
        let close = label("关闭", "Close");
        #[cfg(feature = "operation-probe")]
        let mut top = probe::measure(
            top,
            usize::from(self.form.is_some() || !self.back.is_empty()) + 1,
            "close",
        );
        top = top
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .child(
                Button::new("close-operation")
                    .small()
                    .ghost()
                    .icon(IconName::X)
                    .accessibility_label(close)
                    .tooltip(close)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            );
        let body = if let Some(id) = self.running.as_ref().map(|w| w.subscription.id()) {
            let progress = row().justify_between().child(Spinner::new());
            #[cfg(feature = "operation-probe")]
            let progress = probe::measure(progress, 1, "cancel");
            progress.child(
                Button::new("cancel-operation")
                    .small()
                    .label(label("取消", "Cancel"))
                    .on_click(cx.listener(move |panel, _, _, _| {
                        if panel
                            .running
                            .as_ref()
                            .is_some_and(|w| w.subscription.id() == id)
                        {
                            panel.tasks.cancel(id);
                        }
                    })),
            )
        } else if let Some(form) = &self.form {
            div().child(form.clone())
        } else {
            match &self.page {
                Page::Reread(_) => div().child(
                    Button::new("reread-import")
                        .small()
                        .label(label("重新读取已保存内容", "Read saved content again"))
                        .on_click(cx.listener(|panel, _, window, cx| panel.reread(window, cx))),
                ),
                Page::Reading if self.issue.is_some() => div(),
                Page::Reading => div().child(Spinner::new()),
                Page::Pending => self.pending(cx),
                Page::Content(Materials {
                    selected: Some(input),
                    ..
                }) => self.actions(input, cx),
                Page::Content(content) => self.results(&content.view, cx),
            }
        };
        let body = div().child(body).when(self.receiving.is_some(), |d| {
            let weak = cx.weak_entity();
            let revision = self.revision;
            d.on_children_prepainted(move |bounds, window, _| {
                if !bounds.is_empty() {
                    let weak = weak.clone();
                    crate::overlay::after_content(window, move |window, cx| {
                        let _ = weak.update(cx, |panel, cx| panel.mounted(revision, window, cx));
                    });
                    window.refresh();
                }
            })
        });
        // A quick action owns its transparent popup. Only an embedded
        // dialog needs a backdrop over the rest of the host window.
        let popup = cfg!(windows) && self.transferred.is_some();
        div()
            .when(popup, |d| d.w_full().flex_shrink_0().p(px(12.)))
            .when(!popup, |d| {
                d.size_full().p_4().bg(gpui::black().opacity(0.20))
            })
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && panel
                        .focused_input(window, cx)
                        .is_none_or(|field| !field.read(cx).is_composing())
                {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .w(px(482.))
                    .max_w_full()
                    .when(popup, |d| d.max_h(px(620.)))
                    .when(!popup, |d| d.max_h_full())
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_xl()
                    .bg(cx.theme().background)
                    .shadow_md()
                    .child(top)
                    .child(self.receipts(cx))
                    .when_some(self.issue.clone(), |d, issue| {
                        d.child(div().text_color(cx.theme().danger).child(issue))
                    })
                    .child(
                        div()
                            .id(("operation-content", self.revision))
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
            )
    }
}
