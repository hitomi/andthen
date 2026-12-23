//! Keep the same menu lease, order, labels and raw parameter choices as
//! clipboard shortcuts. Only captures can wait for OCR of the sealed crop.
use super::*;
use andthen_application::editor::menu::{Button as Choice, Projection};
use gpui_component::{Icon, scroll::ScrollableElement};
use std::rc::Rc;

#[derive(Default, Clone)]
pub(super) struct Shortcuts {
    menu: Projection,
    revision: u64,
    rows: Rc<Vec<Choice>>,
    english: bool,
    pinned: usize,
    inline: usize,
    width: usize,
}

impl Shortcuts {
    pub(super) fn available(&self) -> bool {
        !self.rows.is_empty()
    }

    pub(super) fn width(&self) -> usize {
        self.width
    }

    pub(super) fn current(&self, lease: u64, revision: u64) -> bool {
        self.menu.lease == lease
            && self.revision == revision
            && lease == Projection::capture().lease
    }

    pub(super) fn project(&self, revision: u64, available: usize) -> Self {
        let menu = Projection::capture();
        let english = crate::english();
        let (rows, pinned) = if self.menu.lease == menu.lease && self.english == english {
            (self.rows.clone(), self.pinned)
        } else {
            (Rc::new(menu.buttons(english)), menu.pinned())
        };
        let mut width = 0;
        let mut inline = 0;
        for row in rows.iter().take(pinned.min(4)) {
            let needed = crate::quick::action_width(row) as usize;
            if width + needed > available {
                break;
            }
            width += needed;
            inline += 1;
        }
        Self {
            menu,
            revision,
            rows,
            english,
            pinned,
            inline,
            width,
        }
    }

    pub(super) fn height(&self, options: Option<usize>) -> f64 {
        let count = options
            .and_then(|i| self.rows.get(i))
            .map_or(self.rows.len(), |r| r.choices.len());
        // The first row is either Free Question or Back.
        48. + (count.min(9) + 1) as f64 * 32.
    }

    pub(super) fn needs_choice(&self, index: usize) -> bool {
        self.rows.get(index).is_some_and(|r| !r.choices.is_empty())
    }

    fn click(
        &self,
        token: u64,
        index: usize,
        option: Option<usize>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let menu = self.menu;
        let revision = self.revision;
        move |_, _, _| {
            crate::overlay::defer_markup(panel::Action::Template {
                token,
                menu,
                revision,
                index,
                option,
            })
        }
    }
}

impl Bar {
    pub(super) fn shortcuts(&self, row: Div, token: u64) -> Div {
        let ai = &self.templates;
        row.children(
            ai.rows
                .iter()
                .take(ai.inline)
                .enumerate()
                .map(|(index, entry)| {
                    let tip = if entry.parameter.is_empty() {
                        entry.detail.clone()
                    } else {
                        format!("{} · {}", entry.detail, entry.parameter)
                    };
                    self.tool(
                        token,
                        ("template", index),
                        I::Sparkles,
                        format!("{tip} · {}", save_hint()),
                    )
                    .small()
                    .w(px(crate::quick::action_width(entry) - 3.))
                    .px(px(4.))
                    .disabled(self.busy)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .child(entry.title.clone()),
                    )
                    .when(!entry.choices.is_empty(), |b| {
                        b.child(Icon::new(I::ChevronDown).size(px(11.)))
                    })
                    .on_click(ai.click(token, index, None))
                }),
        )
    }

    pub(in crate::capture) fn templates(
        &self,
        token: u64,
        options: Option<usize>,
        cx: &App,
    ) -> Div {
        let ai = &self.templates;
        let row = |button: Button, title: String| {
            button
                .small()
                .w_full()
                .h(px(32.))
                .justify_start()
                .flex_shrink_0()
                .rounded(px(8.))
                .disabled(self.busy)
                .accessibility_label(title.clone())
                .child(div().flex_1().min_w_0().truncate().text_left().child(title))
        };
        let items = div()
            .id("capture-templates")
            .size_full()
            .overflow_y_scrollbar();
        let items = if let Some(index) = options {
            let Some(entry) = ai.rows.get(index) else {
                return popover(cx);
            };
            let title = format!("{} · {}", entry.title, entry.parameter);
            items
                .child(
                    row(Button::new("back").ghost().icon(I::ChevronLeft), title)
                        .on_click(move |_, _, _| send(token, "expand", "templates", "")),
                )
                .children(entry.choices.iter().enumerate().map(|(i, option)| {
                    let icon = if option.selected {
                        I::Check
                    } else {
                        I::Sparkles
                    };
                    let caption = option.unavailable.map_or_else(
                        || option.label.clone(),
                        |why| format!("{} · {}", option.label, crate::operations::reason(why)),
                    );
                    row(Button::new(("choice", i)).ghost().icon(icon), caption)
                        .disabled(self.busy || option.unavailable.is_some())
                        .on_click(ai.click(token, index, Some(i)))
                }))
        } else {
            items
                .child(
                    row(
                        Button::new("free").ghost().icon(I::MessageSquare),
                        label("自由提问…", "Ask a question…").into(),
                    )
                    .on_click(move |_, _, _| send(token, "ai", "", "")),
                )
                .children(ai.rows.iter().enumerate().map(|(index, entry)| {
                    row(
                        self.tool(
                            token,
                            ("template", index),
                            I::Sparkles,
                            entry.detail.clone(),
                        ),
                        entry.title.clone(),
                    )
                    .when(!entry.choices.is_empty(), |b| {
                        b.child(Icon::new(I::ChevronRight).size(px(13.)))
                    })
                    .on_click(ai.click(token, index, None))
                }))
        };
        popover(cx).child(items.flex_1().min_h_0()).child(
            div()
                .flex_shrink_0()
                .h(px(22.))
                .flex()
                .items_center()
                .px(px(6.))
                .text_size(px(12.))
                .text_color(cx.theme().muted_foreground)
                .child(save_hint()),
        )
    }
}

fn save_hint() -> &'static str {
    label("发送时会保存截图", "Sending saves the screenshot")
}
