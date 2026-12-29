use crate::ui::theme::{self, Typography, overlay};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon,
    native_menu::NativeMenu,
    text::{TextView, TextViewState},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

actions!(viewer, [CopyText]);

const HEADER: Pixels = px(26.);

pub struct TextViewer {
    source: SharedString,
    document: Entity<TextViewState>,
}

impl TextViewer {
    pub fn new(source: SharedString, cx: &mut App) -> Self {
        // Keep the document's selection and scroll state while only the tile is visible.
        let document = cx.new(|cx| TextViewState::markdown(&source, cx));
        Self { source, document }
    }

    pub fn can_drag(&self, position: Point<Pixels>) -> bool {
        position.y <= HEADER
    }

    pub fn menu(&self, menu: NativeMenu) -> NativeMenu {
        menu.menu(t!("viewer.copy_source").into_owned(), Box::new(CopyText))
    }

    pub fn view(&self, folded: bool, floating: bool, cx: &App) -> Div {
        let theme = cx.theme();
        let space = theme.spacing_tokens();
        let source = self.source.clone();
        let card = div()
            .capture_action(|_: &gpui_component::input::Copy, window, cx| {
                let selection = gpui_base::TextSelection::selected_text(window, cx);
                let text = selection.trim();
                if !text.is_empty() {
                    crate::clipboard::write(text, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(move |_: &CopyText, _, cx| {
                crate::clipboard::write(source.as_ref(), cx);
            })
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground);
        if folded {
            return card.items_center().justify_center().child(
                Icon::new(IconName::FileText)
                    .size(space.xl)
                    .text_color(theme.primary),
            );
        }
        // Keep selection and scrolling in the document. The top grip moves the window.
        card.when(floating, |d| {
            d.child(
                div()
                    .h(HEADER)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(space.xxl)
                            .h(space.xs)
                            .rounded_full()
                            .bg(overlay::text_grip(cx)),
                    ),
            )
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .cursor_text()
                .px(space.lg)
                .when(floating, |d| d.pb(theme::PIN_GRIP_SIZE))
                .when(!floating, |d| d.py(space.lg))
                .child(
                    TextView::new(&self.document)
                        .selectable(true)
                        .scrollable(true)
                        .size_full()
                        .type_style(theme::READING),
                ),
        )
    }
}
