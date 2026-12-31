use super::*;
use crate::ui::viewer::Source;
use gpui_component::{
    Disableable,
    empty::{Empty, EmptyContent, EmptyHeader, EmptyTitle},
    h_virtual_list,
    tooltip::Tooltip,
};
use std::rc::Rc;

const THUMB: Pixels = px(50.);

pub(super) enum Preview {
    Loading { _task: Task<()> },
    Ready(Viewer),
    Unavailable,
}

impl LibraryPanel {
    pub(in crate::ui) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.immersive = false;
        if self.preview.take().is_some() {
            self.navigation += 1;
            self.reveal_selection = true;
        }
        cx.notify();
    }

    pub(super) fn open_preview(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.select(ix) {
            return;
        }
        window.focus(&self.focus, cx);
        self.reveal_frame(ix, ScrollStrategy::Center, cx);
        self.load_preview(ix, cx);
    }

    fn reveal_frame(&mut self, ix: usize, strategy: ScrollStrategy, cx: &mut Context<Self>) {
        self.strip.scroll_to_item(ix, strategy);
        if ix + 2 >= self.items().len() {
            self.next_page(cx);
        }
    }

    fn load_preview(&mut self, ix: usize, cx: &mut Context<Self>) {
        let item = &self.items()[ix];
        let path = self.asset_path(item.library, item.path.clone(), cx);
        // Replacing the task cancels the previous load, even during rapid navigation.
        let task = cx.spawn(async move |this, cx| {
            let result = async { Source::from(path.await?).load(true, cx).await }.await;
            let _ = this.update(cx, |this, cx| {
                this.preview = Some(match result {
                    Ok(viewer) => Preview::Ready(viewer),
                    Err(_) => Preview::Unavailable,
                });
                cx.notify();
            });
        });
        self.preview = Some(Preview::Loading { _task: task });
        cx.notify();
    }

    pub(super) fn step_preview(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self
            .selected()
            .and_then(|ix| ix.checked_add_signed(if forward { 1 } else { -1 }))
        {
            self.open_preview(ix, window, cx);
        }
    }

    pub(super) fn toggle_focus(&mut self, cx: &mut Context<Self>) {
        self.immersive = !self.immersive;
        if let Some(ix) = self.selected() {
            self.strip.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    pub(super) fn sync_preview(&mut self, changed: bool, cx: &mut Context<Self>) {
        if self.preview.is_none() {
            return;
        }
        let Some(ix) = self.selected() else {
            self.close_preview(cx);
            return;
        };
        self.reveal_frame(ix, ScrollStrategy::Nearest, cx);
        if changed || matches!(self.preview, Some(Preview::Unavailable)) {
            self.load_preview(ix, cx);
        }
    }

    pub(super) fn detail_page(&self, preview: &Preview, ix: usize, cx: &Context<Self>) -> Div {
        let content = match preview {
            Preview::Ready(viewer) => viewer.embedded(cx),
            Preview::Loading { .. } => {
                let mut stage = h_flex().size_full().justify_center();
                if let Some(image) = self.thumbnails.get(&self.items()[ix]) {
                    stage = stage
                        .p(cx.theme().spacing_tokens().lg)
                        .pb(theme::CONTROL_HEIGHT + cx.theme().spacing_tokens().lg)
                        .child(
                            img(image.clone())
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        );
                } else {
                    stage = stage.child(Spinner::new());
                }
                stage.into_any_element()
            }
            Preview::Unavailable => Empty::new()
                .size_full()
                .header(
                    EmptyHeader::new()
                        .title(EmptyTitle::new().child(t!("library.no_preview").into_owned())),
                )
                .content(
                    EmptyContent::new().child(
                        Button::new("locate-file")
                            .small()
                            .icon(IconName::FolderOpen)
                            .label(t!("library.reveal").into_owned())
                            .on_click(cx.listener(|this, _, _, cx| this.reveal(cx))),
                    ),
                )
                .into_any_element(),
        };
        let stage = div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(content)
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                if !crate::viewer::wheel_browses(event, cx)
                    || crate::platform::precise_scroll(event.delta)
                {
                    return;
                }
                let dy = event.delta.pixel_delta(px(1.)).y;
                if dy != px(0.) {
                    this.step_preview(dy < px(0.), window, cx);
                    cx.stop_propagation();
                }
            }));
        let page = v_flex().size_full().child(stage);
        if self.immersive {
            return page;
        }
        let gap = cx.theme().spacing_tokens().sm;
        let count = self.items().len();
        let list = h_virtual_list(
            cx.entity(),
            "filmstrip",
            Rc::new(vec![size(THUMB, THUMB); count]),
            |this, range, _, cx| {
                // Kit also requests a single item to measure the cross axis.
                if range.len() > 1 || this.items().len() == 1 {
                    this.load_visible(range.clone(), 0, cx);
                }
                range.map(|i| this.film_frame(i, cx)).collect()
            },
        )
        .track_scroll(&self.strip)
        .gap(gap)
        .size_full();
        let arrow = |forward, icon, key: &'static str, disabled| {
            let label = format!("library.{key}");
            let label = t!(label.as_str()).into_owned();
            icon_button(
                key,
                icon,
                shortcut_hint(label, "library", key, cx),
                cx.listener(move |this, _, w, cx| this.step_preview(forward, w, cx)),
            )
            .disabled(disabled)
        };
        page.child(
            h_flex()
                .flex_none()
                .justify_center()
                .px_2()
                .py_2()
                .gap(gap)
                .child(arrow(false, IconName::ChevronLeft, "previous", ix == 0))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .h(THUMB)
                        .w((THUMB + gap) * count as f32 - gap)
                        .child(list),
                )
                .child(arrow(true, IconName::ChevronRight, "next", ix + 1 == count)),
        )
    }

    fn film_frame(&self, ix: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = self.selected() == Some(ix);
        let label = asset::title(&self.items()[ix]);
        let space = cx.theme().spacing_tokens().xs;
        let border = px(2.);
        let hover = cx.theme().list_hover;
        div()
            .id(("film-frame", ix))
            .size(THUMB)
            .border(border)
            .border_color(gpui::transparent_black())
            .p(space)
            .rounded(cx.theme().radius_tokens().lg)
            .bg(if selected {
                cx.theme().sidebar_accent
            } else {
                cx.theme().background
            })
            .when(selected, |d| d.border_color(cx.theme().sidebar_primary))
            .when(!selected, |d| {
                d.cursor_pointer().hover(move |s| s.bg(hover))
            })
            .child(self.thumbnails.render(
                &self.items()[ix],
                THUMB - (space + border) * 2.,
                px(0.),
                cx,
            ))
            .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !selected {
                    this.open_preview(ix, window, cx);
                }
            }))
    }
}
