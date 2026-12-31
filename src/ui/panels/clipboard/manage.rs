use super::*;
use crate::ui::components::{
    dropdown::dropdown_menu,
    toolbar::{button, divider, row, surface},
};
use gpui_component::{
    Disableable, WindowExt,
    calendar::Date,
    date_picker::{DatePicker, DatePickerEvent, DateTime},
};
use jiff::tz::TimeZone;
use std::ops::Range;

// Use consecutive local midnights, not a fixed number of hours per day.
fn interval(value: DateTime) -> Option<Range<i64>> {
    let start = value.start()?;
    let end = value.end()?.tomorrow().ok()?;
    let zone = TimeZone::system();
    let midnight = |year, month, day| {
        Some(
            jiff::civil::Date::new(year, month, day)
                .ok()?
                .to_zoned(zone.clone())
                .ok()?
                .timestamp()
                .as_millisecond(),
        )
    };
    Some(
        midnight(start.year(), start.month(), start.day())?
            ..midnight(end.year(), end.month(), end.day())?,
    )
}

impl Timeline {
    pub(super) fn date_picker(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DatePickerState> {
        let dates = cx.new(|cx| DatePickerState::range(window, cx).date_format("%Y-%m-%d"));
        cx.subscribe(&dates, |this, _, event: &DatePickerEvent, cx| {
            let DatePickerEvent::Change(date) = *event;
            // A date outside the timestamp domain must never widen a deletion.
            this.filter.copied_ms = date.is_some().then(|| interval(date).unwrap_or(0..0));
            this.load(Load::First, cx);
        })
        .detach();
        dates
    }

    pub(super) fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dates.update(cx, |dates, cx| {
            dates.set_date(Date::Range(None, None), window, cx)
        });
        self.filter = Filter::default();
        self.show_filters = false;
    }

    pub(super) fn scope(&self) -> Filter {
        match self.inspecting {
            Some(item) => Filter {
                item: Some(item),
                ..Filter::default()
            },
            None => self.filter.clone(),
        }
    }

    pub(super) fn filtered(&self) -> bool {
        self.inspecting.is_some()
            || self.filter
                != Filter {
                    grouped: self.filter.grouped,
                    ..Filter::default()
                }
    }

    pub(super) fn inspect(&mut self, item: Option<i64>, cx: &mut Context<Self>) {
        self.inspecting = item;
        self.load(Load::First, cx);
    }

    pub(super) fn history_keys(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Direct focus only. Search, text selection and other controls own their arrows.
        if !self.focus.is_focused(window)
            || self.selection.is_some()
            || event.keystroke.modifiers.modified()
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if self.inspecting.is_some() => self.inspect(None, cx),
            "escape" => {
                let Some(open) = self.expanded.take() else {
                    return;
                };
                self.remeasure(open.event);
                cx.notify();
            }
            key @ ("left" | "right") => {
                let Some(open) = &self.expanded else { return };
                let (newer, older) = open.neighbors;
                let Some(item) = (if key == "left" { newer } else { older }) else {
                    return;
                };
                self.inspect(Some(item), cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn filters_extra(&self, cx: &Context<Self>) -> Div {
        let title = t!("clipboard_manage.source");
        let current = self.filter.source.clone();
        let display = self
            .sources
            .iter()
            .find(|(id, _)| Some(id) == current.as_ref())
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| title.clone().into_owned());
        let view = cx.weak_entity();
        let source = dropdown_menu(
            "copy-source",
            &title,
            display.clone(),
            Some(display),
            move |mut menu, _, cx| {
                let Some(view) = view.upgrade() else {
                    return menu;
                };
                menu = menu.scrollable(true);
                let choices = &view.read(cx).sources;
                let all = (
                    String::new(),
                    t!("clipboard_manage.all_sources").into_owned(),
                );
                for (app, label) in std::iter::once(&all).chain(choices) {
                    let id = (!app.is_empty()).then(|| app.clone());
                    let view = view.downgrade();
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(current == id)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.filter.source = id.clone();
                                    this.load(Load::First, cx);
                                });
                            }),
                    );
                }
                menu
            },
        );
        let range = t!("clipboard_manage.dates").into_owned();
        h_flex()
            .flex_none()
            .px_4()
            .pb_2()
            .gap_2()
            .child(source)
            .child(
                div().flex_1().min_w_0().child(
                    DatePicker::new(&self.dates)
                        .small()
                        .cleanable(true)
                        .placeholder(range.clone())
                        .accessibility_label(range),
                ),
            )
            .child(icon_button(
                "reset-filters",
                IconName::X,
                t!("clipboard_manage.reset").into_owned(),
                cx.listener(|this, _, window, cx| {
                    this.reset_filters(window, cx);
                    this.load(Load::First, cx);
                }),
            ))
    }

    pub(super) fn load_neighbors(&self, event: i64, item: i64, cx: &mut Context<Self>) {
        let filter = self.filter.clone();
        cx.spawn(async move |this, cx| {
            let mut requested = filter.clone();
            let found = cx
                .background_spawn(async move {
                    let history = History::local()?;
                    search_apps(&mut requested, history)?;
                    history.image_neighbors(&requested, item)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.filter == filter
                    && let Some(expansion) =
                        this.expanded.as_mut().filter(|open| open.event == event)
                    && let Ok(neighbors) = found
                {
                    expansion.neighbors = neighbors;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn history_controls(
        &self,
        moment: &Moment,
        open: &Expansion,
        cx: &Context<Self>,
    ) -> Div {
        let item = moment.item;
        let kind = moment.kind;
        let history = self.inspecting.is_none();
        let mut controls = row();
        if history {
            controls = controls.child(
                button(
                    "copy-history",
                    t!("clipboard_manage.copy_history").into_owned(),
                )
                .ghost()
                .icon(IconName::ClipboardClock)
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.inspect(Some(item), cx);
                })),
            );
        }
        if kind == Kind::Image {
            for (id, icon, target, hint) in [
                (
                    "newer-image",
                    IconName::ChevronLeft,
                    open.neighbors.0,
                    t!("clipboard_manage.newer"),
                ),
                (
                    "older-image",
                    IconName::ChevronRight,
                    open.neighbors.1,
                    t!("clipboard_manage.older"),
                ),
            ] {
                controls = controls.child(
                    button(id, hint.into_owned())
                        .ghost()
                        .icon(icon)
                        .disabled(target.is_none())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.focus(&this.focus, cx);
                            this.inspect(target, cx);
                        })),
                );
            }
        }
        let buttons = match open.view.read(cx).parts.as_slice() {
            [part] => toolbar::buttons(part, cx),
            _ => Vec::new(),
        };
        let has_navigation = history || kind == Kind::Image;
        if !has_navigation && buttons.is_empty() {
            return h_flex();
        }
        let controls = controls
            .when(has_navigation && !buttons.is_empty(), |row| {
                row.child(divider())
            })
            .children(buttons);
        h_flex().child(surface(cx).child(controls))
    }
}
