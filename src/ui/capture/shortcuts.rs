use super::*;
pub(super) use crate::keymap::CaptureShortcut as Shortcut;

struct Shortcuts(Vec<(Shortcut, KeybindingKeystroke)>);
impl Global for Shortcuts {}

pub(super) fn init(cx: &mut App) {
    let os = cx.platform_info().os;
    cx.set_global(Shortcuts(
        crate::keymap::KEYMAP
            .capture
            .iter()
            .map(|(&action, key)| {
                let stroke = Keystroke::parse_with_os(key, os).expect("Invalid capture shortcut");
                (action, KeybindingKeystroke::from_keystroke(stroke))
            })
            .collect(),
    ));
}

pub(super) fn pressed(key: &Keystroke, cx: &App) -> Option<Shortcut> {
    cx.global::<Shortcuts>()
        .0
        .iter()
        .find_map(|(action, binding)| key.should_match(binding).then_some(*action))
}

pub(super) fn released(key: &Keystroke, cx: &App) -> Option<Shortcut> {
    cx.global::<Shortcuts>()
        .0
        .iter()
        .find_map(|(action, binding)| (binding.key() == key.key).then_some(*action))
}
