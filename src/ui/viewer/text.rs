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
        let source = self.source.clone();
        let card = div()
            .on_action(move |_: &CopyText, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(source.to_string()));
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
                    .size(px(22.))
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
                            .w(px(34.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme.muted_foreground.opacity(0.42)),
                    ),
            )
        })
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .cursor_text()
                .px(px(16.))
                .when(floating, |d| d.pb(px(22.)))
                .when(!floating, |d| d.py(px(16.)))
                .child(
                    TextView::new(&self.document)
                        .selectable(true)
                        .scrollable(true)
                        .size_full()
                        .text_size(px(15.)),
                ),
        )
    }
}
