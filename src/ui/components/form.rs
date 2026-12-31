mod number;
pub(in crate::ui) mod shortcuts;

pub(in crate::ui) use number::number;

use super::dropdown::Dropdown;
use crate::ui::theme::{self, Typography, settings};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Sizable,
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    input::{Input, InputState},
    progress::Progress,
    scroll::ScrollableElement,
    separator::Separator,
    slider::{Slider, SliderState},
    switch::Switch,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

const WIDTH: Pixels = px(820.);
const TITLE_HEIGHT: Pixels = px(72.);
const ROW_HEIGHT: Pixels = px(46.);
const PREVIEW_HEIGHT: Pixels = px(180.);
const LABEL_WIDTH: Pixels = px(160.);
const NUMBER_WIDTH: Pixels = px(128.);
const PAIRED_WIDTH: Pixels = px(108.);
const NOTE_GAP: Pixels = px(1.);

pub(in crate::ui) struct SettingsPage {
    body: Div,
    viewport: Div,
    toolbar: Option<GroupBox>,
    scroll: Option<ScrollHandle>,
}

pub(in crate::ui) struct Section(GroupBox);
pub(in crate::ui) struct SettingRow(Div);
pub(in crate::ui) struct Control(Div);

impl From<Dropdown> for Control {
    fn from(menu: Dropdown) -> Self {
        Self(div().child(menu))
    }
}

impl SettingsPage {
    pub(in crate::ui) fn new(sections: impl IntoIterator<Item = Section>) -> Self {
        Self {
            body: v_flex().children(sections.into_iter().map(|section| section.0)),
            viewport: v_flex().flex_1().min_h_0(),
            toolbar: None,
            scroll: None,
        }
    }

    pub(in crate::ui) fn empty(message: impl IntoElement, cx: &App) -> Self {
        Self {
            body: v_flex()
                .py_6()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child(message),
            ..Self::new([])
        }
    }

    pub(in crate::ui) fn with_focus(
        mut self,
        focus: &FocusHandle,
        outside: Option<impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>,
    ) -> Self {
        self.viewport = self
            .viewport
            .track_focus(focus)
            .when_some(outside, |view, listener| view.on_mouse_down_out(listener));
        self
    }

    pub(in crate::ui) fn with_search(
        mut self,
        search: &Entity<InputState>,
        note: String,
        filter: Dropdown,
        scroll: &ScrollHandle,
        cx: &App,
    ) -> Self {
        let input = Input::new(search)
            .appearance(false)
            .prefix(IconName::Search)
            .cleanable(true);
        let content = control_row(input, Some(note), filter.into(), cx);
        self.toolbar = Some(group("search", cx).max_w(WIDTH).child(rows([content], cx)));
        self.scroll = Some(scroll.clone());
        self
    }

    pub(in crate::ui) fn render(
        self,
        id: ElementId,
        title: &str,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let inset = cx.theme().spacing_tokens().xl;
        let body = v_flex()
            .size_full()
            .items_center()
            .px(inset)
            .pb(inset)
            .child(self.body.flex_none().w_full().max_w(WIDTH).gap_5());
        let viewport = self.viewport.id(id);
        let viewport = if let Some(scroll) = self.scroll {
            viewport.child(
                body.id("scroll")
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .vertical_scrollbar(&scroll),
            )
        } else {
            viewport.child(body.overflow_y_scrollbar())
        };
        v_flex()
            .id("settings-content")
            .size_full()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .type_style(theme::BODY)
            .bg(settings::background(cx))
            .child(
                h_flex()
                    .flex_none()
                    .justify_center()
                    .px(inset)
                    .h(TITLE_HEIGHT)
                    .child(
                        div()
                            .w_full()
                            .max_w(WIDTH)
                            .type_style(theme::PAGE_TITLE)
                            .child(t!(title).into_owned()),
                    ),
            )
            .when_some(self.toolbar, |d, toolbar| {
                d.child(
                    h_flex()
                        .flex_none()
                        .justify_center()
                        .px(inset)
                        .mb_2()
                        .child(toolbar),
                )
            })
            .child(viewport)
    }
}

pub(in crate::ui) fn group(id: &'static str, cx: &App) -> GroupBox {
    GroupBox::new()
        .fill()
        .id(id)
        .flex_none()
        .gap_2()
        .title_style(
            StyleRefinement::default()
                .type_style(theme::SECTION_TITLE)
                .text_color(cx.theme().foreground),
        )
        .content_style(
            StyleRefinement::default()
                .gap_0()
                .p_0()
                .rounded(cx.theme().radius_tokens().xl),
        )
}

impl SettingRow {
    pub(in crate::ui) fn with_progress(self, id: &'static str, value: f32, cx: &App) -> Self {
        let progress = Progress::new(id)
            .small()
            .color(cx.theme().blue)
            .value(value);
        Self(
            v_flex()
                .child(self.0)
                .child(div().mx_2().pb_3().child(progress)),
        )
    }
}

pub(in crate::ui) fn rows(items: impl IntoIterator<Item = SettingRow>, cx: &App) -> Div {
    let space = cx.theme().spacing_tokens();
    let mut body = v_flex().px(space.sm).py(space.xxs);
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            body = body.child(
                Separator::horizontal()
                    .color(settings::divider(cx))
                    .mx(space.sm),
            );
        }
        body = body.child(item.0);
    }
    body
}

pub(in crate::ui) fn section(
    id: &'static str,
    title: String,
    items: impl IntoIterator<Item = SettingRow>,
    cx: &App,
) -> Section {
    Section(group(id, cx).title(title).child(rows(items, cx)))
}

pub(in crate::ui) fn preview(
    id: &'static str,
    title: String,
    image: impl IntoElement,
    controls: impl IntoIterator<Item = SettingRow>,
    width: Pixels,
    cx: &App,
) -> Section {
    let radius = cx.theme().radius_tokens().xl;
    let space = cx.theme().spacing_tokens();
    let available = (width - space.xl * 2.).min(WIDTH);
    // Leave room for a label, a slider and its numeric value in the controls column.
    let narrow = available / 2. < LABEL_WIDTH + NUMBER_WIDTH + space.sm * 4. + space.md * 2.;
    Section(
        group(id, cx).title(title).child(
            div()
                .flex()
                .when(narrow, |d| d.flex_col())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(!narrow, |d| d.w_1_2().rounded_l(radius))
                        .when(narrow, |d| d.rounded_t(radius))
                        .h(PREVIEW_HEIGHT)
                        .bg(settings::preview_background(cx))
                        .child(image),
                )
                .child(
                    rows(controls, cx)
                        .when(!narrow, |d| d.flex_1())
                        .min_w_0()
                        .justify_center(),
                ),
        ),
    )
}

fn hint(text: String, cx: &App) -> Div {
    div()
        .type_style(theme::CAPTION)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn row(cx: &App) -> Div {
    let space = cx.theme().spacing_tokens();
    h_flex().min_h(ROW_HEIGHT).p(space.sm).gap(space.md)
}

fn description(text: String, cx: &App) -> Div {
    div()
        .type_style(theme::DESCRIPTION)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn label(title: impl IntoElement, note: Option<Div>) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .type_style(theme::BODY)
        .gap(NOTE_GAP)
        .child(title)
        .children(note)
}

pub(in crate::ui) fn setting(
    title: String,
    note: Option<String>,
    control: impl Into<Control>,
    cx: &App,
) -> SettingRow {
    control_row(title, note, control.into(), cx)
}

fn control_row(
    title: impl IntoElement,
    note: Option<String>,
    control: Control,
    cx: &App,
) -> SettingRow {
    editor_row(title, note, control.0.flex_none(), false, cx)
}

pub(in crate::ui) fn editor_row(
    title: impl IntoElement,
    note: Option<String>,
    control: Div,
    stacked: bool,
    cx: &App,
) -> SettingRow {
    let note = note.map(|text| description(text, cx));
    if stacked {
        return SettingRow(
            row(cx).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .type_style(theme::BODY)
                    .child(title)
                    .child(control)
                    .children(note),
            ),
        );
    }
    SettingRow(
        row(cx)
            .flex_wrap()
            .justify_end()
            .gap_y_1()
            .child(label(title, note).flex_basis(LABEL_WIDTH))
            .child(control),
    )
}

pub(in crate::ui) fn toggle(
    key: &'static str,
    description: Option<String>,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> SettingRow {
    let title = t!(key).into_owned();
    let switch = Switch::new(key)
        .small()
        .color(cx.theme().blue)
        .accessibility_label(title.clone())
        .checked(checked)
        .on_change(on_change);
    setting(title, description, Control(div().child(switch)), cx)
}

pub(in crate::ui) fn field(title: String, input: Input, note: String, cx: &App) -> SettingRow {
    let control = input
        .small()
        .h(theme::CONTROL_HEIGHT)
        .aria_label(title.clone());
    setting(
        title,
        Some(note),
        Control(div().w(theme::CONTROL_WIDTH).child(control)),
        cx,
    )
}

pub(in crate::ui) fn number_pair(fields: [(&str, Control); 2], cx: &App) -> Control {
    Control(h_flex().gap_2().children(fields.map(|(label, input)| {
        h_flex()
            .gap_1()
            .child(hint(t!(label).into_owned(), cx))
            .child(input.0.w(PAIRED_WIDTH))
    })))
}

pub(in crate::ui) fn segmented(
    id: &'static str,
    labels: impl IntoIterator<Item = String>,
    selected: usize,
    on_click: impl Fn(&usize, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Control {
    let tabs = TabBar::new(id)
        .segmented()
        .small()
        .w(theme::CONTROL_WIDTH)
        .bg(settings::segmented_background(cx))
        .last_empty_space(div())
        .children(
            labels
                .into_iter()
                .map(|label| Tab::new().label(label).flex_1()),
        )
        .selected_index(selected)
        .on_click(on_click);
    Control(div().child(tabs))
}

pub(in crate::ui) fn slider(
    title: String,
    slider: &Entity<SliderState>,
    value: Control,
    cx: &App,
) -> SettingRow {
    let control = Slider::new(slider)
        .bg(cx.theme().blue)
        .accessibility_label(title.clone());
    SettingRow(
        row(cx)
            .child(title)
            .child(div().flex_1().min_w_0().child(control))
            .child(value.0),
    )
}
