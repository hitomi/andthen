use super::*;
use crate::clipboard::begin_write;
use andthen_next::Content;
use gpui_component::{Disableable, checkbox::Checkbox, tooltip::Tooltip};

const CHIP_WIDTH: Pixels = px(152.);
const SELECTION_HEIGHT: Pixels = px(100.);

#[derive(Clone)]
pub(super) struct Pick {
    item: i64,
    copy: i64,
    kind: Kind,
    title: SharedString,
}

impl Render for Pick {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(CHIP_WIDTH)
            .px_2()
            .py_1()
            .rounded(cx.theme().radius_tokens().md)
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .type_style(theme::LABEL)
            .truncate()
            .child(self.title.clone())
    }
}

pub(super) struct Selection {
    pub(super) picks: Vec<Pick>,
    pub(super) separator: Entity<InputState>,
}

impl Selection {
    pub(super) fn events(&self) -> Vec<i64> {
        self.picks.iter().map(|p| p.copy).collect()
    }

    fn reorder(&mut self, from: i64, to: i64) {
        let index = |id| self.picks.iter().position(|p| p.copy == id);
        if let (Some(from), Some(to)) = (index(from), index(to)) {
            let entry = self.picks.remove(from);
            self.picks.insert(to, entry);
        }
    }

    fn merge(&self, cx: &mut App) {
        let ids: Vec<_> = self.picks.iter().map(|p| p.item).collect();
        let raw = self.separator.read(cx).value();
        begin_write(cx)
            .after(
                async move {
                    if raw.contains('\0') {
                        return Err("clipboard_manage.invalid_separator");
                    }
                    let mut chars = raw.chars().peekable();
                    let mut separator = String::new();
                    while let Some(c) = chars.next() {
                        let escape = match (c, chars.peek()) {
                            ('\\', Some('n')) => '\n',
                            ('\\', Some('t')) => '\t',
                            ('\\', Some('\\')) => '\\',
                            _ => {
                                separator.push(c);
                                continue;
                            }
                        };
                        chars.next();
                        separator.push(escape);
                    }
                    let history = History::local().map_err(|_| "clipboard.load_failed")?;
                    let mut text = String::new();
                    for id in ids {
                        let parts = history
                            .content(id)
                            .map_err(|_| "clipboard.item_unavailable")?;
                        for (i, part) in parts.into_iter().enumerate() {
                            let Content::Text(value) = part else {
                                return Err("clipboard.item_unavailable");
                            };
                            let join = if text.is_empty() {
                                ""
                            } else if i == 0 {
                                &separator
                            } else {
                                "\n"
                            };
                            text.try_reserve(join.len() + value.len())
                                .map_err(|_| "global.copy_failed")?;
                            text.push_str(join);
                            text.push_str(&value);
                        }
                    }
                    Ok(Content::from(text).into())
                },
                cx,
            )
            .detach();
    }
}

impl Timeline {
    pub(super) fn toggle_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.take().is_none() {
            self.selection = Some(Selection {
                picks: Vec::new(),
                separator: cx.new(|cx| InputState::new(window, cx).default_value("\\n")),
            });
        }
        cx.notify();
    }

    pub(super) fn selector(&self, moment: &Moment, cx: &Context<Self>) -> Checkbox {
        let pick = Pick {
            item: moment.item,
            copy: moment.id,
            kind: moment.kind,
            title: timeline::preview(moment.kind, &moment.preview).into(),
        };
        let selected = self
            .selection
            .as_ref()
            .is_some_and(|s| s.picks.iter().any(|p| p.copy == pick.copy));
        Checkbox::new("select")
            .small()
            .accessibility_label(pick.title.clone())
            .checked(selected)
            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(selection) = &mut this.selection {
                    if *checked {
                        selection.picks.push(pick.clone());
                    } else {
                        selection.picks.retain(|p| p.copy != pick.copy);
                    }
                    cx.notify();
                }
            }))
    }

    fn chip(&self, index: usize, pick: &Pick, cx: &Context<Self>) -> impl IntoElement + use<> {
        let event = pick.copy;
        let hint = pick.title.clone();
        h_flex()
            .id(("picked", event as usize))
            .w(CHIP_WIDTH)
            .h(theme::CONTROL_COMPACT)
            .gap_1()
            .pl_1()
            .rounded(cx.theme().radius_tokens().md)
            .bg(cx.theme().sidebar)
            .type_style(theme::CAPTION)
            .child(Icon::new(IconName::GripVertical).size(theme::ICON_SM))
            .child((index + 1).to_string())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(pick.title.clone()),
            )
            .tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx))
            .cursor_grab()
            .on_drag(pick.clone(), |pick, _, _, cx| cx.new(|_| pick.clone()))
            .drag_over::<Pick>(|style, _, _, cx| style.bg(cx.theme().tokens.drop_target))
            .on_drop(cx.listener(move |this, source: &Pick, _, cx| {
                if let Some(selection) = &mut this.selection {
                    selection.reorder(source.copy, event);
                    cx.notify();
                }
            }))
            .child(icon_button(
                "remove",
                IconName::X,
                t!("clipboard_manage.remove").into_owned(),
                cx.listener(move |this, _, _, cx| {
                    if let Some(selection) = &mut this.selection {
                        selection.picks.retain(|p| p.copy != event);
                        cx.notify();
                    }
                }),
            ))
    }

    pub(super) fn selection_bar(&self, selection: &Selection, cx: &Context<Self>) -> Div {
        let count = selection.picks.len();
        let can_merge = count > 1 && selection.picks.iter().all(|p| p.kind == Kind::Text);
        let actions = h_flex()
            .flex_wrap()
            .gap_2()
            .child(
                div()
                    .type_style(theme::MUTED)
                    .child(t!("clipboard_manage.selected", count = count).into_owned()),
            )
            .child(
                Button::new("queue")
                    .small()
                    .label(t!("clipboard_manage.queue").into_owned())
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(selection) = &this.selection {
                            let entries =
                                selection.picks.iter().map(|p| (p.item, p.copy)).collect();
                            quick::queue::start(entries, cx);
                        }
                    })),
            )
            .child(
                icon_button(
                    "delete-selection",
                    IconName::Trash,
                    t!("clipboard_manage.delete").into_owned(),
                    cx.listener(|this, _, window, cx| {
                        if let Some(selection) = &this.selection {
                            let scope = Filter {
                                selected_events: Some(selection.events()),
                                ..Filter::default()
                            };
                            this.delete(scope, window, cx);
                        }
                    }),
                )
                .disabled(count == 0),
            )
            .child(div().flex_1())
            .child(
                Button::new("stop-select")
                    .small()
                    .ghost()
                    .label(t!("global.cancel").into_owned())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_selection(window, cx))),
            );

        v_flex()
            .px_4()
            .pb_2()
            .gap_1()
            .flex_none()
            .child(actions)
            .when(can_merge, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .type_style(theme::CAPTION)
                                .child(t!("clipboard_manage.separator").into_owned()),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&selection.separator)
                                    .small()
                                    .aria_label(t!("clipboard_manage.separator").into_owned()),
                            ),
                        )
                        .child(
                            Button::new("merge")
                                .small()
                                .label(t!("clipboard_manage.merge").into_owned())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(selection) = &this.selection {
                                        selection.merge(cx);
                                    }
                                })),
                        ),
                )
            })
            .when(count > 0, |d| {
                d.child(
                    h_flex()
                        .flex_wrap()
                        .gap_1()
                        .max_h(SELECTION_HEIGHT)
                        .children(
                            selection
                                .picks
                                .iter()
                                .enumerate()
                                .map(|(i, p)| self.chip(i, p, cx)),
                        )
                        .overflow_y_scrollbar(),
                )
            })
    }
}
