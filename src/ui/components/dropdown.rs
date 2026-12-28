use crate::ui::theme;
use gpui::{Anchor, AnyElement, App, Context, ElementId, SharedString, Window, prelude::*};
use gpui_component::{
    Sizable,
    button::Button,
    menu::{DropdownMenu, PopupMenu, PopupMenuItem},
};

pub(in crate::ui) struct Dropdown(AnyElement);

impl IntoElement for Dropdown {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        self.0
    }
}

pub(in crate::ui) fn dropdown_menu(
    id: impl Into<ElementId>,
    title: &str,
    value: impl Into<SharedString>,
    tooltip: Option<String>,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> Dropdown {
    let value = value.into();
    let button = Button::new(id)
        .small()
        .w(theme::CONTROL_WIDTH)
        .h(theme::CONTROL_HEIGHT)
        .accessibility_label(format!("{title}  {value}"))
        .label(value)
        .dropdown_caret(true)
        .when_some(tooltip, |button, text| button.tooltip(text))
        .dropdown_menu_with_anchor(Anchor::TopRight, menu);
    Dropdown(button.into_any_element())
}

pub(in crate::ui) fn dropdown<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    title: String,
    current: T,
    options: impl IntoIterator<Item = T>,
    label: fn(&T) -> String,
    select: impl Fn(T, &mut App) + Clone + 'static,
) -> Dropdown {
    let options: Vec<_> = options.into_iter().collect();
    dropdown_menu(id, &title, label(&current), None, move |mut menu, _, _| {
        for option in &options {
            let value = option.clone();
            let select = select.clone();
            menu = menu.item(
                PopupMenuItem::new(label(option))
                    .checked(option == &current)
                    .on_click(move |_, _, cx| select(value.clone(), cx)),
            );
        }
        menu
    })
}
