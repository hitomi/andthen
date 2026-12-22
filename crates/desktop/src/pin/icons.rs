use andthen_core::pins::Motion;
use gpui_component::Icon;
use gpui_kit_assets::IconName;

pub(crate) fn fold(folded: bool) -> IconName {
    if folded {
        IconName::Maximize2
    } else {
        IconName::Minimize2
    }
}

pub(crate) fn motion(mode: Motion) -> Icon {
    let svg: &[u8] = match mode {
        Motion::Still => return IconName::CirclePause.into(),
        Motion::Bounce => include_bytes!("icons/bounce.svg"),
        Motion::Follow => include_bytes!("icons/follow.svg"),
        Motion::Dodge => include_bytes!("icons/dodge.svg"),
    };
    Icon::default().data(svg)
}
