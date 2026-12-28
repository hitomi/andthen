use std::{collections::HashMap, sync::LazyLock};

pub static KEYMAP: LazyLock<Keymap> = LazyLock::new(|| {
    serde_saphyr::from_str(include_str!("../keymap.yml")).expect("Invalid keymap.yml")
});

#[derive(serde::Deserialize)]
pub struct Keymap {
    pub app: HashMap<String, String>,
    pub global: HashMap<String, String>,
    pub pin: HashMap<String, String>,
    pub editor: HashMap<String, Vec<String>>,
    pub video: HashMap<String, String>,
    pub capture: HashMap<CaptureShortcut, String>,
}

#[derive(Clone, Copy, Eq, PartialEq, Hash, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureShortcut {
    ToggleDisplay,
    LiveWindow,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    Confirm,
    Cancel,
    Refresh,
}

pub fn pressed(event: &gpui::KeyDownEvent, binding: &str, cx: &gpui::App) -> bool {
    !event.is_held
        && gpui::Keystroke::parse_with_os(binding, cx.platform_info().os).is_ok_and(|key| {
            event
                .keystroke
                .should_match(&gpui::KeybindingKeystroke::from_keystroke(key))
        })
}
