use super::Output;
use crate::keymap::Keymap;
use gpui::{App, Keystroke};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shortcut {
    ToggleDisplay,
    ToggleLoupe,
    CycleColorFormat,
    PickColor,
    LiveWindow,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    Submit(Output),
    Cancel,
    Refresh,
}

pub(super) fn pressed(key: &Keystroke, cx: &App) -> Option<Shortcut> {
    Some(match Keymap::action("capture", key, cx)? {
        "toggle-display" => Shortcut::ToggleDisplay,
        "toggle-loupe" => Shortcut::ToggleLoupe,
        "cycle-color-format" => Shortcut::CycleColorFormat,
        "pick-color" => Shortcut::PickColor,
        "live-window" => Shortcut::LiveWindow,
        "move-left" => Shortcut::MoveLeft,
        "move-right" => Shortcut::MoveRight,
        "move-up" => Shortcut::MoveUp,
        "move-down" => Shortcut::MoveDown,
        "confirm" => Shortcut::Submit(Output::Confirm),
        "cancel" => Shortcut::Cancel,
        "refresh" => Shortcut::Refresh,
        _ => return None,
    })
}
