//! Ordered batch edits are local to the sheet, independent of changes to the
//! main list. Commands contain the frozen session and record IDs, never rows.
mod routing;
use super::*;
use andthen_core::browse::batch::{self, SEPARATORS, Submission};
pub(crate) use routing::{Request, begin, route};
use std::rc::Rc;

use andthen_application::BatchRecord as Record;
type Fragment = (SharedString, std::ops::Range<usize>);

#[derive(Default)]
pub(super) struct Snapshot {
    pub id: String,
    mode: String,
    title: String,
    detail: String,
    warning: String,
    target: String,
    confirmation: Option<uuid::Uuid>,
    targets: HashMap<String, String>,
    ineligible: Vec<String>,
    blocked: bool,
    complete: HashMap<String, String>,
    errors: HashMap<String, String>,
    busy: bool,
    more: bool,
    directory: bool,
    message: String,
    revision: String,
    saved: String,
    strip: strip::StripSnapshot,
}
impl super::Snapshot {
    /// The application owns the sole sheet, including pending destructive
    /// confirmations. The frozen merge owns its own menu lease.
    pub(crate) fn project_batch(&mut self) {
        let Some(app) = andthen_application::workspace::DesktopWorkspace::application() else {
            return;
        };
        let Some((id, mode, directory)) = app.batch.current(&app.removals) else {
            return;
        };
        let strip = app
            .batch
            .menu(&id)
            .map(|projection| strip::StripSnapshot::new(id.clone(), projection))
            .unwrap_or_default();
        let title = match mode.as_str() {
            "merge" => label("合并文本", "Merge text"),
            "ai" => label("多图发送", "Send multiple images"),
            "tag" => label("添加标签", "Add tags"),
            "export" => label("导出图片", "Export images"),
            _ => "",
        };
        self.sheet = Snapshot {
            strip,
            id,
            mode,
            directory,
            title: title.into(),
            ..Default::default()
        };
    }
}

impl super::Library {
    /// Worker progress and removal pagination stay in the active GPUI sheet.
    pub(crate) fn refresh_batch(&mut self, id: &str, w: &mut Window, cx: &mut App) {
        if self.data.sheet.id != id {
            return;
        }
        let mut frame = super::Snapshot::default();
        frame.project_batch();
        if frame.sheet.id != id {
            // Finishing the previous batch may admit a pending removal.
            // A sheet switch also changes the parent view and keyboard focus.
            routes::schedule(andthen_application::library::Work::Project);
            return;
        }
        self.sheet.update(cx, |sheet, cx| {
            sheet.apply(frame.sheet, w, cx);
        });
    }
}

pub(super) struct Sheet {
    data: Snapshot,
    records: Vec<Record>,
    review: Option<Task<()>>,
    impact: String,
    review_failed: bool,
    order: Vec<usize>,
    index: usize,
    revision: u64,
    tags: Entity<InputState>,
    reading: Entity<TextareaState>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}
impl Sheet {
    pub fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let tags = cx.new(|cx| {
            InputState::new(w, cx).placeholder(label(
                "添加标签，多个标签用逗号分隔",
                "Tags, separated by commas",
            ))
        });
        crate::lifecycle::watch_library_input(&tags, InputState::is_composing, cx);
        cx.subscribe_in(&tags, w, |_, _, _: &InputEvent, _, cx| cx.notify())
            .detach();
        let reading = cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true).rows(4));
        Self {
            data: Snapshot::default(),
            records: vec![],
            review: None,
            impact: String::new(),
            review_failed: false,
            order: vec![],
            index: 0,
            revision: 0,
            tags,
            reading,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }
    pub fn apply(&mut self, mut data: Snapshot, w: &mut Window, cx: &mut Context<Self>) {
        if data.mode == "ai"
            && let Some(book) = andthen_application::ai::service::Book::desktop()
        {
            data.target = book
                .targets(crate::english())
                .into_iter()
                .find(|m| m.selected)
                .map(|m| format!("{} · {}", m.label, m.capability))
                .unwrap_or_default();
        }
        let new = data.id != self.data.id;
        if !new && data.id.is_empty() {
            return;
        }
        if new {
            self.index = 0;
            self.revision = 0;
            self.order.clear();
            self.records.clear();
            self.review = None;
            self.impact.clear();
            self.review_failed = false;
            self.scroll = ScrollHandle::new();
            self.tags.update(cx, |f, cx| f.set_value("", w, cx));
            self.reading.update(cx, |f, cx| f.set_value("", w, cx));
            if data.mode == "tag" {
                self.tags.update(cx, |f, cx| f.focus(w, cx))
            } else if !data.id.is_empty() {
                w.focus(&self.focus, cx)
            }
        }
        if !matches!(data.mode.as_str(), "" | "clear" | "delete") {
            self.data = data;
            self.update_status();
            self.drive(cx);
            if new {
                self.refresh(w, cx)
            }
            cx.notify();
            return;
        }
        if matches!(data.mode.as_str(), "clear" | "delete") {
            if let Some(summary) = andthen_application::workspace::DesktopWorkspace::application()
                .and_then(|app| {
                    app.removals
                        .summary(data.id.parse().ok()?, crate::english())
                })
            {
                data.title = summary.title;
                data.warning = summary.warning;
                data.detail = summary.detail;
            }
            let current = andthen_application::workspace::DesktopWorkspace::application()
                .and_then(|app| app.batch.status(&data.id));
            data.busy = current.is_none_or(|s| s.0);
            data.more = current.is_some_and(|s| s.1);
            if self.review.is_none()
                && let Some(page) = current.and_then(|s| s.2)
            {
                let token = data.id.clone();
                let en = crate::english();
                let start = page.start;
                let end = page.end;
                let review = andthen_application::workspace::DesktopWorkspace::application()
                    .and_then(|app| app.removals.review(&data.id, app.store()?))
                    .filter(|_| self.records.len() == start);
                self.review = Some(cx.spawn(async move |weak, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let review = review.ok_or(-1)?;
                            let labels = review.labels(start, end, en)?;
                            if labels.len() != end - start {
                                return Err(-2);
                            }
                            let impact = if start == 0 {
                                Some(review.impact(en)?)
                            } else {
                                None
                            };
                            Ok::<_, i32>((labels, impact))
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        if this.data.id != token {
                            return;
                        }
                        this.review = None;
                        let more = andthen_application::workspace::DesktopWorkspace::application()
                            .and_then(|app| app.batch.finish_page(page, result.is_ok()));
                        this.data.busy = more.is_none();
                        this.data.more = more.unwrap_or(false);
                        this.review_failed = result.is_err() || more.is_none();
                        if more.is_none() {
                            cx.notify();
                            return;
                        }
                        if let Ok((rows, impact)) = result {
                            if let Some(detail) = impact {
                                this.impact = detail;
                            }
                            this.records
                                .extend(rows.into_iter().map(|(id, title)| Record {
                                    id,
                                    title,
                                    tag: String::new(),
                                    text: Default::default(),
                                    problem: String::new(),
                                }));
                            this.order = (0..this.records.len()).collect();
                        }
                        cx.notify();
                    });
                }));
            }
        }
        self.data = data;
        if new && !self.data.id.is_empty() {
            self.refresh(w, cx)
        }
        cx.notify()
    }
    fn update_status(&mut self) {
        let Some(view) = andthen_application::workspace::DesktopWorkspace::application()
            .and_then(|app| app.batch.view(&self.data.id))
        else {
            return;
        };
        if let Some(records) = view.records {
            self.records = records;
            self.order = (0..self.records.len()).collect();
        }
        self.data.confirmation = view.confirmation;
        self.data.targets = view.targets;
        self.data.ineligible = view.ineligible;
        self.data.blocked = view.blocked;
        self.data.busy = view.busy;
        self.data.revision = view.revision;
        self.data.saved = view.saved;
        self.data.complete = view.complete;
        self.data.errors = view.errors;
        self.data.message = view.message;
    }

    fn drive(&mut self, cx: &mut Context<Self>) {
        if self.review.is_some() {
            return;
        }
        let token = self.data.id.clone();
        let Some(app) = andthen_application::workspace::DesktopWorkspace::application() else {
            return;
        };
        let save = app.batch.take_save(&token);
        let work = app.batch.take_work(&token);
        if save.is_none() && work.is_none() {
            return;
        }
        self.review = Some(cx.spawn(async move |weak, cx| {
            let result = if let Some(save) = save {
                Some(save.await)
            } else {
                cx.background_executor()
                    .spawn(async move { work?.execute() })
                    .await
            };
            let _ = weak.update(cx, |this, cx| {
                if this.data.id != token {
                    return;
                }
                this.review = None;
                let Some(more) = result.and_then(|result| {
                    andthen_application::workspace::DesktopWorkspace::application()?
                        .batch
                        .finish_work(result)
                }) else {
                    return;
                };
                this.update_status();
                if more {
                    this.drive(cx)
                } else {
                    routes::batch("batch.finished", &token, None, None)
                }
                cx.notify();
            });
        }));
    }
    fn refresh(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.revision += 1;
        if self.data.mode == "merge" {
            let text = batch::merged(
                self.order.iter().map(|&i| self.records[i].text.as_ref()),
                SEPARATORS[self.index],
            );
            self.reading.update(cx, |f, cx| f.set_value(text, w, cx));
        }
        cx.notify()
    }
    pub fn editor(&self, w: &Window, cx: &App) -> Option<Entity<InputState>> {
        (self.data.mode == "tag"
            && self.data.complete.is_empty()
            && !self.data.busy
            && self.tags.focus_handle(cx).is_focused(w))
        .then(|| self.tags.clone())
    }
    fn ordered(&self) -> bool {
        matches!(self.data.mode.as_str(), "ai" | "merge")
    }
    fn removing(&self) -> bool {
        matches!(self.data.mode.as_str(), "delete" | "clear")
    }
    fn pending(&self) -> usize {
        self.order
            .iter()
            .filter(|&&i| {
                let r = &self.records[i];
                r.problem.is_empty()
                    && !self.data.ineligible.contains(&r.id)
                    && !self.data.complete.contains_key(&r.id)
            })
            .count()
    }
    fn tag_list(&self, cx: &App) -> Vec<String> {
        batch::tags(&self.tags.read(cx).value())
    }
    fn submit(&self, cx: &App) -> bool {
        !self.data.busy
            && !self.data.blocked
            && batch::ready(
                &self.data.mode,
                self.order.len(),
                self.pending(),
                self.order
                    .iter()
                    .any(|&i| self.data.errors.contains_key(&self.records[i].id)),
                self.data.mode != "tag"
                    || (!self.tag_list(cx).is_empty() && !self.tags.read(cx).is_composing()),
            )
    }
    fn payload(&self, cx: &App) -> Option<Submission> {
        if self.removing() {
            return None;
        }
        Some(Submission {
            confirmation: self.data.confirmation,
            ids: self
                .order
                .iter()
                .map(|&i| self.records[i].id.parse().ok())
                .collect::<Option<_>>()?,
            separator: SEPARATORS[self.index].into(),
            tags: self.tag_list(cx),
            revision: self.revision.to_string(),
            command: None,
        })
    }

    // Only a valid, collapsed caret means the whole preview. A menu can
    // outlive the ordering or separator that produced its submission.
    pub(super) fn preview_selection(
        &self,
        id: &str,
        revision: &str,
        cx: &App,
    ) -> Result<Option<Fragment>, ()> {
        if self.data.mode != "merge"
            || self.data.id != id
            || self.revision.to_string() != revision
            || !self.submit(cx)
        {
            return Err(());
        }
        let field = self.reading.read(cx);
        let ranges = field.selections();
        let [(range, _)] = ranges.as_slice() else {
            return Err(());
        };
        let text = field.text();
        if field.is_composing()
            || range.start > range.end
            || range.end > text.len()
            || !text.is_char_boundary(range.start)
            || !text.is_char_boundary(range.end)
        {
            return Err(());
        }
        if range.is_empty() {
            return Ok(None);
        }
        if !field.is_copyable() {
            return Err(());
        }
        Ok(Some((field.value(), range.clone())))
    }

    fn copy_fragment(&self, id: &str, revision: &str, w: &mut Window, cx: &mut App) {
        cx.stop_propagation();
        if self.data.busy {
            return crate::feedback::show(
                label(
                    "请等待本次操作完成后再复制。",
                    "Wait for the current operation to finish before copying.",
                )
                .into(),
                cx,
            );
        }
        if !self.reading.read(cx).is_copyable() {
            return;
        }
        if let Ok(Some(fragment)) = self.preview_selection(id, revision, cx)
            && let Some(payload) = self.payload(cx)
        {
            routes::batch("batch.copy", id, Some(payload), Some(fragment));
        } else {
            crate::platform::show_copy(None, w, cx);
        }
    }

    fn primary(&self) -> (&'static str, String) {
        match self.data.mode.as_str() {
            "tag" => (
                "batch.tag",
                if crate::english() {
                    format!("Tag {} items", self.pending())
                } else {
                    format!("添加至 {} 条", self.pending())
                },
            ),
            "merge" => ("batch.copy", label("复制", "Copy").into()),
            "ai" => ("batch.ai", label("继续到 AI…", "Continue to AI…").into()),
            "export" if self.data.confirmation.is_some() => (
                "batch.confirm",
                if crate::english() {
                    format!("Export {} images", self.pending())
                } else {
                    format!("确认导出 {} 张", self.pending())
                },
            ),
            "export" => (
                "batch.export",
                label("选择导出目录…", "Choose folder…").into(),
            ),
            _ => (
                "batch.delete",
                if self.data.mode == "clear" {
                    label("清空全部", "Clear all")
                } else {
                    label("删除", "Delete")
                }
                .into(),
            ),
        }
    }
    pub(super) fn keyboard(&self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.tags.read(cx).is_composing() {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "escape" || key == "w" && event.keystroke.modifiers.platform {
            if batch::allows_close(&self.data.mode, self.data.busy) {
                routes::batch("batch.cancel", &self.data.id, None, None)
            }
            cx.stop_propagation();
        } else if key == "enter" && !event.keystroke.modifiers.modified() {
            if self.submit(cx)
                && !event.is_held
                && let Some(payload) = self.payload(cx)
            {
                routes::batch(self.primary().0, &self.data.id, Some(payload), None)
            }
            cx.stop_propagation();
        }
    }
    fn item(&self, i: usize, r: &Record, cx: &Context<Self>) -> Div {
        let busy = self.data.busy;
        let done = self.data.complete.get(&r.id);
        let issue = self.data.errors.get(&r.id);
        let mut row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(style::edge(cx))
            .child(
                div()
                    .min_w(px(20.))
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child((i + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(r.title.clone()))
                    .when_some(self.data.targets.get(&r.id), |d, path| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(cx.theme().muted_foreground)
                                .line_clamp(3)
                                .child(path.clone()),
                        )
                    })
                    .when_some(
                        done.or(issue).or({
                            if !r.problem.is_empty() {
                                Some(&r.problem)
                            } else if !r.tag.is_empty() {
                                Some(&r.tag)
                            } else {
                                None
                            }
                        }),
                        |d, msg| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(if done.is_some() {
                                        cx.theme().success
                                    } else if issue.is_some() || !r.problem.is_empty() {
                                        cx.theme().warning
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .line_clamp(2)
                                    .child(msg.clone()),
                            )
                        },
                    ),
            );
        if self.removing() {
            return row;
        }
        if self.ordered() {
            for (op, up, icon, title) in [
                ("up", true, IconName::ChevronUp, label("上移", "Move up")),
                (
                    "down",
                    false,
                    IconName::ChevronDown,
                    label("下移", "Move down"),
                ),
            ] {
                let to = if up {
                    i.saturating_sub(1)
                } else {
                    (i + 1).min(self.order.len() - 1)
                };
                row = row.child(
                    crate::overlay::tool((op, i), icon, title)
                        .disabled(busy || to == i)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if !s.data.busy && s.order.len() > i.max(to) {
                                s.order.swap(i, to);
                                s.refresh(w, cx)
                            }
                        })),
                );
            }
        }
        if done.is_none() && self.data.confirmation.is_none() {
            row = row.child(
                crate::overlay::tool(
                    ("unbatch", i),
                    IconName::CircleX,
                    label("从本批移除", "Remove from batch"),
                )
                .disabled(busy)
                .on_click(cx.listener(move |s, _, w, cx| {
                    if !s.data.busy && i < s.order.len() {
                        s.order.remove(i);
                        s.refresh(w, cx)
                    }
                })),
            )
        }
        row
    }
    fn footer(&self, width: f32, cx: &Context<Self>) -> Div {
        let d = &self.data;
        let (op, title) = self.primary();
        let id = d.id.clone();
        let payload = self.payload(cx).map(Rc::new);
        let ready = payload.is_some() && self.submit(cx);
        let cancel = id.clone();
        let mut bar = div().flex().items_center().gap_2().flex_shrink_0().child(
            tool("batch.cancel", IconName::X, label("关闭", "Close"))
                .disabled(!batch::allows_close(&d.mode, d.busy))
                .on_click(move |_, _, _| routes::batch("batch.cancel", &cancel, None, None)),
        );
        if d.mode == "merge"
            && ready
            && let Some(payload) = &payload
        {
            bar = bar.child(strip::render_batch(
                &d.strip,
                payload.clone(),
                cx,
                width - 208.,
            ));
        }
        bar = bar.child(div().flex_1());
        if d.confirmation.is_some() {
            let key = id.clone();
            let value = payload.clone();
            bar = bar.child(
                Button::new("change-folder")
                    .small()
                    .label(label("更换目录…", "Change folder…"))
                    .disabled(d.busy)
                    .on_click(move |_, _, _| {
                        routes::batch("batch.export", &key, value.as_deref().cloned(), None)
                    }),
            );
        }
        if d.directory || d.mode == "merge" {
            let (extra, title, disabled) = if d.directory {
                ("batch.directory", label("显示目录", "Show folder"), d.busy)
            } else {
                (
                    "batch.note",
                    label("存笔记", "Save note"),
                    !ready || d.saved == self.revision.to_string(),
                )
            };
            let key = id.clone();
            let body = payload.clone();
            bar = bar.child(
                Button::new(extra)
                    .small()
                    .label(title)
                    .disabled(disabled)
                    .on_click(move |_, _, _| {
                        routes::batch(extra, &key, body.as_deref().cloned(), None)
                    }),
            );
        }
        bar.child(
            Button::new(op)
                .small()
                .label(title)
                .when(self.removing(), |b| {
                    b.danger().disabled(
                        d.busy
                            || self.review.is_some()
                            || self.review_failed
                            || !d.message.is_empty(),
                    )
                })
                .when(!self.removing(), |b| b.primary().disabled(!ready))
                .on_click(move |_, _, _| routes::batch(op, &id, payload.as_deref().cloned(), None)),
        )
    }
}
impl Render for Sheet {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let d = &self.data;
        let bounds = w.viewport_size();
        let width = (f32::from(bounds.width) - 88.).clamp(308., 572.);
        let height =
            (f32::from(bounds.height) - 50.).min(if d.mode == "merge" { 540. } else { 454. });
        let mut head = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .child(d.title.clone()),
            )
            .when(!self.removing(), |d| {
                d.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(self.order.len().to_string()),
                )
            })
            .child(div().flex_1())
            .when(d.busy, |d| d.child(Spinner::new().small()));
        if matches!(d.mode.as_str(), "export" | "ai") {
            head = head.child(
                tool(
                    "inspect",
                    IconName::RefreshCw,
                    label("重新检查图片卷", "Recheck volumes"),
                )
                .disabled(d.busy)
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(payload) = s.payload(cx) {
                        routes::batch("batch.inspect", &s.data.id, Some(payload), None);
                    }
                })),
            );
        }
        let mut body = div()
            .relative()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap_3()
            .w(px(width))
            .h(px(height))
            .max_w(relative(0.96))
            .max_h(relative(0.96))
            .p_4()
            .rounded(px(18.))
            .border_1()
            .border_color(style::edge(cx))
            .bg(style::canvas(cx))
            .shadow(style::lift(cx, true))
            .child(head);
        if self.removing() {
            body=body.when(!d.warning.is_empty(),|el|el.child(d.warning.clone()))
                .child(div().text_color(cx.theme().muted_foreground).child(label("将同时移除这些记录的标签、收藏与使用时间线。无法撤销。",
                  "Tags, favorites and usage history will also be removed. This cannot be undone.")));
        } else if d.mode == "tag" {
            body = body.child(Input::new(&self.tags).disabled(d.busy || !d.complete.is_empty()));
        } else if d.mode == "ai" {
            body = body
                .when(!d.target.is_empty(), |el| {
                    el.child(div().truncate().child(d.target.clone()))
                })
                .child(div().text_color(cx.theme().muted_foreground).child(label(
                    "在对话中选择模板和模型，按下方顺序一次发送全部图片。",
                    "Choose a template and model in chat. All images will be sent in this order.",
                )));
        }
        body = body.child(
            div()
                .id("batch-list")
                .flex_1()
                .min_h_0()
                .rounded(px(11.))
                .bg(style::paper(cx))
                .border_1()
                .border_color(style::edge(cx))
                .px_2()
                .track_scroll(&self.scroll)
                .overflow_y_scroll()
                .children(
                    self.order
                        .iter()
                        .enumerate()
                        .map(|(i, &key)| self.item(i, &self.records[key], cx)),
                )
                .when(d.more, |el| {
                    el.child(
                        Button::new("load")
                            .small()
                            .ghost()
                            .label(label("载入更多", "Load more"))
                            .disabled(d.busy)
                            .on_click(cx.listener(|s, _, _, _| {
                                routes::batch("batch.more", &s.data.id, None, None)
                            })),
                    )
                }),
        );
        if d.mode == "merge" {
            body = body.child(
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(label("分隔符", "Separator"))
                    .children(
                        [
                            label("空一行", "Blank line"),
                            label("换行", "New line"),
                            label("空格", "Space"),
                            label("无", "None"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(i, title)| {
                            Button::new(("separator", i))
                                .small()
                                .label(title)
                                .disabled(d.busy)
                                .when(self.index == i, |b| b.primary())
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if s.index != i {
                                        s.index = i;
                                        s.refresh(w, cx)
                                    }
                                }))
                        }),
                    ),
            );
            if self.pending() == self.order.len() && !self.order.is_empty() {
                let id = self.data.id.clone();
                let revision = self.revision.to_string();
                body = body.child(
                    div()
                        .child(
                            Textarea::new(&self.reading)
                                .h(px(104.))
                                .readonly(true)
                                .aria_label(label("预览", "Preview")),
                        )
                        .capture_action(cx.listener(
                            move |sheet, _: &gpui_component::input::Copy, w, cx| {
                                sheet.copy_fragment(&id, &revision, w, cx);
                            },
                        )),
                );
            }
        }
        if self.review_failed {
            body = body.child(div().text_color(cx.theme().danger).child(label(
                "核对失败，请关闭后重试。",
                "Verification failed. Close and retry.",
            )));
        }
        if !d.detail.is_empty() || !self.impact.is_empty() {
            body = body.child(
                div()
                    .id("summary")
                    .max_h(px(94.))
                    .overflow_y_scrollbar()
                    .child(d.detail.clone())
                    .when(!self.impact.is_empty(), |node| {
                        node.child(div().child(self.impact.clone()))
                    }),
            )
        }
        body = body.child(self.footer(width, cx));
        let feedback = if !d.message.is_empty()
            && (d.revision == self.revision.to_string() || self.removing())
        {
            d.message.as_str()
        } else if !self.removing() && self.pending() + d.complete.len() < self.order.len() {
            if self.ordered() {
                label("请先移除不适用的条目。", "Remove incompatible items first.")
            } else {
                label(
                    "将跳过不适用的记录，结果逐条显示。",
                    "Incompatible items will be skipped.",
                )
            }
        } else {
            ""
        };
        if !feedback.is_empty() {
            body = body.child(
                div()
                    .absolute()
                    .bottom(px(58.))
                    .left_3()
                    .right_3()
                    .flex()
                    .justify_center()
                    .child(style::capsule(cx).px_3().py_2().child(feedback.to_owned())),
            );
        }
        div()
            .size_full()
            .bg(black().opacity(0.18))
            .flex()
            .items_center()
            .justify_center()
            .child(body)
    }
}
