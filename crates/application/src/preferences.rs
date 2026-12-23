//! Settings edits are transactions on the latest workspace projection. No
//! session or file-system references cross the application picker boundary.
pub mod hotkeys;
mod notifications;
mod panel;
mod profile;
pub mod recognition;
pub mod tools;
pub use profile::{Language, Profile};

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Blocklist,
    Allowlist,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PinWheel {
    #[default]
    Zoom,
    Opacity,
    Disabled,
}

impl PinWheel {
    pub const ALL: [Self; 3] = [Self::Zoom, Self::Opacity, Self::Disabled];

    pub fn tag(self) -> &'static str {
        match self {
            Self::Zoom => "zoom",
            Self::Opacity => "opacity",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub record: bool,
    pub copy_hint: bool,
    pub bubble: bool,
    pub ignored_copies: BTreeSet<String>,
    pub ignored_selections: BTreeSet<String>,
    pub allowed_selections: BTreeSet<String>,
    pub selection_app_mode: Mode,
}

fn valid_bundle(id: &str) -> bool {
    if id.is_empty() || id.chars().any(char::is_control) || id.contains(['/', '\\', ':']) {
        return false;
    }
    // The Windows platform supplies a process basename. Spaces inside an
    // executable name must not silently disable an exclusion.
    !id.chars().any(char::is_whitespace) || (id.len() > 4 && id.ends_with(".exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn privacy_list_preserves_executable_names_with_spaces() {
        assert!(valid_bundle("my notes.exe"));
        assert!(!valid_bundle("org.invalid bundle"));
        assert!(!valid_bundle("C:\\notes.exe"));
        assert!(!valid_bundle("/bad/name.exe"));
        assert!(!valid_bundle("bad\nname.exe"));
    }

    #[test]
    fn paused_history_never_enables_hints_or_bypasses_consent() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let profile = Profile::open(&root);
        profile.panel_edit("hint", "", "1", true);
        assert!(!profile.panel().0.copy_hint);
        assert_eq!(profile.panel_edit("history", "", "1", true), None);
        assert!(!profile.panel().0.record && !root.exists());
        assert!(profile.set_history(true));
        profile.panel_edit("hint", "", "1", true);
        profile.panel_edit("history", "", "0", true);
        assert!(profile.panel().0.copy_hint && !profile.hints_enabled());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn modal_return_cannot_change_a_hidden_list() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let profile = Profile::open(&root);
        let picked = || vec![Some("org.sample".to_owned()), None];
        profile.panel_edit("list", "", "allowlist", true);
        assert!(!profile.add_applications("blocklist", picked(), true));
        assert!(profile.panel().0.ignored_selections.is_empty());
        assert!(profile.notice().is_empty());
        assert!(profile.add_applications("history", picked(), true));
        assert!(profile.notice().contains("identifier"));
        assert!(!profile.add_applications("history", picked(), true));
        let ids = profile.panel().0.ignored_copies;
        assert_eq!(ids.len(), 1);
        assert!(!profile.remove_applications("blocklist", &ids, true));
        assert!(profile.remove_applications("history", &ids, true));
        assert!(!profile.remove_applications("history", &ids, true));
        assert!(Profile::open(&root).panel().0.ignored_copies.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
