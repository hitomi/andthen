use super::*;
use gpui_component::tooltip::Tooltip;

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .min_w_0()
        .flex_shrink_0()
}
fn group(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(14.))
        .rounded(px(14.))
        .border_1()
        .border_color(style::edge(cx))
        .shadow(style::lift(cx, false))
        .flex_shrink_0()
        .bg(style::paper(cx))
}
fn caption(cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(cx.theme().muted_foreground)
}
fn heading(text: &'static str) -> Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}
fn field(title: &'static str, value: impl IntoElement) -> Div {
    row()
        .child(div().w(px(132.)).flex_shrink_0().child(title))
        .child(div().min_w_0().flex_1().child(value))
}
fn truncated(text: String) -> impl IntoElement {
    div()
        .id("full")
        .min_w_0()
        .truncate()
        .child(text.clone())
        .tooltip(move |w, cx| Tooltip::new(text.clone()).build(w, cx))
}
fn compact(text: &str, count: usize) -> String {
    if text.chars().count() <= count {
        return text.to_owned();
    }
    let end = text.char_indices().rev().nth(count / 2 - 1).unwrap().0;
    format!(
        "{}…{}",
        text.chars().take(count / 2).collect::<String>(),
        &text[end..]
    )
}
fn action(id: &'static str, icon: IconName, title: &'static str) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(icon)
        .tooltip(title)
        .accessibility_label(title)
        .w(px(29.))
        .h(px(29.))
        .rounded(px(10.))
}
fn direct_label(scope: Option<&str>) -> &'static str {
    match scope {
        Some("all") => label("全部请求", "All requests"),
        Some("textTools") => label("仅文字快捷工具", "Quick text tools only"),
        _ => label("服务默认", "Provider default"),
    }
}
impl Services {
    fn add(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        Button::new("addService")
            .primary()
            .small()
            .label(label("添加服务", "Add service"))
            .icon(IconName::Plus)
            .disabled(self.blocks_navigation())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (name, address, icon) in [
                    ("Ollama", OLLAMA, IconName::Monitor),
                    ("OpenRouter", OPENROUTER, IconName::Globe),
                    (
                        label("自定义兼容服务…", "Custom provider…"),
                        "",
                        IconName::Settings2,
                    ),
                ] {
                    if address.is_empty() {
                        menu = menu.separator();
                    }
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(name).icon(icon).on_click(
                        move |_, w, cx| {
                            let _ = view.update(cx, |s, cx| {
                                s.create(if address.is_empty() { "" } else { name }, address, w, cx)
                            });
                        },
                    ));
                }
                menu
            })
    }
    fn target(&self, cx: &Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let mut items = vec![(
            String::new(),
            label("不设默认模型", "No default model").to_owned(),
        )];
        let mut title = if self.data.selected.is_some() {
            label("原模型不可用", "Previous model unavailable")
        } else if self.data.services.is_empty() {
            label("请先添加服务", "Add a service first")
        } else {
            label("不设默认模型", "No default model")
        }
        .to_owned();
        let mut full = title.clone();
        for service in &self.data.services {
            if endpoint(&service.address).is_none() {
                continue;
            }
            for m in &service.models {
                let name = format!("{} · {} · {}", service.name, m.name, m.capability());
                if self.data.selected.as_ref() == Some(&m.id) {
                    full = name.clone();
                    title = format!(
                        "{} · {} · {}",
                        compact(&service.name, 10),
                        compact(&m.name, 20),
                        m.capability()
                    );
                }
                items.push((m.id.clone(), name));
            }
        }
        let selected = self.data.selected.clone().unwrap_or_default();
        Button::new("defaultModel")
            .small()
            .label(title)
            .tooltip(full)
            .max_w_full()
            .disabled(self.pending.is_some() || (items.len() == 1 && selected.is_empty()))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.max_w(px(505.));
                for (id, text) in &items {
                    let value = id.clone();
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(text.clone())
                            .checked(*id == selected)
                            .on_click(move |_, w, cx| {
                                let _ = view.update(cx, |s, cx| {
                                    s.submit(Change::Default(value.clone()), w, cx)
                                });
                            }),
                    );
                }
                menu
            })
    }
    fn overview(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let mut list = div().flex().flex_col().gap(px(12.)).child(
            row()
                .justify_between()
                .child(heading(label(
                    "OpenAI 兼容服务",
                    "OpenAI-compatible services",
                )))
                .child(self.add(cx)),
        );
        if let Some(book) = Book::desktop() {
            let items = book.interruptions();
            if !items.is_empty() {
                let mut review = group(cx)
                    .child(heading(label(
                        "未完成的对话保存",
                        "Unfinished conversations",
                    )))
                    .child(caption(cx).child(label(
                        "仅保存已有的回答片段，不会重新发送请求。",
                        "Save the last received text without resending the request.",
                    )));
                for item in items {
                    use andthen_application::ai::archive::Reason;
                    let text = match item.reason {
                        Reason::AwaitingAuthorization => label("授权保存", "Authorize save"),
                        Reason::Failed(_) => label("重试保存", "Retry saving"),
                    };
                    let detail = format!(
                        "{} {} · {} {}",
                        label("对话", "Chat"),
                        &item.conversation.to_string()[..8],
                        label("轮次", "Turn"),
                        &item.turn.to_string()[..8]
                    );
                    let title = format!("{} · {}", item.conversation, item.turn);
                    let book = book.clone();
                    review=review.child(row().justify_between().child(div()
                        .id(SharedString::from(item.conversation.to_string()))
                        .child(detail)
                        .tooltip(move|w,cx|Tooltip::new(title.clone()).build(w,cx)))
                        .child(Button::new(SharedString::from(item.turn.to_string())).small().label(text)
                            .disabled(self.recovering||self.pending.is_some())
                            .on_click(cx.listener(move|s,_,_,cx|{
                                if s.recovering{return}
                                s.recovering=true;
                                cx.notify();
                                let book=book.clone();
                                let en=crate::english();
                                cx.spawn(async move|weak,cx|{
                                    let ok=book.retry_interruption(item,en).await;
                                    if !Book::desktop().is_some_and(|current|Rc::ptr_eq(&current,&book)){return}
                                    if ok{cx.update(crate::library::refresh);}
                                    let _=weak.update(cx,|s,cx|{
                                        s.recovering=false;
                                        s.message=if ok{label("已核对对话。","Conversation checked.")}else{
                                            label("未能完成保存。若对话已打开，请在对话中保存，否则请核对资料库后重试。","Save failed. Save in the open chat or check the library and retry.")
                                        }.into();
                                        cx.notify();
                                    });
                                }).detach();
                            }))));
                }
                list = list.child(review);
            }
        }
        if self.data.services.is_empty() {
            let mut presets = row();
            for (name, icon, address, explanation) in [
                (
                    "Ollama",
                    IconName::Monitor,
                    OLLAMA,
                    label("本机运行，无需密钥", "Run locally without a key"),
                ),
                (
                    "OpenRouter",
                    IconName::Globe,
                    OPENROUTER,
                    label("使用密钥连接云端模型", "Connect with an API key"),
                ),
            ] {
                let hover = theme.primary.opacity(0.48);
                presets = presets.child(
                    group(cx)
                        .id(name)
                        .flex_shrink(1.)
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .hover(move |h| h.border_color(hover))
                        .child(
                            row()
                                .child(Icon::new(icon).size(px(18.)).text_color(theme.primary))
                                .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(name))
                                .child(
                                    Icon::new(IconName::Plus)
                                        .size(px(15.))
                                        .text_color(theme.muted_foreground),
                                ),
                        )
                        .child(caption(cx).child(explanation))
                        .on_click(cx.listener(move |s, _, w, cx| s.create(name, address, w, cx))),
                );
            }
            list = list.child(presets);
        }
        for item in &self.data.services {
            let edit = item.clone();
            let old = item.clone();
            let names = item
                .models
                .iter()
                .map(|m| format!("{} · {}", m.name, m.capability()))
                .collect::<Vec<_>>()
                .join("    ");
            list = list.child(
                group(cx)
                    .id(SharedString::from(item.id.clone()))
                    .child(
                        row()
                            .child(
                                Icon::new(if item.address == OLLAMA {
                                    IconName::Monitor
                                } else {
                                    IconName::Server
                                })
                                .size(px(18.))
                                .text_color(theme.primary),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
                                    .gap(px(3.))
                                    .child(
                                        div()
                                            .id("name")
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(truncated(item.name.clone())),
                                    )
                                    .child(
                                        caption(cx)
                                            .id("address")
                                            .child(truncated(item.address.clone())),
                                    ),
                            )
                            .child(
                                Button::new("editService")
                                    .small()
                                    .label(label("编辑", "Edit"))
                                    .disabled(self.pending.is_some())
                                    .on_click(
                                        cx.listener(move |s, _, w, cx| s.edit(edit.clone(), w, cx)),
                                    ),
                            )
                            .child(
                                action(
                                    "deleteService",
                                    IconName::Trash,
                                    label("删除服务", "Delete service"),
                                )
                                .disabled(self.pending.is_some())
                                .on_click(cx.listener(
                                    move |s, _, w, cx| {
                                        w.focus(&s.focus, cx);
                                        s.confirmation = Some(Confirmation::Delete(old.clone()));
                                        cx.notify()
                                    },
                                )),
                            ),
                    )
                    .child(caption(cx).id("models").child(truncated(names))),
            );
        }
        let language = self.language.read(cx);
        let same = language.value().trim() == self.data.language;
        let disabled = self.pending.is_some();
        #[cfg(windows)]
        let notice = label(
            "密钥保存在本机 Windows 凭据管理器中。运行 AI 操作时，内容会直接发送到所选服务。",
            "Keys are stored in Windows Credential Manager on this device. AI actions send content directly to the selected service.",
        );
        #[cfg(target_os = "macos")]
        let notice = label(
            "密钥保存在本机钥匙串中。运行 AI 操作时，内容会直接发送到所选服务。",
            "Keys are stored in Keychain. AI actions send content directly to the selected service.",
        );
        list = list
            .child(
                row()
                    .items_start()
                    .px(px(3.))
                    .child(
                        Icon::new(IconName::LockKeyhole)
                            .size(px(13.))
                            .text_color(theme.muted_foreground),
                    )
                    .child(caption(cx).min_w_0().flex_1().child(notice)),
            )
            .child(heading(label("默认设置", "Defaults")).mt(px(6.)))
            .child(
                group(cx)
                    .child(field(
                        label("默认模型", "Default model"),
                        row().justify_end().child(self.target(cx)),
                    ))
                    .child(div().h(px(1.)).bg(style::edge(cx)))
                    .child(field(
                        label("目标语言", "Target language"),
                        row()
                            .child(
                                div().min_w_0().flex_1().child(
                                    Input::new(&self.language)
                                        .small()
                                        .disabled(disabled)
                                        .aria_label(label("目标语言", "Target language")),
                                ),
                            )
                            .child(
                                Button::new("applyLanguage")
                                    .small()
                                    .label(label("应用", "Apply"))
                                    .disabled(
                                        disabled
                                            || same
                                            || language.value().trim().is_empty()
                                            || language.is_composing(),
                                    )
                                    .on_click(cx.listener(|s, _, w, cx| s.set_language(w, cx))),
                            ),
                    )),
            )
            .child(
                row().child(
                    Button::new("templates")
                        .small()
                        .ghost()
                        .icon(IconName::Sparkles)
                        .label(label("管理提示词模板…", "Manage prompt templates…"))
                        .text_color(theme.primary)
                        .on_click(|_, _, _| crate::platform::manage_follow_ups()),
                ),
            );
        div().flex_1().min_h_0().flex().flex_col().child(
            div()
                .id("providers")
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0()
                .px(px(21.))
                .pt(px(15.))
                .pb(px(24.))
                .child(list)
                .vertical_scrollbar(&self.scroll),
        )
    }

    fn provider_fields(&self, d: &Draft, cx: &mut Context<Self>) -> Div {
        let busy = self.pending.is_some();
        let mut fields = group(cx)
            .child(field(
                label("名称", "Name"),
                Input::new(&d.name)
                    .small()
                    .tab_index(0)
                    .disabled(busy)
                    .aria_label(label("服务名称", "Service name")),
            ))
            .child(field(
                label("基础地址", "Base URL"),
                Input::new(&d.address)
                    .small()
                    .tab_index(1)
                    .disabled(busy)
                    .aria_label(label("基础地址", "Base URL")),
            ));
        let invalid = d.endpoint.is_empty() && !d.address.read(cx).value().trim().is_empty();
        let tip = if invalid {
            label(
                "请使用 HTTPS 或本地回环地址，不要包含密钥、查询参数或片段。",
                "Use HTTPS or loopback without credentials, query or fragment.",
            )
            .to_owned()
        } else {
            d.endpoint.clone()
        };
        fields = fields
            .child(
                caption(cx)
                    .pl(px(141.))
                    .h(px(17.))
                    .when(invalid, |s| s.text_color(cx.theme().danger))
                    .child(truncated(tip)),
            )
            .child(field(
                "API Key",
                Input::new(&d.key)
                    .small()
                    .tab_index(2)
                    .aria_label("API Key")
                    .disabled(busy || d.endpoint.is_empty() || d.remove_key),
            ));
        if !d.initial.id.is_empty() {
            fields = fields.child(
                if d.original_endpoint == d.endpoint && !d.endpoint.is_empty() {
                    row()
                        .justify_between()
                        .child(label("移除现有密钥", "Remove existing key"))
                        .child(
                            Switch::new("removeKey")
                                .small()
                                .checked(d.remove_key)
                                .disabled(busy)
                                .accessibility_label(label("移除现有密钥", "Remove existing key"))
                                .on_change(cx.listener(|s, on, _, cx| {
                                    if let Some(d) = s.draft.as_mut() {
                                        d.remove_key = *on;
                                        cx.notify()
                                    }
                                })),
                        )
                } else {
                    caption(cx).child(label("更换地址不会沿用旧密钥。请为新地址重新输入。",
                    "The old key won’t be reused at another address. Enter a new key if needed."))
                },
            );
        }
        fields
    }

    fn model(&self, d: &Draft, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let m = &d.models[index];
        let busy = self.pending.is_some();
        let identity = m.name.entity_id();
        let index_label = (index + 1).to_string();
        let mut options = row()
            .p(px(2.))
            .rounded(px(9.))
            .bg(style::canvas(cx))
            .gap(px(3.));
        for (i, name) in [
            label("仅文字", "Text only"),
            label("单图", "Single"),
            label("多图", "Multiple"),
        ]
        .iter()
        .enumerate()
        {
            options = options.child(
                Button::new(("images", i))
                    .ghost()
                    .small()
                    .rounded(px(7.))
                    .label(*name)
                    .disabled(busy)
                    .when(m.images.min(2) == i, |b| {
                        b.bg(style::paper(cx))
                            .text_color(cx.theme().primary)
                            .shadow_sm()
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(m) = s.model_mut(identity) {
                            if m.images > 1 {
                                m.multi = m.images
                            }
                            m.images = if i == 2 { m.multi } else { i };
                            cx.notify();
                        }
                    })),
            );
        }
        if m.images > 1 {
            for (more, icon, title) in [
                (
                    false,
                    IconName::Minus,
                    label("减少图片上限", "Decrease image limit"),
                ),
                (
                    true,
                    IconName::Plus,
                    label("增加图片上限", "Increase image limit"),
                ),
            ] {
                if more {
                    options =
                        options.child(div().text_center().w(px(34.)).child(m.images.to_string()));
                }
                options = options.child(
                    action(if more { "more" } else { "less" }, icon, title)
                        .disabled(busy || if more { m.images >= 256 } else { m.images <= 2 })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(m) = s.model_mut(identity) {
                                m.images = if more {
                                    (m.images + 1).min(256)
                                } else {
                                    m.images.saturating_sub(1).max(2)
                                };
                                cx.notify();
                            }
                        })),
                );
            }
        }

        let mut model = group(cx).child(
            row()
                .child(
                    div()
                        .w(px(132.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("{} {index_label}", label("模型 ID", "Model ID"))),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&m.name)
                            .small()
                            .tab_index(3 + index as isize * 2)
                            .disabled(busy)
                            .aria_label(format!("{} {index_label}", label("模型 ID", "Model ID"))),
                    ),
                )
                .child(
                    action(
                        "removeModel",
                        IconName::CircleMinus,
                        label("移除模型", "Remove model"),
                    )
                    .disabled(d.models.len() == 1 || busy)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(d) = &mut s.draft
                            && d.models.len() > 1
                        {
                            d.models.retain(|m| m.name.entity_id() != identity);
                            w.focus(
                                &d.models[index.min(d.models.len() - 1)]
                                    .name
                                    .focus_handle(cx),
                                cx,
                            );
                            cx.notify();
                        }
                    })),
                ),
        );
        if d.initial.models.iter().any(|old| {
            !m.id.is_empty() && old.id == m.id && old.name != m.name.read(cx).value().trim()
        }) {
            model=model.child(caption(cx).child(label("修改模型 ID 会替换原模型。默认项、模板和会话需重新选择目标。",
                "Changing the ID replaces the model. Choose it again for defaults, templates and chats.")));
        }

        let selected = m.direct.clone();
        let view = cx.weak_entity();
        let menu = Button::new("direct")
            .small()
            .disabled(busy)
            .label(direct_label(selected.as_deref()))
            .dropdown_caret(true)
            .tooltip(label(
                "需模型支持 reasoning_effort = none。",
                "Requires support for reasoning_effort = none.",
            ))
            .dropdown_menu(move |mut menu, _, _| {
                for option in [None, Some("textTools"), Some("all")] {
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(direct_label(option))
                            .checked(selected.as_deref() == option)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |s, cx| {
                                    if let Some(item) = s.model_mut(identity) {
                                        item.direct = option.map(str::to_owned);
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                menu
            });

        model = model
            .child(field(
                label("图片支持", "Image input"),
                row().justify_end().child(options),
            ))
            .child(field(
                label("上下文字符上限", "Context character limit"),
                row().justify_end().child(
                    div().w(px(150.)).child(
                        Input::new(&m.context)
                            .small()
                            .tab_index(4 + index as isize * 2)
                            .disabled(busy)
                            .aria_label(format!(
                                "{} {index_label}",
                                label("上下文字符上限", "Context character limit")
                            )),
                    ),
                ),
            ))
            .child(field(
                label("直接回答", "Direct answers"),
                row().justify_end().child(menu),
            ));
        if let Some(scope) = &m.direct {
            model=model.child(caption(cx).child(if scope=="textTools"{
                label("翻译、提炼等文字模板仅首轮请求直接回答，追问使用服务默认设置。",
                    "Quick text actions request direct answers on the first turn. Follow-ups use the provider default.")
            }else{label("所有请求都使用直接回答，包括追问和图片。",
                "All requests ask for direct answers, including follow-ups and images.")}))
                .child(caption(cx).child(label("需模型支持 reasoning_effort = none。重试沿用原请求设置。",
                    "Requires reasoning_effort = none. Retries keep the original setting.")));
        }
        model.id(("model", identity.as_u64() as usize))
    }

    fn model_mut(&mut self, identity: EntityId) -> Option<&mut editor::ModelDraft> {
        let d = self.draft.as_mut()?;
        d.models.iter_mut().find(|m| m.name.entity_id() == identity)
    }

    fn form(&self, d: &Draft, cx: &mut Context<Self>) -> Div {
        let busy = self.pending.is_some();
        let title = if d.initial.id.is_empty() {
            label("添加兼容服务", "Add compatible service")
        } else {
            label("编辑服务", "Edit service")
        };
        let fields=div().id("serviceFields").min_h_0().flex_1().flex().flex_col().px(px(20.)).pt(px(7.)).pb(px(12.))
            .gap(px(12.)).overflow_y_scroll().track_scroll(&d.scroll)
            .child(self.provider_fields(d,cx))
            .children((0..d.models.len()).map(|i|self.model(d,i,cx)))
            .child(caption(cx).flex_shrink_0().child(label(
                "字符上限用于发送前预检，实际容量受服务的分词方式和图片大小影响。",
                "Character limits are estimates. Actual capacity depends on tokenization and image sizes.")));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(row().px(px(20.)).py(px(9.)).child(heading(title)))
            .child(fields.vertical_scrollbar(&d.scroll))
            .child(
                row()
                    .px(px(20.))
                    .py(px(12.))
                    .child(
                        Button::new("addModel")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .disabled(busy)
                            .text_color(cx.theme().primary)
                            .label(label("添加模型", "Add model"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(d) = s.draft.as_mut() {
                                    d.add_model(w, cx)
                                }
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel")
                            .small()
                            .label(label("取消", "Cancel"))
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, _, cx| s.request_close(cx))),
                    )
                    .child(
                        Button::new("save")
                            .primary()
                            .small()
                            .label(label("保存", "Save"))
                            .disabled(busy)
                            .on_click(cx.listener(|s, _, w, cx| s.save(w, cx))),
                    ),
            )
    }

    fn question(&self, question: &Confirmation, cx: &mut Context<Self>) -> Div {
        let (title, body, cancel, confirm) = match question {
            Confirmation::Delete(old) => (
                label("删除此服务？", "Delete this service?"),
                if crate::english() {
                    format!(
                        "Remove {} and its key from this device? Past chats remain available. Linked templates will need a new model.",
                        compact(&old.name, 44)
                    )
                } else {
                    format!(
                        "删除「{}」和对应的本机密钥。历史会话仍可阅读，关联模板需另选模型。",
                        compact(&old.name, 44)
                    )
                },
                label("取消", "Cancel"),
                label("删除", "Delete"),
            ),
            Confirmation::Discard => (
                label("放弃对服务的修改？", "Discard changes?"),
                label(
                    "未保存的服务和模型设置将会丢失。",
                    "Unsaved provider and model settings will be lost.",
                )
                .to_owned(),
                label("继续编辑", "Keep editing"),
                label("放弃修改", "Discard"),
            ),
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().opacity(0.2))
            .flex()
            .items_center()
            .justify_center()
            .child(
                group(cx)
                    .w(px(362.))
                    .p(px(18.))
                    .shadow(style::lift(cx, true))
                    .child(heading(title))
                    .child(caption(cx).child(body))
                    .child(
                        row()
                            .justify_end()
                            .child(
                                Button::new("continue")
                                    .small()
                                    .label(cancel)
                                    .on_click(cx.listener(|s, _, _, cx| s.request_close(cx))),
                            )
                            .child(
                                Button::new("confirm")
                                    .small()
                                    .danger()
                                    .label(confirm)
                                    .on_click(cx.listener(|s, _, w, cx| s.confirm(w, cx))),
                            ),
                    ),
            )
    }
}

impl Render for Services {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut view = div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(style::canvas(cx))
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .capture_action(cx.listener(|s, _: &input::Escape, w, cx| s.escape(w, cx)))
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape"
                    && !e.keystroke.modifiers.modified()
                    && s.blocks_navigation()
                {
                    s.escape(w, cx);
                } else if s.confirmation.is_some() {
                    cx.stop_propagation();
                } else if e.keystroke.modifiers.platform
                    && e.keystroke.key == "s"
                    && s.draft.is_some()
                {
                    s.save(w, cx);
                    cx.stop_propagation();
                }
            }));
        let issue = if !self.message.is_empty() {
            &self.message
        } else if self.draft.is_none() {
            &self.issue
        } else {
            ""
        };
        view = view.child(if let Some(d) = &self.draft {
            self.form(d, cx)
        } else {
            self.overview(cx)
        });
        if !issue.is_empty() {
            view = view.child(
                row()
                    .absolute()
                    .left(px(22.))
                    .right(px(22.))
                    .bottom(px(52.))
                    .occlude()
                    .p(px(10.))
                    .rounded(px(12.))
                    .bg(style::paper(cx))
                    .shadow(style::lift(cx, true))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(16.))
                            .text_color(cx.theme().danger),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(12.))
                            .child(issue.to_owned()),
                    )
                    .child(
                        action("dismiss", IconName::X, label("关闭", "Dismiss")).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.message.clear();
                                s.issue.clear();
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        if let Some(question) = &self.confirmation {
            view = view.child(self.question(question, cx));
        }
        view
    }
}
