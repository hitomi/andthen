use super::markdown::preserve_breaks;
use crate::ui::actions::FollowUp;
use crate::ui::theme::{self, Typography, overlay};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon,
    input::{Editor, EditorState},
    label::Label,
    native_menu::NativeMenu,
    scroll::ScrollableElement,
    text::{TextView, TextViewState},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;

actions!(viewer, [CopyText]);

const HEADER: Pixels = px(26.);

fn markdown(document: &Entity<TextViewState>) -> TextView {
    TextView::new(document)
        .selectable(true)
        .scrollable(true)
        .size_full()
        .type_style(theme::READING)
}

pub(in crate::ui) enum TextDisplay {
    Plain(ScrollHandle),
    Markdown(Entity<TextViewState>),
    Code(Entity<EditorState>),
}

impl TextDisplay {
    pub fn append(&self, chunk: &str, cx: &mut App) {
        match self {
            Self::Plain(scroll) => {
                if -scroll.offset().y >= scroll.max_offset().y {
                    scroll.scroll_to_bottom();
                }
            }
            Self::Markdown(doc) => doc.update(cx, |doc, cx| {
                if doc.list_state().item_count() == 0 {
                    doc.list_state().set_follow_mode(FollowMode::Tail);
                }
                doc.push_str(chunk, cx);
            }),
            Self::Code(_) => {}
        }
    }

    pub fn view(&self, text: impl Into<SharedString>) -> AnyElement {
        match self {
            Self::Plain(scroll) => div()
                .id("plain-text")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll)
                .vertical_scrollbar(scroll)
                .child(Label::new(text).selectable(true).type_style(theme::READING))
                .into_any_element(),
            Self::Code(editor) => Editor::new(editor)
                .readonly(true)
                .appearance(false)
                .h(relative(1.))
                .into_any_element(),
            Self::Markdown(document) => markdown(document).into_any_element(),
        }
    }
}

pub struct TextViewer {
    source: SharedString,
    document: Entity<TextViewState>,
}

impl TextViewer {
    pub async fn new(source: SharedString, reflow: bool, cx: &mut AsyncApp) -> Self {
        let mut text = source.clone();
        if !reflow && text.contains(['\r', '\n']) {
            text = cx
                .background_spawn(async move { preserve_breaks(&text).into() })
                .await;
        }
        let document = cx.new(|cx| TextViewState::markdown(&text, cx));
        Self { source, document }
    }

    pub(in crate::ui) fn min_pin_height() -> Pixels {
        HEADER + theme::READING.metrics().1 + theme::PIN_GRIP_SIZE
    }

    pub(in crate::ui) fn pin_height(
        &self,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Pixels> {
        // Kit measures synchronously. Leave long documents to its scrolling renderer.
        if self.source.len() > 4 * 1024 {
            return None;
        }
        let width = width - cx.theme().spacing_tokens().lg * 2.;
        let content = markdown(&self.document).measure(width, window, cx).ok()?;
        Some((HEADER + content.height.ceil() + theme::PIN_GRIP_SIZE).max(Self::min_pin_height()))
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
        let input = self.source.clone();
        let card = div()
            .on_action(move |action: &FollowUp, _, cx| {
                action.run(andthen_next::Content::Text(input.clone().into()), cx);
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
                .child(markdown(&self.document)),
        )
    }
}
