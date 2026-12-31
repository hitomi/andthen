use super::*;
use gpui_component::{
    empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle},
    scroll::ScrollableElement,
    slider::{Slider, SliderEvent},
};
use std::ops::Range;

const ZOOM_WIDTH: Pixels = px(120.);
const FOOTER_HEIGHT: Pixels = px(40.);
const CARD_PADDING: Pixels = px(1.);
const INSET: Pixels = px(10.);
const CAPTION_HEIGHT: Pixels = px(34.);

// The row renderer also handles measurement and partial repaints. Only the
// decoration gets the full viewport after scrolling and layout.
struct VisibleCards {
    panel: Entity<LibraryPanel>,
    columns: usize,
}

impl UniformListDecoration for VisibleCards {
    fn compute(
        &self,
        rows: Range<usize>,
        _: Bounds<Pixels>,
        _: Point<Pixels>,
        _: Pixels,
        _: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.panel.update(cx, |panel, cx| {
            let end = (rows.end * self.columns).min(panel.items().len());
            panel.load_visible(rows.start * self.columns..end, self.columns * 2, cx);
        });
        gpui::Empty.into_any_element()
    }
}

impl LibraryPanel {
    pub(super) fn zoom_slider(cx: &mut Context<Self>) -> Entity<SliderState> {
        let slider = cx.new(|cx| {
            SliderState::new()
                .min(110.)
                .max(300.)
                .step(1.)
                .default_value(cx.global::<Layout>().thumbnail_size.clamp(110., 300.))
        });
        cx.subscribe(&slider, |_, _, event, cx| {
            if let SliderEvent::Release(value) = event {
                Layout::update(cx, |s| s.thumbnail_size = value.start());
            }
            cx.notify();
        })
        .detach();
        slider
    }

    pub(super) fn grid(&mut self, mut viewport: Size<Pixels>, cx: &Context<Self>) -> AnyElement {
        viewport.height = (viewport.height - FOOTER_HEIGHT).max(px(0.));
        let Some(grid) = self.cards(viewport, cx) else {
            if self.loading() {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new())
                    .into_any_element();
            }
            let first = self.roots.is_empty();
            let header = EmptyHeader::new()
                .title(
                    EmptyTitle::new().child(
                        if first {
                            t!("library.add")
                        } else {
                            t!("library.empty")
                        }
                        .into_owned(),
                    ),
                )
                .when(first, |h| {
                    h.description(
                        EmptyDescription::new().child(t!("library.screenshot_hint").into_owned()),
                    )
                });
            return Empty::new()
                .size_full()
                .header(header)
                .when(first, |e| {
                    e.content(
                        EmptyContent::new().child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("create")
                                        .primary()
                                        .label(t!("library.create").into_owned())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pick(
                                                Add::Create,
                                                Some(Destination::Screenshots),
                                                cx,
                                            )
                                        })),
                                )
                                .child(
                                    Button::new("mount")
                                        .label(t!("library.mount").into_owned())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pick(
                                                Add::Mount,
                                                Some(Destination::Screenshots),
                                                cx,
                                            )
                                        })),
                                ),
                        ),
                    )
                })
                .into_any_element();
        };
        let count = format!(
            "{}{}",
            self.items().len(),
            if self.has_more() { "+" } else { "" }
        );
        v_flex()
            .size_full()
            .child(grid)
            .child(
                h_flex()
                    .h(FOOTER_HEIGHT)
                    .flex_shrink_0()
                    .px_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .text_color(cx.theme().muted_foreground)
                    .justify_between()
                    .child(t!("library.count", count = count).into_owned())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::LayoutGrid).size(theme::ICON))
                            .child(
                                div().w(ZOOM_WIDTH).child(
                                    Slider::new(&self.slider)
                                        .accessibility_label(t!("library.zoom").into_owned()),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn cards(&mut self, viewport: Size<Pixels>, cx: &Context<Self>) -> Option<Div> {
        let gap = cx.theme().spacing_tokens().md;
        let width = (viewport.width - INSET * 2.).max(gap * 2.);
        let target = px(self.slider.read(cx).value().start());
        let columns = (((width + gap) / (target + gap)).round() as usize).max(1);
        let cell = (width + gap) / columns as f32 - gap;
        let row_height = cell + CAPTION_HEIGHT + CARD_PADDING * 2. + gap;
        // Measure while scanning too, before the first page requests cached thumbnails.
        self.preload_count = columns * (viewport.height / row_height).ceil() as usize;
        if self.items().is_empty() {
            return None;
        }
        if std::mem::take(&mut self.reveal_selection)
            && let Some(ix) = self.selected()
        {
            self.scroll
                .scroll_to_item(ix / columns, ScrollStrategy::Nearest);
        }
        let rows = self.items().len().div_ceil(columns);
        let list = uniform_list(
            "assets",
            rows,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range
                    .map(|row| {
                        let start = row * columns;
                        let end = (start + columns).min(this.items().len());
                        h_flex()
                            .w_full()
                            .h(row_height)
                            .px(INSET)
                            .gap(gap)
                            .children((start..end).map(|ix| this.card(ix, cell, cx)))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .with_decoration(VisibleCards {
            panel: cx.entity(),
            columns,
        })
        .track_scroll(&self.scroll)
        .size_full();
        Some(
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .child(list)
                .vertical_scrollbar(&self.scroll),
        )
    }

    fn card(&self, ix: usize, width: Pixels, cx: &Context<Self>) -> impl IntoElement {
        let item = &self.items()[ix];
        let selected = self.selected() == Some(ix);
        let style = theme::asset_card(selected, cx);
        let inner_radius = cx.theme().radius_tokens().xl;
        let radius = inner_radius + CARD_PADDING;
        v_flex()
            .id(("asset", ix))
            .w(width)
            .flex_shrink_0()
            .rounded(radius)
            .overflow_hidden()
            .relative()
            .p(CARD_PADDING)
            .bg(style.background)
            .shadow(style.shadows)
            .child(self.thumbnails.render(item, width, inner_radius, cx))
            .child(
                h_flex()
                    .h(CAPTION_HEIGHT)
                    .rounded_b(inner_radius)
                    .px(cx.theme().spacing_tokens().md)
                    .type_style(theme::CAPTION)
                    .bg(style.caption)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(asset::title(item)),
                    ),
            )
            .child(
                div()
                    .id(("asset-border", ix))
                    .absolute()
                    .inset_0()
                    .rounded(radius)
                    .border_1()
                    .border_color(style.border)
                    .when(!selected, |d| d.hover(move |s| s.border_color(style.hover))),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if !this.select(ix) {
                        return;
                    }
                    window.focus(&this.focus, cx);
                    Self::asset_menu(&this.items()[ix], cx).show(e.position, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.click_count() == 2 {
                    this.open_preview(ix, window, cx);
                } else if this.select(ix) {
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
            }))
    }
}
