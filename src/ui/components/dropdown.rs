use gpui::{Anchor, App, ElementId, IntoElement};
use gpui_component::{
    button::Button,
    menu::{DropdownMenu, PopupMenuItem},
};

pub(crate) fn dropdown<T: Clone + PartialEq + 'static>(
    id: impl Into<ElementId>,
    current: T,
    options: impl IntoIterator<Item = T>,
    label: fn(&T) -> String,
    select: fn(T, &mut App),
) -> impl IntoElement {
    let options: Vec<_> = options.into_iter().collect();
    Button::new(id)
        .label(label(&current))
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
            for option in &options {
                let value = option.clone();
                menu = menu.item(
                    PopupMenuItem::new(label(option))
                        .checked(option == &current)
                        .on_click(move |_, _, cx| select(value.clone(), cx)),
                );
            }
            menu
        })
}
