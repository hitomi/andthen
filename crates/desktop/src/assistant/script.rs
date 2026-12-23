use super::*;
use gpui_component::switch::Switch;

pub(super) struct Script {
    pub(super) name: Entity<InputState>,
    pub(super) code: Entity<TextareaState>,
    pub(super) input: Entity<TextareaState>,
    composing: bool,
}
fn paper(cx: &App) -> Div {
    stack()
        .rounded(px(13.))
        .bg(style::paper(cx))
        .shadow(style::lift(cx, false))
        .border_1()
        .border_color(style::edge(cx))
        .overflow_hidden()
}
impl Assistant {
    fn sync_composition(&mut self, cx: &mut App) {
        let Some(script) = &mut self.script else {
            return;
        };
        let composing = script.code.read(cx).is_composing()
            || script.input.read(cx).is_composing()
            || script.name.read(cx).is_composing();
        if script.composing != composing {
            script.composing = composing;
            self.script_command(ScriptCommand::Composition(composing), cx);
        }
    }
    pub(super) fn apply_script(
        &mut self,
        data: &mut Snapshot,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.script.is_none() || data.id != self.data.id {
            let name = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(label("脚本名称", "Script name"))
                    .default_value(data.name.take().unwrap_or_default())
            });
            let code = cx.new(|cx| {
                TextareaState::new(w, cx)
                    .soft_wrap(true)
                    .default_value(data.code.take().unwrap_or_default())
            });
            let input = cx.new(|cx| {
                TextareaState::new(w, cx).soft_wrap(true).default_value(
                    data.input
                        .take()
                        .or_else(|| {
                            self.script
                                .as_ref()
                                .map(|s| s.input.read(cx).value().to_string())
                        })
                        .unwrap_or_default(),
                )
            });
            cx.observe(&name, |s, _, cx| s.sync_composition(cx))
                .detach();
            let id = data.id.clone();
            cx.subscribe_in(&name, w, move |s, f, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) && id == s.data.id && !f.read(cx).is_composing()
                {
                    s.sync_composition(cx);
                    s.script_command(ScriptCommand::Name(f.read(cx).value().to_string()), cx);
                }
            })
            .detach();
            for (field, is_input) in [(&code, false), (&input, true)] {
                cx.observe(field, |s, _, cx| s.sync_composition(cx))
                    .detach();
                let id = data.id.clone();
                cx.subscribe_in(field, w, move |s, f, e: &InputEvent, _, cx| {
                    if matches!(e, InputEvent::Change)
                        && id == s.data.id
                        && !f.read(cx).is_composing()
                        && (!is_input || !s.data.trimmed)
                    {
                        s.sync_composition(cx);
                        let value = f.read(cx).value();
                        let command = if is_input {
                            ScriptCommand::Input(value.as_ref().into())
                        } else {
                            ScriptCommand::Code(value.to_string())
                        };
                        s.script_command(command, cx);
                    }
                })
                .detach();
            }
            self.script = Some(Script {
                name,
                code,
                input,
                composing: false,
            });
            return;
        }
        let script = self.script.as_ref().unwrap();
        if let Some(name) = data.name.take()
            && script.name.read(cx).value().as_ref() != name
            && !script.name.read(cx).is_composing()
        {
            script.name.update(cx, |f, cx| f.set_value(name, w, cx));
        }
        if let Some(input) = data.input.take()
            && !script.input.read(cx).is_composing()
        {
            script.input.update(cx, |f, cx| f.set_value(input, w, cx));
        }
    }

    fn script_picker(&self, chain: bool) -> impl IntoElement {
        let (token, id, result, items) = (
            self.token,
            self.data.id.clone(),
            self.data.output.clone(),
            self.data.choices.clone(),
        );
        let output = self.output.clone();
        let title = if chain {
            label("接续处理", "Continue")
        } else {
            label("选择脚本", "Scripts")
        };
        Button::new(if chain { "chain" } else { "picker" })
            .small()
            .ghost()
            .label(title)
            .icon(if chain {
                IconName::Workflow
            } else {
                IconName::List
            })
            .disabled(!chain && items.is_empty())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, cx| {
                // Capture before the dropdown takes focus. A delayed click is
                // still checked against the originating draft and revision.
                let field = output.read(cx);
                let fragment = match crate::script::selected_range(field) {
                    Ok(Some(range)) if chain => Some((field.value(), range)),
                    Err(()) if chain => return menu,
                    _ => None,
                };
                let choose = {
                    let id = id.clone();
                    move |command, cx: &mut App| {
                        crate::script::command(
                            token,
                            &id,
                            command,
                            fragment
                                .as_ref()
                                .map(|(text, range)| (text.as_ref(), range.clone())),
                            cx,
                        )
                    }
                };
                if chain {
                    let (choose, result) = (choose.clone(), result.clone());
                    menu = menu
                        .item(
                            PopupMenuItem::new(label("用作输入", "Use as input")).on_click(
                                move |_, _, cx| choose(ScriptCommand::Use(result.clone()), cx),
                            ),
                        )
                        .separator();
                }
                for (key, name, enabled) in &items {
                    if chain && !enabled {
                        continue;
                    }
                    let (choose, pick) = (choose.clone(), key.clone());
                    let title = if *enabled {
                        name.clone()
                    } else {
                        format!("{name} · {}", label("已停用", "Disabled"))
                    };
                    let output = chain.then(|| result.clone());
                    menu = menu.item(PopupMenuItem::new(title).on_click(move |_, _, cx| {
                        choose(
                            ScriptCommand::Choose {
                                next: pick.clone(),
                                output: output.clone(),
                            },
                            cx,
                        )
                    }));
                }
                menu
            })
    }

    fn script_controls(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        row()
            .flex_shrink_0()
            .h(px(36.))
            .child(
                style::capsule(cx)
                    .child(self.script_picker(false))
                    .child(
                        tool("new", IconName::Plus, label("新建脚本", "New script")).on_click(
                            cx.listener(|s, _, _, cx| s.script_command(ScriptCommand::New, cx)),
                        ),
                    )
                    .child(
                        tool(
                            "delete",
                            IconName::Trash,
                            label("删除脚本", "Delete script"),
                        )
                        .disabled(!d.saved)
                        .on_click(cx.listener(|s, _, w, cx| s.open_page(Page::Delete, w, cx))),
                    ),
            )
            .child(div().flex_1())
            .when(d.dirty, |bar| {
                bar.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .mr(px(8.))
                        .child(label("未保存", "Unsaved")),
                )
            })
            .child(label("启用", "Enabled"))
            .child(
                Switch::new("enabled")
                    .small()
                    .checked(d.enabled)
                    .accessibility_label(label("启用", "Enabled"))
                    .on_change(
                        cx.listener(|s, on, _, cx| {
                            s.script_command(ScriptCommand::Enable(*on), cx)
                        }),
                    ),
            )
            .child(div().w(px(6.)))
            .child(
                Button::new("save")
                    .small()
                    .icon(IconName::Save)
                    .label(label("保存", "Save"))
                    .disabled(d.saved && !d.dirty)
                    .tooltip(label("保存  ⌘S", "Save  ⌘S"))
                    .on_click(cx.listener(|s, _, _, cx| s.script_command(ScriptCommand::Save, cx))),
            )
    }

    fn source(&self, script: &Script, cx: &mut Context<Self>) -> Div {
        let mut header = row()
            .flex_shrink_0()
            .h(px(38.))
            .border_b_1()
            .border_color(style::edge(cx))
            .px(px(7.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&script.name).appearance(false).bordered(false)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .mr(px(6.))
                    .child("JavaScript"),
            );
        if !self.data.definitions.is_empty() {
            let fields = self.data.definitions.clone();
            let code = script.code.clone();
            header = header.child(
                tool(
                    "insert",
                    IconName::Braces,
                    label("插入参数", "Insert parameter"),
                )
                .dropdown_menu(move |mut menu, _, _| {
                    for item in &fields {
                        let code = code.clone();
                        let text = format!("params.{}", item.key);
                        menu = menu.item(PopupMenuItem::new(text.clone()).on_click(
                            move |_, w, cx| {
                                if !code.read(cx).is_composing() {
                                    code.update(cx, |s, cx| s.replace(text.clone(), w, cx));
                                    w.focus(&code.focus_handle(cx), cx);
                                }
                            },
                        ));
                    }
                    menu
                }),
            );
        }
        header = header
            .child(
                Button::new("definitions")
                    .ghost()
                    .small()
                    .icon(IconName::SlidersHorizontal)
                    .label(label("参数", "Parameters"))
                    .on_click(cx.listener(|s, _, w, cx| s.open_page(Page::Definitions, w, cx))),
            )
            .child(
                tool(
                    "help",
                    IconName::CircleQuestionMark,
                    label("编写说明", "Writing scripts"),
                )
                .on_click(cx.listener(|s, _, w, cx| s.open_page(Page::Help, w, cx))),
            );
        paper(cx)
            .flex_1()
            .min_h(px(104.))
            .max_h(px(255.))
            .child(header)
            .child(
                div()
                    .min_h_0()
                    .flex_1()
                    .font_family(cx.theme().mono_font_family.clone())
                    .p(px(4.))
                    .child(
                        Textarea::new(&script.code)
                            .appearance(false)
                            .bordered(false)
                            .h(relative(1.))
                            .w_full(),
                    ),
            )
    }
    fn copy_input(&self, cut: bool, w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let (Some(script), Some(revision)) = (&self.script, self.data.script_state.clone()) else {
            return;
        };
        let token = self.token;
        let document = self.data.id.clone();
        crate::platform::copy_field_fragment(&script.input, cut, w, cx, move |text, range| {
            andthen_application::editor::pad::input_fragment(
                token, &document, &revision, text, range,
            )
        });
    }

    fn io(&self, script: &Script, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let header = |text| {
            row()
                .h(px(35.))
                .flex_shrink_0()
                .px(px(10.))
                .child(flex_text(text).font_weight(FontWeight::MEDIUM))
        };
        let mut left = header(label("输入", "Input"));
        if d.restore {
            left = left.child(
                tool(
                    "restore",
                    IconName::Undo2,
                    label("恢复原文", "Restore input"),
                )
                .on_click(cx.listener(|s, _, _, cx| s.script_command(ScriptCommand::Restore, cx))),
            );
        }
        if d.trimmed {
            left = left.child(
                Button::new("edit-input")
                    .ghost()
                    .small()
                    .label(label("编辑全文", "Edit full input"))
                    .on_click(
                        cx.listener(|s, _, _, cx| s.script_command(ScriptCommand::EditInput, cx)),
                    ),
            );
        }
        let mut right = header(label("输出", "Output"));
        if d.shortened {
            right = right.child(
                tool(
                    "full",
                    if self.expanded {
                        IconName::Minimize2
                    } else {
                        IconName::Expand
                    },
                    if self.expanded {
                        label("收起全文", "Show preview")
                    } else {
                        label("查看全文", "Show full result")
                    },
                )
                .on_click(cx.listener(|s, _, _, cx| {
                    s.expanded = !s.expanded;
                    s.script_command(ScriptCommand::Full(s.data.output.clone()), cx);
                    cx.notify();
                })),
            );
        }
        if !d.output.is_empty() {
            right = right
                .child(self.script_picker(true))
                .keep_text_selection("script-chain-selection");
        }
        let result = if d.answer.is_empty() {
            let message = if d.busy {
                label("正在运行…", "Running…")
            } else if !d.output.is_empty() {
                label("（空字符串）", "(Empty string)")
            } else {
                label("运行后在这里查看结果", "The result will appear here")
            };
            div()
                .flex_1()
                .py(px(8.))
                .px(px(11.))
                .text_color(cx.theme().muted_foreground)
                .child(message)
        } else {
            div().flex_1().min_h_0().px(px(4.)).child(self.output())
        };
        row()
            .flex_1()
            .min_h(px(100.))
            .items_stretch()
            .gap(px(11.))
            .child(
                paper(cx).flex_1().child(left).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px(px(4.))
                        .capture_action(cx.listener(
                            |this, _: &gpui_component::input::Copy, w, cx| {
                                this.copy_input(false, w, cx)
                            },
                        ))
                        .capture_action(cx.listener(
                            |this, _: &gpui_component::input::Cut, w, cx| {
                                this.copy_input(true, w, cx)
                            },
                        ))
                        .child(
                            Textarea::new(&script.input)
                                .readonly(d.trimmed)
                                .appearance(false)
                                .bordered(false)
                                .w_full()
                                .h(relative(1.)),
                        ),
                ),
            )
            .child(paper(cx).flex_1().child(right).child(result).when(
                d.shortened && !self.expanded,
                |view| {
                    view.child(
                        div()
                            .px(px(10.))
                            .pb(px(6.))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(label(
                                "预览开头 · 复制和贴屏使用全文",
                                "Preview · Copy and Pin use the full result",
                            )),
                    )
                },
            ))
    }

    pub(super) fn open_page(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if page == Page::Definitions {
            self.definitions = Some(DefinitionEditor::new(&self.data.definitions, w, cx));
        }
        self.page = page;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    pub(super) fn dismiss(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Changes {
            self.script_command(ScriptCommand::Resolve(Resolution::Cancel), cx);
        }
        self.page = Page::Main;
        self.definitions = None;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn dialog(&self, cx: &mut Context<Self>) -> Div {
        let title = match self.page {
            Page::Definitions => label("脚本参数", "Script parameters"),
            Page::Help => label("编写 JavaScript 函数体", "Write a JavaScript function body"),
            Page::Delete => label("删除脚本？", "Delete script?"),
            Page::Changes => label("保存脚本修改？", "Save script changes?"),
            Page::Parameters => label("试运行参数", "Run with parameters"),
            Page::Main => "",
        };
        let mut card = paper(cx)
            .max_h(relative(0.93))
            .w(px(486.))
            .p(px(16.))
            .gap(px(14.))
            .shadow(style::lift(cx, true))
            .child(
                row()
                    .child(flex_text(title).font_weight(FontWeight::SEMIBOLD))
                    .child(
                        tool("dismiss", IconName::X, label("关闭", "Close"))
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    ),
            );
        let mut actions = row().justify_end();
        match self.page {
            Page::Changes => {
                card = card.child(
                    stack()
                        .gap(px(6.))
                        .child(flex_text(self.data.title.clone()))
                        .child(div().text_color(cx.theme().muted_foreground).child(label(
                            "放弃修改后，未保存的内容将丢失。",
                            "Discarding changes will lose your unsaved edits.",
                        ))),
                );
                actions = actions
                    .child(
                        Button::new("discard-script")
                            .small()
                            .ghost()
                            .label(label("放弃修改", "Discard Changes"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.script_command(ScriptCommand::Resolve(Resolution::Discard), cx)
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-script")
                            .small()
                            .ghost()
                            .label(label("取消", "Cancel"))
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    )
                    .child(
                        Button::new("save-script")
                            .small()
                            .primary()
                            .label(label("保存", "Save"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.script_command(ScriptCommand::Resolve(Resolution::Save), cx)
                            })),
                    );
            }
            Page::Parameters => {
                card = card.child(
                    div()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .child(self.parameters(cx)),
                );
                actions = actions.child(
                    Button::new("run-with-args")
                        .primary()
                        .small()
                        .label(label("运行", "Run"))
                        .on_click(cx.listener(|s, _, _, cx| s.run(cx))),
                );
            }
            Page::Help => {
                card=card.child(label("用 input 读取原文，params.标识 读取参数。开关为布尔值，其他为字符串。通过 return 返回字符串。",
                    "Read the source from input and parameters from params.key. Switches are booleans. Other values are strings. Return a string."))
                    .child(div().bg(style::canvas(cx)).rounded(px(9.)).p(px(12.)).font_family(cx.theme().mono_font_family.clone())
                        .child("base64.encode(input)    base64.decode(input)\njson.format(input)      json.compact(input)"))
                    .child(div().text_color(cx.theme().muted_foreground).child(label("脚本最多 128 KiB，输入（含参数）和输出各最多 4 MiB。运行限时 3 秒。",
                        "Scripts may use up to 128 KiB. Input including parameters and output are limited to 4 MiB each. Time limit is 3 seconds.")));
            }
            Page::Delete => {
                card = card.child(flex_text(self.data.title.clone()));
                actions = actions
                    .child(
                        Button::new("cancel-delete")
                            .ghost()
                            .small()
                            .label(label("取消", "Cancel"))
                            .on_click(cx.listener(|s, _, w, cx| s.dismiss(w, cx))),
                    )
                    .child(
                        Button::new("remove")
                            .danger()
                            .small()
                            .label(label("删除", "Delete"))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.script_command(ScriptCommand::Remove, cx);
                                s.dismiss(w, cx);
                            })),
                    );
            }
            Page::Definitions => return self.definition_dialog(card, cx),
            Page::Main => {}
        }
        card.child(actions)
    }

    pub(super) fn script_view(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let Some(script) = &self.script else {
            return div();
        };
        let mut controls = row().h(px(36.)).flex_shrink_0();
        if d.actionable {
            controls = controls.child(
                self.copy_pin(style::capsule(cx))
                    .when(
                        !d.unsaved && !d.busy && !d.reread && !d.answer.is_empty(),
                        |row| {
                            row.child(self.action(
                                "note",
                                IconName::NotebookPen,
                                label("保存为笔记", "Save as note"),
                            ))
                        },
                    )
                    .when(!d.answer.is_empty(), |row| {
                        row.child(self.action(
                            "qr",
                            IconName::QrCode,
                            label("生成二维码", "Create QR code"),
                        ))
                        .child(self.action(
                            "ai",
                            IconName::Sparkles,
                            label("交给 AI", "Send to AI"),
                        ))
                    }),
            );
        }
        controls = controls.child(div().flex_1());
        if d.unsaved {
            controls = controls
                .child(self.action(
                    "checkpoint",
                    IconName::Save,
                    label("重试保存", "Retry saving"),
                ))
                .child(self.action(
                    "discardSave",
                    IconName::Trash,
                    label("放弃保存", "Discard pending save"),
                ));
        } else if d.reread {
            controls = controls.child(self.action(
                "reread",
                IconName::RotateCcw,
                label("重新读取  ⌘R", "Read again  ⌘R"),
            ));
        } else if d.busy {
            controls = controls.child(Spinner::new().small());
            if !d.actionable {
                controls =
                    controls.child(self.action("stop", IconName::Square, label("停止", "Stop")));
            }
        } else {
            controls = controls.child(
                Button::new("run-script")
                    .primary()
                    .small()
                    .icon(IconName::Play)
                    .label(if d.dirty || !d.saved {
                        label("试运行", "Test run")
                    } else {
                        label("运行", "Run")
                    })
                    .tooltip(label("运行  ⌘↩", "Run  ⌘↩"))
                    .disabled(!d.enabled)
                    .on_click(cx.listener(|s, _, _, cx| s.run(cx))),
            );
        }
        let mut view = stack()
            .relative()
            .flex_1()
            .px(px(17.))
            .pb(px(14.))
            .gap(px(11.))
            .child(self.script_controls(cx))
            .child(self.source(script, cx))
            .child(self.io(script, cx))
            .child(controls);
        if self.page != Page::Main {
            view = view.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(black().opacity(0.13))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.dialog(cx)),
            );
        }
        if !d.issue.is_empty() && !self.issue_hidden {
            view = view.child(
                row()
                    .absolute()
                    .left(px(22.))
                    .right(px(22.))
                    .bottom(px(55.))
                    .occlude()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(10.))
                    .shadow(style::lift(cx, true))
                    .bg(style::paper(cx))
                    .child(
                        div()
                            .flex_1()
                            .text_color(cx.theme().danger)
                            .max_h(px(80.))
                            .overflow_y_scrollbar()
                            .child(d.issue.clone()),
                    )
                    .child(
                        tool("hide-error", IconName::X, label("关闭提示", "Dismiss")).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.issue_hidden = true;
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        view
    }
}
