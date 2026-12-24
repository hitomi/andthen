use std::{collections::HashMap, sync::LazyLock};

pub static KEYMAP: LazyLock<Keymap> = LazyLock::new(|| {
    serde_saphyr::from_str(include_str!("../keymap.yml")).expect("Invalid keymap.yml")
});

#[derive(serde::Deserialize)]
pub struct Keymap {
    pub global: HashMap<String, String>,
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
