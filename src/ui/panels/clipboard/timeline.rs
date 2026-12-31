use super::*;
use crate::clipboard::CopyMode;
use gpui_component::{empty::EmptyMedia, tooltip::Tooltip};
use jiff::{Timestamp, Zoned, civil::Date, tz::TimeZone};

const IMAGE_WIDTH: Pixels = px(192.);
const IMAGE_HEIGHT: Pixels = px(108.);
const TIME_WIDTH: Pixels = px(64.);
const MARKER_TOP: Pixels = px(26.);
const DOT_SIZE: Pixels = px(8.);
const LINE_WIDTH: Pixels = px(1.);
const CONTENT_WIDTH: Pixels = px(960.);

const KINDS: [Kind; 6] = [
    Kind::Text,
    Kind::Image,
    Kind::Video,
    Kind::Audio,
    Kind::Files,
    Kind::Mixed,
];

fn kind_label(kind: Option<Kind>) -> String {
    match kind {
        None => t!("clipboard.all_types"),
        Some(Kind::Text) => t!("clipboard.text"),
        Some(Kind::Image) => t!("clipboard.image"),
        Some(Kind::Video) => t!("clipboard.video"),
        Some(Kind::Audio) => t!("clipboard.audio"),
        Some(Kind::Files) => t!("clipboard.files"),
        Some(Kind::Mixed) => t!("clipboard.mixed"),
    }
    .into_owned()
}

pub(super) fn symbol(kind: Kind) -> IconName {
    match kind {
        Kind::Text => IconName::TextAlignStart,
        Kind::Image => IconName::Image,
        Kind::Video => IconName::Film,
        Kind::Audio => IconName::Music,
        Kind::Files => IconName::Files,
        Kind::Mixed => IconName::Layers,
    }
}

pub(super) fn preview(kind: Kind, text: &str) -> String {
    if !matches!(kind, Kind::Text | Kind::Mixed)
        && let Some(name) =
            std::path::Path::new(text.lines().next().unwrap_or_default()).file_name()
    {
        let mut name = name.to_string_lossy().into_owned();
        if text.contains('\n') {
            name.push_str(" …");
        }
        return name;
    }
    let summary = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if summary.is_empty() {
        t!("clipboard.whitespace").into_owned()
    } else {
        summary
    }
}

pub(super) fn compact(
    item: &Item,
    icon: Icon,
    image: Option<Entity<Detail>>,
    cx: &App,
) -> (AnyElement, SharedString) {
    if let Some(image) = image {
        image.read(cx).image_preview(
            size(theme::CONTROL_COMPACT * 2., theme::CONTROL_COMPACT),
            cx,
        )
    } else {
        (
            icon.into_any_element(),
            preview(item.kind, &item.preview).into(),
        )
    }
}

fn copy_controls(moment: &Moment) -> Div {
    use CopyMode::{Files, Image, Original, Paths, PlainText};

    let item = moment.item;
    let event = moment.id;
    let buttons = h_flex().child(icon_button(
        "copy",
        IconName::Copy,
        t!("global.copy").into_owned(),
        move |_, _, cx| copy_history(item, event, Original, cx).detach(),
    ));
    let modes: &'static [CopyMode] = match moment.kind {
        Kind::Text if moment.has_rich_text || moment.multiple => &[Original, PlainText],
        Kind::Text => return buttons,
        Kind::Image => &[Image, Files, Paths],
        Kind::Files | Kind::Audio | Kind::Video => &[Files, Paths],
        Kind::Mixed => &[Original, PlainText, Paths],
    };
    buttons.child(icon_menu(
        "copy-options",
        IconName::ChevronDown,
        t!("clipboard.copy_options").into_owned(),
        move |mut menu, _, _| {
            for &mode in modes {
                let label = match mode {
                    Original => t!("clipboard.copy_original"),
                    PlainText => t!("clipboard.copy_plain_text"),
                    Image => t!("clipboard.copy_image"),
                    Files => t!("clipboard.copy_files"),
                    Paths => t!("clipboard.copy_paths"),
                };
                menu = menu.item(
                    PopupMenuItem::new(label.into_owned())
                        .on_click(move |_, _, cx| copy_history(item, event, mode, cx).detach()),
                );
            }
            menu
        },
    ))
}

fn day_header(date: Date, cx: &App) -> Div {
    let today = Zoned::now().date();
    let relative = if date == today {
        Some(t!("clipboard.today"))
    } else if Some(date) == today.yesterday().ok() {
        Some(t!("clipboard.yesterday"))
    } else {
        None
    };
    h_flex()
        .py_3()
        .gap_2()
        .child(
            Icon::new(IconName::CalendarDays)
                .size(theme::ICON)
                .text_color(cx.theme().muted_foreground),
        )
        .when_some(relative, |row, label| {
            row.child(div().type_style(theme::EMPHASIS).child(label.into_owned()))
        })
        .child(
            div()
                .type_style(theme::MUTED)
                .text_color(cx.theme().muted_foreground)
                .child(date.strftime(t!("clipboard.date").as_ref()).to_string()),
        )
        .child(div().flex_1().h(LINE_WIDTH).bg(cx.theme().border))
}

impl Timeline {
    fn header(&self, cx: &Context<Self>) -> Div {
        let enabled = cx.global::<Preferences>().clipboard.enabled;
        let view = cx.weak_entity();
        let filtered = self.filtered();
        let inspecting = self.inspecting.is_some();
        let empty = self.moments.is_empty();
        let actions = icon_menu(
            "clipboard-actions",
            IconName::Ellipsis,
            t!("clipboard.actions").into_owned(),
            move |menu, _, _| {
                let view = view.clone();
                let label = if inspecting {
                    t!("clipboard.clear_item")
                } else if filtered {
                    t!("clipboard.clear_filtered")
                } else {
                    t!("clipboard.clear")
                };
                menu.item(
                    PopupMenuItem::new(label.into_owned())
                        .icon(IconName::Trash)
                        .disabled(empty)
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.delete(this.scope(), window, cx);
                            });
                        }),
                )
            },
        );
        h_flex()
            .flex_none()
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .px_4()
            .gap_2()
            .when(inspecting, |row| {
                row.child(icon_button(
                    "all-history",
                    IconName::ArrowLeft,
                    t!("clipboard_manage.back").into_owned(),
                    cx.listener(|this, _, _, cx| this.inspect(None, cx)),
                ))
            })
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .type_style(theme::SECTION_TITLE)
                    .child(
                        if inspecting {
                            t!("clipboard_manage.copy_history")
                        } else {
                            t!("clipboard.title")
                        }
                        .into_owned(),
                    ),
            )
            .when(self.pending, |row| {
                row.child(
                    Button::new("show-latest")
                        .small()
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .label(t!("clipboard.latest").into_owned())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let grouped = this.filter.grouped;
                            this.reset_filters(window, cx);
                            this.filter.grouped = grouped;
                            this.inspect(None, cx);
                        })),
                )
            })
            .child(
                Switch::new("clipboard-record")
                    .small()
                    .label(t!("clipboard.record").into_owned())
                    .tooltip(t!("settings.clipboard_record_hint").into_owned())
                    .checked(enabled)
                    .on_change(|value, _, cx| {
                        Preferences::update(cx, |p| p.clipboard.enabled = *value)
                    }),
            )
            .child(icon_button(
                "refresh-history",
                IconName::RefreshCw,
                t!("clipboard.refresh").into_owned(),
                cx.listener(|this, _, _, cx| this.load(Load::First, cx)),
            ))
            .when(self.selection.is_none(), |row| row.child(actions))
    }

    fn filters(&self, cx: &Context<Self>) -> Div {
        let selected = self.filter.kind;
        let view = cx.weak_entity();
        let kinds = Button::new("clipboard-kind")
            .small()
            .h(theme::CONTROL_HEIGHT)
            .label(kind_label(selected))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for kind in std::iter::once(None).chain(KINDS.map(Some)) {
                    let view = view.clone();
                    let item = PopupMenuItem::new(kind_label(kind))
                        .checked(selected == kind)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.filter.kind = kind;
                                this.load(Load::First, cx);
                            });
                        });
                    menu = menu.item(item);
                }
                menu
            });
        h_flex()
            .flex_none()
            .px_4()
            .gap_2()
            .pb_2()
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search)
                        .small()
                        .h(theme::CONTROL_HEIGHT)
                        .prefix(IconName::Search)
                        .cleanable(true)
                        .aria_label(t!("clipboard.search").into_owned()),
                ),
            )
            .child(kinds)
            .child(
                icon_button(
                    "more-filters",
                    IconName::ListFilter,
                    t!("clipboard_manage.filter").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.show_filters = !this.show_filters;
                        if this.show_filters {
                            this.load(Load::Refresh, cx);
                        }
                        cx.notify();
                    }),
                )
                .selected(
                    self.show_filters
                        || self.filter.source.is_some()
                        || self.filter.copied_ms.is_some(),
                ),
            )
            .child(
                icon_button(
                    "favorites",
                    IconName::Star,
                    t!("clipboard.favorites").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.filter.favorites = !this.filter.favorites;
                        this.load(Load::First, cx);
                    }),
                )
                .selected(self.filter.favorites),
            )
            .child(
                icon_button(
                    "pinned",
                    IconName::Pin,
                    t!("clipboard.pinned").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.filter.pinned = !this.filter.pinned;
                        this.load(Load::First, cx);
                    }),
                )
                .selected(self.filter.pinned),
            )
            .child(
                icon_button(
                    "grouped",
                    IconName::SquareStack,
                    t!("clipboard_manage.grouped").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.filter.grouped = !this.filter.grouped;
                        this.load(Load::First, cx);
                    }),
                )
                .selected(self.filter.grouped),
            )
            .child(
                icon_button(
                    "select-history",
                    IconName::ListCheck,
                    t!("clipboard_manage.select").into_owned(),
                    cx.listener(|this, _, window, cx| this.toggle_selection(window, cx)),
                )
                .selected(self.selection.is_some()),
            )
    }

    fn pinned(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let hover = cx.theme().list_hover;
        h_flex()
            .flex_none()
            .px_4()
            .gap_2()
            .py_1()
            .children(self.pins.iter().map(|item| {
                let id = item.id;
                let event = item.last_copy;
                let hint = t!("clipboard.copy_pin").into_owned();
                let (symbol, title) = compact(
                    item,
                    Icon::new(IconName::Pin)
                        .size(theme::ICON_SM)
                        .text_color(cx.theme().primary),
                    (item.kind == Kind::Image).then(|| {
                        window.use_keyed_state(("compact-image", id as u64), cx, |_, cx| {
                            Detail::new(id, cx)
                        })
                    }),
                    cx,
                );
                h_flex()
                    .id(("quick-copy", id as usize))
                    .flex_1()
                    .min_w_0()
                    .h(theme::CONTROL_HEIGHT)
                    .gap_2()
                    .px_2()
                    .rounded(cx.theme().radius_tokens().md)
                    .bg(cx.theme().sidebar)
                    .hover(move |d| d.bg(hover))
                    .cursor_pointer()
                    .child(symbol)
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .type_style(theme::CAPTION)
                            .child(title),
                    )
                    .tooltip(move |w, cx| Tooltip::new(hint.clone()).build(w, cx))
                    .on_click(move |_, _, cx| {
                        copy_history(id, event, CopyMode::Original, cx).detach()
                    })
            }))
    }

    fn card(&self, moment: &Moment, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let event = moment.id;
        let item = moment.item;
        let favorite = moment.favorite;
        let pinned = moment.pinned;
        let detail = self.expanded.as_ref().filter(|open| open.event == event);
        let colors = theme::asset_card(detail.is_some(), cx);
        let muted = cx.theme().muted_foreground;
        let mut meta = vec![kind_label(Some(moment.kind))];
        meta.extend(moment.source.app.iter().cloned());
        meta.extend(moment.source.url.iter().cloned());
        let meta = SharedString::from(meta.join("  ·  "));
        let (leading, title) = if moment.kind == Kind::Image && detail.is_none() {
            detail::picture(
                ("history-image", event as u64),
                item,
                size(IMAGE_WIDTH, IMAGE_HEIGHT),
                window,
                cx,
            )
        } else {
            (
                Icon::new(symbol(moment.kind))
                    .size(theme::ICON)
                    .text_color(cx.theme().primary)
                    .into_any_element(),
                SharedString::from(preview(moment.kind, &moment.preview)),
            )
        };
        let summary = h_flex()
            .id("summary")
            .flex_1()
            .min_w_0()
            .gap_2()
            .py_2()
            .cursor_pointer()
            .aria_label(
                if detail.is_some() {
                    t!("clipboard.collapse")
                } else {
                    t!("clipboard.expand")
                }
                .into_owned(),
            )
            .child(leading)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().truncate().type_style(theme::BODY).child(title))
                    .child(
                        div()
                            .id("event-source")
                            .truncate()
                            .type_style(theme::CAPTION)
                            .text_color(muted)
                            .child(meta.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(meta.clone()).build(window, cx)
                            }),
                    ),
            )
            .child(
                Icon::new(if detail.is_some() {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size(theme::ICON_SM)
                .text_color(muted),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                window.focus(&this.focus, cx);
                this.toggle_detail(event, item, cx);
            }));
        let star = if favorite {
            t!("clipboard.unfavorite")
        } else {
            t!("clipboard.favorite")
        };
        let pin = if pinned {
            t!("clipboard.unpin")
        } else {
            t!("clipboard.pin")
        };
        let controls = h_flex()
            .flex_none()
            .gap_1()
            .text_color(muted)
            .child(copy_controls(moment))
            .child(
                icon_button(
                    "star",
                    IconName::Star,
                    star.into_owned(),
                    cx.listener(move |this, _, _, cx| {
                        this.change(move |db| db.set_favorite(&[item], !favorite), cx)
                    }),
                )
                .selected(favorite),
            )
            .child(
                icon_button(
                    "pin",
                    IconName::Pin,
                    pin.into_owned(),
                    cx.listener(move |this, _, _, cx| {
                        this.change(move |db| db.set_pinned(&[item], !pinned), cx)
                    }),
                )
                .selected(pinned),
            )
            .child(icon_button(
                "delete",
                IconName::Trash,
                t!("clipboard.delete_copy").into_owned(),
                cx.listener(move |this, _, window, cx| {
                    this.delete(
                        Filter {
                            selected_events: Some(vec![event]),
                            ..Filter::default()
                        },
                        window,
                        cx,
                    )
                }),
            ));
        div().flex_1().min_w_0().pb_2().child(
            v_flex()
                .id(("event", event as usize))
                .w_full()
                .px_3()
                .py_1()
                .rounded(cx.theme().radius_tokens().lg)
                .bg(colors.background)
                .border_1()
                .border_color(colors.border)
                .hover(move |d| d.border_color(colors.hover))
                .shadow(colors.shadows)
                .child(
                    h_flex()
                        .gap_2()
                        .when(self.selection.is_some(), |row| {
                            row.child(self.selector(moment, cx))
                        })
                        .child(summary)
                        .when(self.selection.is_none(), |row| row.child(controls)),
                )
                .when_some(detail, |card, open| {
                    card.child(
                        v_flex()
                            .gap_2()
                            .pt_2()
                            .pb_2()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .when(self.selection.is_none(), |d| {
                                d.child(self.history_controls(moment, open, cx))
                            })
                            .child(open.view.clone()),
                    )
                }),
        )
    }

    fn row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.more && ix + 6 >= self.moments.len() {
            self.load(Load::More, cx);
        }
        let moment = &self.moments[ix];
        let zone = TimeZone::system();
        let local = |m: &Moment| {
            Timestamp::from_millisecond(m.time_ms)
                .unwrap_or(Timestamp::UNIX_EPOCH)
                .to_zoned(zone.clone())
        };
        let at = local(moment);
        let first = ix == 0 || local(&self.moments[ix - 1]).date() != at.date();
        let last = self
            .moments
            .get(ix + 1)
            .is_none_or(|m| local(m).date() != at.date());
        let line = || div().w(LINE_WIDTH).bg(cx.theme().border);
        let axis = v_flex()
            .flex_none()
            .items_center()
            .child(
                div()
                    .h(MARKER_TOP)
                    .when(!first, |d| d.child(line().h_full())),
            )
            .child(div().size(DOT_SIZE).rounded_full().bg(cx.theme().primary))
            .when(!last, |d| d.child(line().flex_1()));
        let time = div()
            .flex_none()
            .w(TIME_WIDTH)
            .pt(MARKER_TOP + DOT_SIZE / 2. - theme::CAPTION.metrics().1 / 2.)
            .type_style(theme::CAPTION)
            .text_color(cx.theme().muted_foreground)
            .child(at.strftime("%H:%M:%S").to_string());
        v_flex()
            .w_full()
            .px_4()
            .when(first, |d| d.child(day_header(at.date(), cx)))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(time)
                    .child(axis)
                    .child(self.card(moment, window, cx)),
            )
            .into_any_element()
    }

    fn body(&self, cx: &Context<Self>) -> AnyElement {
        if !self.moments.is_empty() {
            let rows = list(
                self.list.clone(),
                cx.processor(|this, ix, window, cx| this.row(ix, window, cx)),
            )
            .size_full();
            return div()
                .flex_1()
                .w_full()
                .min_h_0()
                .child(rows)
                .vertical_scrollbar(&self.list)
                .into_any_element();
        }
        if self.page.is_some() {
            return div()
                .flex_1()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new())
                .into_any_element();
        }
        if self.error.is_some() {
            return div().into_any_element();
        }
        let filtered = self.filtered();
        let title = if filtered {
            t!("clipboard.no_matches")
        } else {
            t!("clipboard.empty")
        };
        let hint = if filtered {
            t!("clipboard.change_filter")
        } else if cx.global::<Preferences>().clipboard.enabled {
            t!("clipboard.empty_hint")
        } else {
            t!("settings.clipboard_record_hint")
        };
        Empty::new()
            .flex_1()
            .header(
                EmptyHeader::new()
                    .media(EmptyMedia::new().child(Icon::new(IconName::ClipboardClock)))
                    .title(EmptyTitle::new().child(title.into_owned()))
                    .description(EmptyDescription::new().child(hint.into_owned())),
            )
            .into_any_element()
    }
}

impl Render for Timeline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::history_keys))
            .bg(theme::library_background(cx))
            .type_style(theme::LABEL)
            .child(self.header(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_w(CONTENT_WIDTH)
                    .mx_auto()
                    .when(self.inspecting.is_none(), |d| {
                        d.child(self.filters(cx))
                            .when(self.show_filters, |d| d.child(self.filters_extra(cx)))
                    })
                    .when_some(self.selection.as_ref(), |d, s| {
                        d.child(self.selection_bar(s, cx))
                    })
                    .when(self.selection.is_none() && !self.pins.is_empty(), |d| {
                        d.child(self.pinned(window, cx))
                    })
                    .when_some(self.error.clone(), |d, error| {
                        d.child(
                            h_flex()
                                .px_4()
                                .gap_2()
                                .text_color(cx.theme().danger)
                                .child(div().flex_1().child(error))
                                .child(icon_button(
                                    "retry-history",
                                    IconName::RefreshCw,
                                    t!("clipboard.refresh").into_owned(),
                                    cx.listener(|this, _, _, cx| this.load(Load::First, cx)),
                                )),
                        )
                    })
                    .child(self.body(cx)),
            )
    }
}
