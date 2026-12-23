use super::*;
use andthen_application::input::{ClipboardFrame, QuickCommand, QuickEffect};
use std::rc::{Rc, Weak};

/// Menu popovers borrow this exact preview. Replacing the page, timeline
/// event or action projection retires outstanding clicks, even in submenus.
pub(super) struct Bound {
    owner: u64,
    command: QuickCommand,
    consumed: std::cell::Cell<bool>,
}
impl Preview {
    pub(super) fn bind(&mut self, owner: u64, old: Option<&Self>) {
        let Some(token) = self.frame else { return };
        let Some(frame) = ClipboardFrame::get(token) else {
            return;
        };
        let command = frame.toolbar(token, self.format == "original");
        let menu = command.menu();
        self.actions = menu.buttons(crate::english());
        self.pinned = menu.pinned();
        self.target = old
            .filter(|p| p.id == self.id && p.frame == self.frame && p.format == self.format)
            .and_then(|p| p.target.clone())
            .filter(|target| target.command.menu().lease == menu.lease)
            .or_else(|| {
                Some(Rc::new(Bound {
                    owner,
                    command,
                    consumed: Default::default(),
                }))
            });
    }
    pub(super) fn preview_action(
        &self,
        t: u64,
        op: &'static str,
        icon: I,
        title: &'static str,
    ) -> Button {
        let mut item = Item::new(op, title, &self.id);
        item.bind(self.target.as_ref());
        tool(op, icon, title).on_click(move |_, w, cx| item.execute(t, w, cx))
    }
    pub(super) fn reveal_button(&self, t: u64, index: usize) -> Button {
        let mut item = Item::new("reveal", "", &self.id);
        item.value = index.to_string();
        item.bind(self.target.as_ref());
        tool(
            ("reveal", index),
            I::FolderOpen,
            if cfg!(windows) {
                tr("在文件资源管理器中显示", "Show in File Explorer")
            } else {
                tr("在 Finder 中显示", "Show in Finder")
            },
        )
        .on_click(move |_, w, cx| item.execute(t, w, cx))
    }
    pub(super) fn copy_button(&self, t: u64) -> Button {
        let mut item = Item::new("copy", "", &self.id);
        item.bind(self.target.as_ref());
        Button::new("copy")
            .small()
            .label(tr("仅复制", "Copy only"))
            .on_click(move |_, w, cx| item.execute(t, w, cx))
    }
}
impl Bound {
    fn process(self: &Rc<Self>, shortcut: Option<String>, cx: &mut App) {
        if !self.command.current() || self.consumed.replace(true) {
            return;
        }
        let Some((owner, quick)) = active::owner(self.owner) else {
            self.consumed.set(false);
            return;
        };
        let source = Rc::downgrade(self);
        // Overflow menus are independent windows. Mount only in the preview
        // that issued this exact command, after releasing the click borrow.
        cx.defer(move |cx| {
            let Some(current) = source.upgrade() else {
                return;
            };
            active::close_menu();
            let _ = owner.update(cx, |_, w, cx| {
                quick.update(cx, |preview, cx| {
                    preview.process(&current, shortcut, w, cx);
                })
            });
            current.consumed.set(false);
        });
    }
    fn finish_pin(source: Weak<Self>, id: String, ok: bool, cx: &mut gpui::AsyncApp) {
        let Some(current) = source.upgrade().filter(|s| s.command.current()) else {
            return;
        };
        if ok {
            send(current.owner, "finishPreview", &id, "");
        } else {
            current.consumed.set(false);
            cx.update(|cx| {
                crate::feedback::show(
                    tr(
                        "贴出失败，请检查内容后重试。",
                        "Could not pin this item. Check it and try again.",
                    )
                    .into(),
                    cx,
                )
            });
        }
    }
    fn run(self: &Rc<Self>, item: &Item, w: &mut Window, cx: &mut App) -> bool {
        use andthen_application::input::output::Receipt;
        use gpui_component::{WindowExt, notification::Notification};
        if item.op == "run" && !item.script {
            self.process(Some(item.value.clone()), cx);
            return true;
        }
        if self.consumed.replace(true) {
            return true;
        }
        let result = self
            .command
            .execute(&item.op, &item.value, crate::english(), |text| {
                crate::platform::publish_output(w, text)
            });
        let close = match result {
            QuickEffect::Platform => {
                self.consumed.set(false);
                return false;
            }
            QuickEffect::Pinning(mounted) => {
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                cx.spawn(async move |cx| {
                    let ok = mounted.recv().await == Ok(true);
                    Self::finish_pin(source, id, ok, cx);
                })
                .detach();
                return true;
            }
            QuickEffect::Opening(opening) => {
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                cx.defer(|_| {
                    active::close_menu();
                });
                cx.spawn(async move |cx| {
                    let accepted = opening.await;
                    let Some(current) = source.upgrade() else {
                        return;
                    };
                    if !current.command.current() {
                        current.consumed.set(false);
                    } else if let Err(error) = accepted {
                        current.consumed.set(false);
                        cx.update(|cx| {
                            crate::feedback::show(crate::operations::error_message(error), cx)
                        });
                    } else {
                        send(current.owner, "finishPreview", &id, "");
                    }
                })
                .detach();
                return true;
            }
            QuickEffect::Video => {
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                let job = self.command.video_job(crate::english());
                cx.spawn(async move |cx| {
                    let result = async {
                        let (job, selection) = cx
                            .background_executor()
                            .spawn(async move { job?() })
                            .await
                            .ok()?;
                        if !source.upgrade()?.command.current() {
                            return None;
                        }
                        let file = crate::playback::review_video(job, cx).await.ok()?;
                        if !source.upgrade()?.command.current() {
                            return None;
                        }
                        let pin = source.upgrade()?.command.pin_video(file, selection)?;
                        Some(pin.mounted().await.is_ok())
                    }
                    .await;
                    Self::finish_pin(source, id, result == Some(true), cx);
                })
                .detach();
                return true;
            }
            #[cfg(target_os = "macos")]
            QuickEffect::Open(text) => {
                let opened = crate::platform::clipboard::open_link(&text);
                if !opened {
                    w.push_notification(
                        Notification::error(tr("无法打开链接。", "Could not open the link.")),
                        cx,
                    );
                }
                opened
            }
            #[cfg(target_os = "macos")]
            QuickEffect::Reveal(path) => {
                if !crate::platform::clipboard::reveal(&path) {
                    w.push_notification(
                        Notification::error(tr("原件不可用", "Original unavailable")),
                        cx,
                    );
                }
                false
            }
            #[cfg(windows)]
            QuickEffect::Reveal(path) => {
                cx.reveal_path(std::path::Path::new(&path));
                false
            }
            #[cfg(windows)]
            QuickEffect::Open(text) => {
                if crate::platform::clipboard::link(&text) {
                    cx.open_url(&text);
                    true
                } else if andthen_core::intelligence::suggest(&text).kind
                    == andthen_core::intelligence::Kind::Email
                {
                    cx.open_url(&format!("mailto:{text}"));
                    true
                } else {
                    w.push_notification(
                        Notification::error(tr("无法打开链接。", "Could not open the link.")),
                        cx,
                    );
                    false
                }
            }
            QuickEffect::CopyPaths(read) => {
                use andthen_application::{input::output::Write, workspace::DesktopWorkspace};
                let Some((window, _)) = active::owner(self.owner) else {
                    self.consumed.set(false);
                    return true;
                };
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                let intent = crate::platform::copy_intent();
                cx.spawn(async move |cx| {
                    let input = cx.background_executor().spawn(async move { read() }).await;
                    let current = || source.upgrade().filter(|c| c.command.current());
                    let receipt = match (input, DesktopWorkspace::application()) {
                        (Ok(input), Some(app)) if current().is_some() => {
                            app.copy_selected_text(&input, |text| {
                                if current().is_none() {
                                    return Write::Failed;
                                }
                                window
                                    .update(cx, |_, w, _| {
                                        crate::platform::publish_output_checked(w, text, intent)
                                    })
                                    .unwrap_or(Write::Failed)
                            })
                            .await
                        }
                        _ => Receipt::Failed,
                    };
                    let Some(owner) = current() else { return };
                    let wrote = matches!(receipt, Receipt::Recording(_) | Receipt::Copied);
                    let _ = window.update(cx, |_, w, cx| {
                        crate::platform::show_copy(Some(receipt), w, cx)
                    });
                    if wrote {
                        send(owner.owner, "finishPreview", &id, "");
                    } else {
                        owner.consumed.set(false);
                    }
                })
                .detach();
                return true;
            }
            QuickEffect::Qr(read) => {
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                cx.spawn(async move |cx| {
                    let input = cx.background_executor().spawn(async move { read() }).await;
                    let Some(current) = source.upgrade().filter(|c| c.command.current()) else {
                        return;
                    };
                    let opening = input
                        .ok()
                        .and_then(|input| cx.update(|cx| crate::qr::receive(input, cx)));
                    drop(current);
                    let accepted = match opening {
                        Some(opening) => opening.accepted().await,
                        None => false,
                    };
                    if let Some(current) = source.upgrade() {
                        if accepted && current.command.current() {
                            send(current.owner, "finishPreview", &id, "");
                        } else {
                            current.consumed.set(false);
                        }
                    }
                })
                .detach();
                return true;
            }
            QuickEffect::Saving(ack) => {
                let source = Rc::downgrade(self);
                let id = item.id.clone();
                cx.spawn(async move |cx| {
                    let saved = ack.receipt().await;
                    if saved.is_ok() {
                        cx.update(|cx| {
                            crate::feedback::show(
                                tr("已保存为笔记。", "Saved as a note.").to_string(),
                                cx,
                            )
                        });
                    }
                    if let Some(current) = source.upgrade() {
                        if !current.command.current() {
                            return;
                        }
                        if let Err(error) = saved {
                            current.consumed.set(false);
                            cx.update(|cx| {
                                crate::feedback::show(error.message(crate::english()), cx)
                            });
                        } else {
                            send(current.owner, "finishPreview", &id, "")
                        }
                    }
                })
                .detach();
                return true;
            }
            QuickEffect::Copied(receipt) => {
                let wrote = matches!(receipt, Receipt::Recording(_) | Receipt::Copied);
                crate::platform::show_copy(Some(receipt), w, cx);
                wrote
            }
            QuickEffect::Stale => {
                w.push_notification(
                    Notification::error(tr(
                        "内容或操作已变化，请重新选择。",
                        "The item or action changed. Select it again.",
                    )),
                    cx,
                );
                false
            }
        };
        if close {
            // The native owner only retires the matching focus/panel lease.
            send(self.owner, "finishPreview", &item.id, "");
        } else {
            self.consumed.set(false);
        }
        true
    }
}

#[derive(Default)]
pub(crate) struct Menu {
    pub(super) picture: Option<Arc<Image>>,
    entries: Vec<Item>,
    text: String,
}
#[derive(Clone, Default)]
struct Item {
    target: Option<Weak<Bound>>,
    title: String,
    op: String,
    id: String,
    value: String,
    checked: bool,
    disabled: bool,
    options: Vec<Item>,
    script: bool,
    image: bool,
}
impl Item {
    fn new(op: &str, title: &str, id: &str) -> Self {
        Self {
            title: title.into(),
            op: op.into(),
            id: id.into(),
            ..Default::default()
        }
    }
    fn bind(&mut self, target: Option<&Rc<Bound>>) {
        self.target = target.map(Rc::downgrade);
        for option in &mut self.options {
            option.bind(target);
        }
    }
    fn execute(&self, t: u64, w: &mut Window, cx: &mut App) {
        if self.disabled {
            return;
        }
        if self.options.is_empty() {
            if let Some(target) = &self.target {
                let Some(current) = target.upgrade() else {
                    return;
                };
                if current.run(self, w, cx) {
                    return;
                }
            }
            send(t, &self.op, &self.id, &self.value)
        } else {
            show(t, &self.options)
        }
    }
    fn menu_row(&self, i: usize, cx: &App) -> Stateful<Div> {
        row()
            .id(("choice", i))
            .h(px(32.))
            .px(px(8.))
            .when(!self.disabled, |d| {
                d.cursor_pointer().hover(|d| d.bg(cx.theme().accent))
            })
            .when(self.disabled, |d| d.text_color(cx.theme().muted_foreground))
            .rounded(px(8.))
            .when(self.op == "clear", |d| d.text_color(cx.theme().danger))
            .child(Icon::new(self.icon()).size(px(15.)))
            .child(div().flex_1().truncate().child(self.title.clone()))
            .when(!self.options.is_empty(), |d| {
                d.child(Icon::new(I::ChevronRight).size(px(12.)))
            })
    }
    fn icon(&self) -> I {
        if self.checked {
            return I::Check;
        }
        match self.op.as_str() {
            "pin" | "pinPaths" => I::Pin,
            "qr" if self.image => I::ScanQrCode,
            "qr" => I::QrCode,
            "ocr" => I::ScanText,
            "note" => I::NotebookPen,
            "chooseScript" => I::Code,
            "run" if self.script => I::Code,
            "chooseAI" | "run" => I::Sparkles,
            "details" => I::ClipboardClock,
            "manage" => I::SlidersHorizontal,
            "literal" | "rgb" => I::Copy,
            "open" => I::ExternalLink,
            "exclude" => I::CircleX,
            "clear" => I::Trash,
            _ => I::ListFilter,
        }
    }
}
// Nested menus occupy separate non-activating platform windows. The native
// host only places them; labels and pending commands stay on the GPUI thread.
// An abandoned window cannot cause an index to target a newer projection.
thread_local! {
    static PENDING:std::cell::RefCell<std::collections::VecDeque<(String,Menu)>>=const{std::cell::RefCell::new(std::collections::VecDeque::new())};
}
fn show(t: u64, entries: &[Item]) {
    show_menu(
        t,
        Menu {
            entries: entries.to_vec(),
            ..Default::default()
        },
    );
}
fn show_menu(t: u64, menu: Menu) {
    let count = menu.entries.len();
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let key = format!("menu.{}", NEXT.fetch_add(1, Ordering::Relaxed));
    PENDING.with_borrow_mut(|queue| {
        if queue.len() >= 8 {
            queue.pop_front();
        }
        queue.push_back((key.clone(), menu));
    });
    send(t, "menu", &count.to_string(), &key)
}
pub(crate) fn resolve(key: &str) -> Menu {
    PENDING
        .with_borrow_mut(|queue| {
            let index = queue.iter().position(|(id, _)| id == key)?;
            queue.remove(index).map(|(_, menu)| menu)
        })
        .unwrap_or_default()
}
fn option(c: &Choice, i: usize, id: &str) -> Item {
    let mut item = Item::new("run", &c.detail, id);
    item.value = i.to_string();
    item.script = c.script;
    item.options = c
        .choices
        .iter()
        .enumerate()
        .map(|(n, choice)| {
            let mut e = Item::new("run", &choice.label, id);
            e.value = format!("{i}:{n}");
            e.script = c.script;
            e.checked = choice.selected;
            if let Some(why) = choice.unavailable {
                e.disabled = true;
                e.title = format!("{} · {}", choice.label, crate::operations::reason(why));
            }
            e
        })
        .collect();
    item
}
fn swatch(p: &Preview) -> Div {
    let color = u32::from_str_radix(p.text.trim_start_matches('#'), 16).unwrap_or_default();
    div()
        .size(px(16.))
        .rounded_full()
        .border_1()
        .border_color(black().opacity(0.12))
        .bg(rgb(color))
}

#[cfg(windows)]
impl Menu {
    pub(crate) fn popup(&self, token: u64, cx: &App) -> Div {
        let back = tool("return-result", I::ChevronLeft, tr("返回", "Back"))
            .on_click(move |_, _, _| send(token, "close", "", ""));
        div()
            .size_full()
            .flex()
            .flex_col()
            .p(px(6.))
            .child(row().h(px(30.)).child(back))
            .child(
                div()
                    .id("readout-menu")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .children(self.entries.iter().cloned().enumerate().map(|(i, entry)| {
                        entry
                            .menu_row(i, cx)
                            .on_click(move |_, w, cx| entry.execute(token, w, cx))
                    })),
            )
    }
}

impl Quick {
    fn process(
        &mut self,
        owner: &Rc<Bound>,
        value: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::operations::{Closed, Panel};
        use andthen_application::workspace::DesktopWorkspace;
        let Some(preview) = self.data.preview.as_ref() else {
            return;
        };
        let Some(frame) = preview.frame else { return };
        if self.processing.is_some()
            || !owner.command.current()
            || !preview
                .target
                .as_ref()
                .is_some_and(|target| Rc::ptr_eq(target, owner))
        {
            return;
        }
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        let token = self.token;
        let id = preview.id.clone();
        let shortcut = value.map(|value| (owner.command.menu(), Some(value)));
        let focus = w.focused(cx);
        let panel = cx.new(|cx| {
            let mut p = Panel::new(
                app.tasks.clone(),
                w,
                cx,
                crate::operations::Host::Popup { token },
            );
            let panel_id = cx.entity_id();
            p.on_transferred(move || {
                if active::processing(token, panel_id) && ClipboardFrame::is_current(frame) {
                    send(token, "finishPreview", &id, "");
                }
            });
            p.open(
                ClipboardFrame::selection_job(frame),
                move || ClipboardFrame::is_current(frame),
                shortcut,
                w,
                cx,
            );
            p
        });
        cx.subscribe_in(&panel, w, |this, panel, _: &Closed, w, cx| {
            if this
                .processing
                .as_ref()
                .is_some_and(|(current, _)| current == panel)
            {
                this.close_processing(w, cx);
            }
        })
        .detach();
        active::expand(token, Some(panel.entity_id()), cx);
        self.processing = Some((panel, focus));
        cx.notify();
    }

    pub(super) fn draw_menu(&self, cx: &Context<Self>) -> Div {
        let t = self.token;
        let mut menu = surface(cx).p(px(6.));
        if self.menu.entries.is_empty() {
            if let Some(i) = &self.image {
                return menu.child(picture(i));
            }
            return menu.child(
                div()
                    .id("receipt")
                    .size_full()
                    .overflow_y_scrollbar()
                    .p(px(8.))
                    .child(self.menu.text.clone()),
            );
        }
        let view = cx.entity();
        menu = menu.child(
            div()
                .id("menu")
                .size_full()
                .overflow_y_scrollbar()
                .children(self.menu.entries.iter().enumerate().map(|(i, entry)| {
                    let view = view.clone();
                    entry.menu_row(i, cx).on_click(move |_, w, cx| {
                        if let Some(e) = view.read(cx).menu.entries.get(i).cloned() {
                            e.execute(t, w, cx)
                        }
                    })
                })),
        );
        menu
    }
    pub(super) fn category(&self) -> Button {
        let t = self.token;
        let entries: Vec<_> = [
            ("all", tr("全部", "All")),
            ("text", tr("文本", "Text")),
            ("image", tr("图片", "Images")),
            ("files", tr("文件", "Files")),
            ("favorites", tr("收藏", "Favorites")),
        ]
        .into_iter()
        .map(|(id, title)| {
            let mut e = Item::new("category", title, id);
            e.checked = id == self.data.category;
            e
        })
        .collect();
        let title = entries
            .iter()
            .find(|e| e.checked)
            .map(|e| e.title.clone())
            .unwrap_or_default();
        Button::new("category")
            .small()
            .label(title)
            .icon(I::ListFilter)
            .on_click(move |_, _, _| show(t, &entries))
    }
    pub(super) fn clear(&self) -> Button {
        let mut entries = vec![];
        if self.data.filtered && !self.data.rows.is_empty() {
            entries.push(Item::new(
                "clear",
                tr("删除当前筛选结果…", "Delete matching items…"),
                "matches",
            ))
        }
        entries.push(Item::new(
            "clear",
            tr("清空全部剪贴板历史…", "Clear all clipboard history…"),
            "all",
        ));
        let t = self.token;
        tool("clear", I::Ellipsis, tr("更多", "More"))
            .disabled(!self.data.filtered && self.data.rows.is_empty())
            .on_click(move |_, _, _| show(t, &entries))
    }

    /// Reserve primary controls first. Only whole actions move to overflow,
    /// so button hit areas and shortcut order stay stable at narrow widths.
    pub(super) fn strip(&self, p: &Preview, width: f32, cx: &Context<Self>) -> Div {
        let t = self.token;
        let special = self.data.mode == "special";
        let history = self.data.mode == "history";
        let files = p.kind == "files";
        let image = p.kind == "image";
        let pin = !files || p.video;
        let mut commands = vec![];
        let mut bar = row().gap(px(3.)).w_full();
        let mut left = width - 32.;
        if special {
            // Keep the first pinned action beside the processing button
            // before giving the remaining width to the preview title.
            let pinned = if p.pinned > 0 {
                p.actions.first().map_or(0., action_width)
            } else {
                0.
            };
            let extent = (width - 166. - pinned).clamp(36., 144.);
            let view = cx.entity();
            bar = bar.child(
                row()
                    .id("receipt")
                    .cursor_pointer()
                    .w(px(extent))
                    .h(px(30.))
                    .rounded(px(8.))
                    .hover(|s| s.bg(cx.theme().accent))
                    .px(px(3.))
                    .child(
                        Icon::new(I::CircleCheck)
                            .size(px(15.))
                            .text_color(cx.theme().primary),
                    )
                    .when(p.suggestion == "color", |d| d.child(swatch(p)))
                    .when_some(self.image.as_ref(), |d, i| {
                        d.child(div().size(px(21.)).child(picture(i)))
                    })
                    .child(div().truncate().child(p.title.clone()))
                    .on_click(move |_, _, cx| {
                        if let Some(p) = &view.read(cx).data.preview {
                            show_menu(
                                t,
                                Menu {
                                    text: p.text.clone(),
                                    picture: view.read(cx).image.clone(),
                                    ..Default::default()
                                },
                            );
                        }
                    }),
            );
            left -= extent + 35.;
        } else if !history {
            bar = bar.child(p.preview_action(t, "copy", I::Copy, tr("复制", "Copy")));
            left -= 32.;
        }
        if let Some(owner) = p.target.as_ref().map(Rc::downgrade) {
            let process = tool(
                "process-quick",
                I::Workflow,
                tr("处理内容", "Process content"),
            )
            .on_click(move |_, _, cx| {
                if let Some(owner) = owner.upgrade() {
                    owner.process(None, cx)
                }
            });
            let slot = row().child(process);
            #[cfg(feature = "operation-probe")]
            let slot = crate::operations::probe::measure(slot, 0, "process-quick");
            bar = bar.child(slot);
            left -= 32.;
        }
        if pin && !history {
            bar = bar.child(p.preview_action(
                t,
                "pin",
                I::Pin,
                if p.video {
                    tr("贴视频", "Pin video")
                } else {
                    tr("贴屏", "Pin")
                },
            ));
            left -= 32.;
        }
        let mut promote = |op: &'static str, title: &'static str, direct: bool| {
            let e = Item {
                image,
                ..Item::new(op, title, &p.id)
            };
            if direct && left >= 32. {
                left -= 32.;
                Some(p.preview_action(t, op, e.icon(), title))
            } else {
                commands.push(e);
                None
            }
        };
        if files {
            if !p.video {
                promote("pinPaths", tr("贴出路径", "Pin paths"), false);
            }
            bar = bar.children(promote("literal", tr("复制路径", "Copy paths"), history));
            promote(
                "chooseAI",
                tr("用 AI 处理路径文本…", "Use AI on paths…"),
                false,
            );
            promote(
                "chooseScript",
                tr("对路径运行脚本…", "Run script on paths…"),
                false,
            );
            promote(
                "qr",
                tr("用路径生成二维码…", "Generate QR from paths…"),
                false,
            );
        } else {
            if image {
                bar = bar
                    .children(promote("ocr", tr("识别文字", "Recognize text"), true))
                    .children(promote("qr", tr("识别二维码", "Read QR code"), true));
            }
            match p.suggestion.as_str() {
                "link" | "mail" => {
                    bar = bar.children(promote(
                        "open",
                        if p.suggestion == "mail" {
                            tr("撰写邮件", "Compose email")
                        } else {
                            tr("打开网址", "Open link")
                        },
                        true,
                    ));
                    promote("literal", tr("复制地址", "Copy address"), false);
                }
                "color" => {
                    if !special {
                        bar = bar.child(swatch(p))
                    }
                    bar = bar.children(promote("rgb", tr("复制 RGB", "Copy RGB"), true));
                    promote("literal", tr("复制 HEX", "Copy HEX"), false);
                }
                _ => {}
            }
            if p.suggestion == "time" {
                bar = bar.child(
                    subtle(cx)
                        .max_w(px(left.clamp(0., 188.)))
                        .truncate()
                        .child(p.suggested.clone()),
                );
                left -= 192.;
            } else if p.suggestion == "color" && !special {
                left -= 20.;
            }
            if special {
                left -= 32.;
            }
            bar = follow_ups(
                bar,
                t,
                (&p.id, p.target.as_ref()),
                &p.actions,
                p.pinned,
                left,
                &mut commands,
            );
            if !image && !history {
                commands.push(Item::new("qr", tr("生成二维码…", "Generate QR…"), &p.id));
                commands.push(Item::new("note", tr("保存为笔记", "Save as note"), &p.id));
            }
        }
        if p.can_disable {
            commands.push(Item::new(
                "exclude",
                tr("在此应用关闭划词气泡", "Disable in this app"),
                &p.id,
            ))
        }
        bar = bar.child(div().flex_1());
        if special {
            bar = bar.child(action(
                t,
                "details",
                I::ClipboardClock,
                tr("历史详情", "History"),
                &p.id,
            ))
        }
        for entry in &mut commands {
            entry.bind(p.target.as_ref());
        }
        bar = bar.child(
            tool("overflow", I::Ellipsis, tr("更多", "More"))
                .on_click(move |_, _, _| show(t, &commands)),
        );
        if special {
            bar = bar.child(action(t, "close", I::X, tr("关闭", "Close"), ""))
        }
        bar
    }
    pub(super) fn bar(&self, width: f32, cx: &Context<Self>) -> Div {
        toolbar(cx).when_some(self.data.preview.as_ref(), |d, p| {
            d.child(self.strip(p, width - 16., cx))
        })
    }
    pub(super) fn peek(&self, width: f32, cx: &Context<Self>) -> Div {
        let s = &self.data;
        let t = self.token;
        let header = row()
            .h(px(30.))
            .flex_shrink_0()
            .child(Icon::new(I::Clipboard).size(px(15.)))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(s.target.clone()),
            )
            .child(
                action(t, "previous", I::ChevronLeft, tr("上一条", "Previous"), "")
                    .disabled(!s.previous),
            )
            .child(subtle(cx).child(s.count.clone()))
            .child(action(t, "more", I::ChevronRight, tr("下一条", "Next"), "").disabled(!s.more))
            .child(action(t, "close", I::X, tr("关闭", "Close"), ""));
        let mut body = row()
            .flex_1()
            .justify_center()
            .bg(style::canvas(cx))
            .rounded(px(10.))
            .px_3()
            .overflow_hidden();
        if let Some(i) = &self.image {
            body = body.child(picture(i))
        } else if let Some(p) = &s.preview {
            body = body
                .when(p.kind == "files", |d| {
                    d.child(Icon::new(I::Files).size(px(22.)))
                })
                .when(p.suggestion == "color", |d| d.child(swatch(p)))
                .when(p.kind == "image", |d| d.child(Spinner::new()))
                .child(
                    div()
                        .flex_1()
                        .line_clamp(4)
                        .line_height(px(19.))
                        .child(p.text.clone()),
                );
        } else if !s.error.is_empty() {
            body = body.child(s.error.clone())
        } else {
            body = body.child(Spinner::new())
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .h(px(148.))
                    .child(surface(cx).p(px(9.)).gap_1().child(header).child(body)),
            )
            .when(s.preview.is_some(), |d| {
                d.child(div().h(px(44.)).child(self.bar(width, cx)))
            })
    }
}

pub(crate) fn action_width(c: &Choice) -> f32 {
    (c.title
        .chars()
        .map(|c| if c.is_ascii() { 8. } else { 14. })
        .sum::<f32>()
        + 42.)
        .clamp(62., 144.)
}

fn follow_ups(
    mut bar: Div,
    t: u64,
    binding: (&str, Option<&Rc<Bound>>),
    actions: &[Choice],
    pinned: usize,
    mut left: f32,
    commands: &mut Vec<Item>,
) -> Div {
    let (id, target) = binding;
    let mut overflow = false;
    for (i, c) in actions.iter().enumerate() {
        let width = action_width(c);
        let mut entry = option(c, i, id);
        entry.bind(target);
        if overflow || i >= pinned.min(4) || left < width {
            overflow = true;
            commands.push(entry);
            continue;
        }
        left -= width;
        let detail = if c.parameter.is_empty() {
            c.detail.clone()
        } else {
            format!("{} · {}", c.detail, c.parameter)
        };
        let button = crate::overlay::floating_button(("run", i), detail)
            .small()
            .ghost()
            .w(px(width - 3.))
            .px(px(5.))
            .flex_shrink_0()
            .h(px(29.))
            .rounded(px(8.))
            .child(
                row()
                    .gap(px(4.))
                    .overflow_hidden()
                    .child(Icon::new(entry.icon()).size(px(14.)))
                    .child(div().text_size(px(13.)).truncate().child(c.title.clone())),
            )
            .on_click(move |_, w, cx| entry.execute(t, w, cx));
        #[cfg(feature = "operation-probe")]
        let button =
            crate::operations::probe::measure(div().child(button), 0, format!("quick-strip-{i}"));
        bar = bar.child(button);
    }
    commands.push(Item::new(
        "chooseAI",
        tr("更多 AI 选项…", "More AI options…"),
        id,
    ));
    commands.push(Item::new(
        "manage",
        tr("管理后续操作…", "Manage follow-ups…"),
        id,
    ));

    bar
}

pub(crate) fn result_strip(t: u64, id: &str, actions: &[Choice], pinned: usize, width: f32) -> Div {
    let mut commands = vec![];
    follow_ups(
        row().gap(px(3.)).flex_1(),
        t,
        (id, None),
        actions,
        pinned,
        width - 32.,
        &mut commands,
    )
    .child(
        tool("overflow", I::Ellipsis, tr("更多", "More"))
            .on_click(move |_, _, _| show(t, &commands)),
    )
}
pub(crate) fn choose_result(t: u64, id: &str, titles: &[String], selected: usize) {
    let items: Vec<_> = titles
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let mut e = Item::new("select", title, id);
            e.value = i.to_string();
            e.checked = i == selected;
            e
        })
        .collect();
    show(t, &items);
}
