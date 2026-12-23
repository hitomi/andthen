//! Widget state stays in GPUI. The application owns the live filter and
//! validates every delayed menu or picker edit against its opening ticket.
use super::label;
use andthen_application::filters::{STATUSES, Seed, Session};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    calendar::Date,
    date_picker::{DatePicker, DatePickerEvent, DatePickerState},
    input::{self, Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    switch::Switch,
};
use gpui_kit_assets::IconName;

struct Choice {
    id: String,
    label: String,
}

impl Choice {
    fn new(id: &str, title: &str) -> Self {
        Self {
            id: id.into(),
            label: title.into(),
        }
    }
}

#[derive(Default)]
pub(super) struct FiltersSnapshot {
    pub(super) seed: Seed,
    pub(super) visible: bool,
}

pub(super) struct Closed;
impl EventEmitter<Closed> for Filters {}

pub(super) struct Filters {
    session: Session,
    focus: FocusHandle,
    source: Entity<InputState>,
    tag: Entity<InputState>,
    start: Entity<DatePickerState>,
    end: Entity<DatePickerState>,
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .min_w_0()
        .flex_shrink_0()
}
fn field(title: &'static str, control: impl IntoElement) -> Div {
    row()
        .child(div().w(px(86.)).flex_shrink_0().child(title))
        .child(div().min_w_0().flex_1().child(control))
}
fn kind_name(kind: &str) -> &'static str {
    match kind {
        "capture" => label("截图", "Screenshots"),
        "clipboard" => label("剪贴板", "Clipboard"),
        "note" => label("笔记", "Notes"),
        "recording" => label("录屏", "Recordings"),
        "conversation" => label("对话", "Conversations"),
        _ => label("全部", "All"),
    }
}

impl Filters {
    pub(super) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| InputState::new(w, cx));
        let tag = cx.new(|cx| InputState::new(w, cx));
        for (field, op) in [(&source, "filters.source"), (&tag, "filters.tag")] {
            crate::lifecycle::watch_library_input(field, InputState::is_composing, cx);
            cx.subscribe_in(field, w, move |this, field, event: &InputEvent, w, cx| {
                let field = field.read(cx);
                if this.session.visible()
                    && matches!(event, InputEvent::Change)
                    && !field.is_composing()
                {
                    let value = field.value();
                    this.edit(this.session.ticket(), op, &value, w, cx);
                }
            })
            .detach();
        }
        let start = cx.new(|cx| DatePickerState::new(w, cx).date_format("%Y-%m-%d"));
        let end = cx.new(|cx| DatePickerState::new(w, cx).date_format("%Y-%m-%d"));
        for (field, op) in [(&start, "filters.start"), (&end, "filters.end")] {
            cx.subscribe_in(
                field,
                w,
                move |this, field, event: &DatePickerEvent, w, cx| {
                    let DatePickerEvent::Change(date) = event;
                    if this.session.visible()
                        && this.session.values().by_date
                        && field.read(cx).date() == date.date()
                    {
                        this.edit(this.session.ticket(), op, &date.date().to_string(), w, cx);
                    }
                },
            )
            .detach();
        }
        Self {
            session: Session::default(),
            focus: cx.focus_handle(),
            source,
            tag,
            start,
            end,
        }
    }

    pub(super) fn sync(
        &mut self,
        section: &str,
        data: Seed,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.session.sync(section, data) && self.session.visible() {
            self.refresh(false, w, cx);
        }
        self.session.visible()
    }

    pub(super) fn open(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.session.open() {
            return false;
        }
        self.refresh(true, w, cx);
        true
    }

    fn close(&mut self, ticket: u64, cx: &mut Context<Self>) {
        if self.session.close(ticket) {
            cx.emit(Closed);
        }
    }

    fn edit(&mut self, ticket: u64, op: &str, value: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.session.visible() || self.session.ticket() != ticket {
            return;
        }
        let section = self.session.section().to_owned();
        if let Some(update) = self.session.edit(ticket, op, value) {
            super::routes::schedule(andthen_application::library::Work::Filter {
                section,
                scope: update.scope.into(),
                revision: update.revision,
                values: update.values.clone(),
            });
        }
        // A rejected end date also needs to snap the date picker back.
        if !matches!(op, "filters.source" | "filters.tag") {
            self.refresh(self.session.ticket() != ticket, w, cx);
        }
    }

    fn refresh(&self, opened: bool, w: &mut Window, cx: &mut Context<Self>) {
        let fields = self.session.fields().support;
        let data = self.session.values();
        if opened
            || (!fields.source && self.source.focus_handle(cx).is_focused(w))
            || (!fields.tags && self.tag.focus_handle(cx).is_focused(w))
        {
            w.focus(&self.focus, cx);
        }
        for (field, value) in [(&self.source, &data.source), (&self.tag, &data.tag)] {
            if opened
                || (!field.focus_handle(cx).is_focused(w)
                    && field.read(cx).value().as_str() != value)
            {
                field.update(cx, |f, cx| f.set_value(value.clone(), w, cx));
            }
        }
        if data.by_date {
            for (picker, value) in [(&self.start, &data.start), (&self.end, &data.end)] {
                if let Ok(day) = value.parse() {
                    let date = Date::Single(Some(day));
                    if picker.read(cx).date() != date {
                        picker.update(cx, |p, cx| p.set_date(date, w, cx));
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn focused_input(&self, w: &Window, cx: &App) -> Option<Entity<InputState>> {
        let fields = self.session.fields().support;
        [(&self.source, fields.source), (&self.tag, fields.tags)]
            .into_iter()
            .find(|(field, shown)| {
                self.session.visible() && *shown && field.focus_handle(cx).is_focused(w)
            })
            .map(|(field, _)| field.clone())
    }

    fn picker(
        &self,
        op: &'static str,
        current: &str,
        options: Vec<Choice>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let ticket = self.session.ticket();
        let view = cx.weak_entity();
        let selected = current.to_owned();
        let title = options
            .iter()
            .find(|c| c.id == selected)
            .unwrap_or(&options[0])
            .label
            .clone();
        Button::new(op)
            .small()
            .label(title)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for item in &options {
                    let view = view.clone();
                    let value = item.id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(item.label.clone())
                            .checked(value == selected)
                            .on_click(move |_, w, cx| {
                                let _ = view.update(cx, |s, cx| s.edit(ticket, op, &value, w, cx));
                            }),
                    );
                }
                menu
            })
    }

    fn toggle(
        &self,
        op: &'static str,
        title: &'static str,
        value: bool,
        cx: &Context<Self>,
    ) -> Div {
        let ticket = self.session.ticket();
        let view = cx.weak_entity();
        row().child(title).child(
            Switch::new(op)
                .small()
                .accessibility_label(title)
                .checked(value)
                .on_change(move |on, w, cx| {
                    let _ = view.update(cx, |s, cx| {
                        s.edit(ticket, op, if *on { "1" } else { "0" }, w, cx)
                    });
                }),
        )
    }

    fn dismiss(&mut self, w: &Window, cx: &mut Context<Self>) {
        if !self
            .focused_input(w, cx)
            .is_some_and(|field| field.read(cx).is_composing())
        {
            self.close(self.session.ticket(), cx);
            cx.stop_propagation();
        }
    }
}

impl Render for Filters {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let d = self.session.values();
        let fields_available = self.session.fields();
        let mut fields = div()
            .flex()
            .flex_col()
            .gap(px(11.))
            .w_full()
            .px(px(16.))
            .py(px(14.));
        if !fields_available.kinds.is_empty() {
            let mut options = vec![Choice::new("", kind_name(""))];
            options.extend(
                fields_available
                    .kinds
                    .iter()
                    .map(|k| Choice::new(k, kind_name(k))),
            );
            fields = fields.child(field(
                label("类型", "Type"),
                self.picker(
                    "filters.kind",
                    d.kind.as_deref().unwrap_or_default(),
                    options,
                    cx,
                ),
            ));
        }
        if fields_available.support.source {
            let name = if fields_available.entry {
                label("入口", "Entry point")
            } else {
                label("来源应用", "Source app")
            };
            fields = fields.child(field(
                name,
                Input::new(&self.source)
                    .small()
                    .cleanable(true)
                    .aria_label(name),
            ));
        }
        if fields_available.status {
            let mut statuses = vec![Choice::new("", label("全部", "All"))];
            statuses.extend(
                STATUSES
                    .into_iter()
                    .zip(["Generating", "Complete", "Stopped", "Failed", "Interrupted"])
                    .map(|(id, en)| Choice::new(id, label(id, en))),
            );
            fields = fields.child(field(
                label("调用状态", "AI status"),
                self.picker(
                    "filters.status",
                    d.status.as_deref().unwrap_or_default(),
                    statuses,
                    cx,
                ),
            ));
        }
        if fields_available.support.tags {
            let name = label("标签", "Tag");
            fields = fields.child(field(
                name,
                Input::new(&self.tag)
                    .small()
                    .cleanable(true)
                    .aria_label(name),
            ));
        }
        if fields_available.support.availability {
            let choices = vec![
                Choice::new("0", label("不限", "Any")),
                Choice::new("1", label("在线", "Online")),
                Choice::new("2", label("离线", "Offline")),
            ];
            fields = fields.child(field(
                label("图片", "Image"),
                self.picker("filters.online", &d.online.to_string(), choices, cx),
            ));
        }
        fields = fields
            .child(self.toggle(
                "filters.retained",
                label("搜索保留的旧版本", "Include retained versions in search"),
                d.retained,
                cx,
            ))
            .child(self.toggle(
                "filters.starred",
                label("仅收藏", "Favorites only"),
                d.starred,
                cx,
            ))
            .child(self.toggle(
                "filters.date",
                label("限定日期", "Date range"),
                d.by_date,
                cx,
            ));
        if d.by_date {
            fields = fields
                .child(field(
                    label("从", "From"),
                    DatePicker::new(&self.start).small(),
                ))
                .child(field(label("至", "To"), DatePicker::new(&self.end).small()));
            if fields_available.support.clipboard {
                fields = fields.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .text_size(px(12.))
                        .child(label(
                            "剪贴板按同一次复制的日期和来源筛选。",
                            "Clipboard date and source must match the same copy.",
                        )),
                );
            }
        }
        let ticket = self.session.ticket();
        let title = label("筛选", "Filters");
        let panel = div()
            .occlude()
            .w(px(326.))
            .max_w_full()
            .max_h_full()
            .flex()
            .flex_col()
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .rounded(px(15.))
            .shadow_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                row()
                    .pl(px(16.))
                    .pr(px(10.))
                    .py(px(9.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        Button::new("filters.close")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .accessibility_label(label("关闭", "Close"))
                            .on_click(cx.listener(move |s, _, _, cx| s.close(ticket, cx))),
                    ),
            )
            .child(
                div()
                    .id("filters.fields")
                    .min_h_0()
                    .child(fields)
                    .overflow_y_scrollbar(),
            )
            .child(
                row()
                    .px(px(12.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        Button::new("filters.reset")
                            .ghost()
                            .small()
                            .label(label("重置筛选", "Reset filters"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.edit(ticket, "filters.reset", "", w, cx)
                            })),
                    )
                    .child(
                        Button::new("filters.done")
                            .primary()
                            .small()
                            .label(label("完成", "Done"))
                            .on_click(cx.listener(move |s, _, _, cx| s.close(ticket, cx))),
                    ),
            );
        div()
            .size_full()
            .relative()
            .flex()
            .justify_end()
            .items_start()
            .pt(px(50.))
            .px(px(14.))
            .pb(px(14.))
            .track_focus(&self.focus)
            .capture_action(cx.listener(|this, _: &input::Escape, w, cx| this.dismiss(w, cx)))
            .on_key_down(cx.listener(|this, key: &KeyDownEvent, w, cx| {
                if key.keystroke.key == "escape" && !key.keystroke.modifiers.modified() {
                    this.dismiss(w, cx)
                }
            }))
            .on_drop(|_: &ExternalPaths, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("filters.backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x0b132018))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.stop_propagation();
                        s.close(ticket, cx);
                    })),
            )
            .child(panel)
    }
}
