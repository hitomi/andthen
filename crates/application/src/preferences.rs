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

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    pub tab: String,
    pub op: String,
    pub id: String,
    pub value: String,
    pub trial: bool,
    pub requesting: bool,
    pub bundled: bool,
    /// Supplied exclusively on return from the native picker. None entries
    /// correspond to packages without a usable application identity.
    pub picked: Option<Vec<Option<String>>>,
}

#[derive(Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Effect {
    #[default]
    None,
    AuthorizeHistory,
    CheckAccessibility,
    RefreshHistory,
    ChooseApplications,
    Language,
    Fold,
    Wheel(PinWheel),
    OpenActions,
    Notify,
    DisableNotifications,
    NoBundle,
    PermissionAction,
    Guide,
    RefreshPermissions,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub input: Input,
    pub effect: Effect,
    pub unrecognized: bool,
}

impl Input {
    pub fn edited(mut self, command: Edit) -> Receipt {
        use Effect::*;
        let mut unrecognized = false;
        let id = command.id.as_str();
        let value = command.value.as_str();
        let flag = value == "1";
        let boolean = flag || value == "0";
        let general = command.tab == "tab.general";
        let privacy = command.tab == "tab.privacy";
        let active = match self.selection_app_mode {
            Mode::Allowlist => "allowlist",
            Mode::Blocklist => "blocklist",
        };
        // A modal application picker can return after the list, mode or tab
        // changed. Revalidate against today's destination and merge by ID.
        let effect = match command.op.as_str() {
            "disableSelection" if command.tab == "selection" && valid_bundle(value) => {
                match self.selection_app_mode {
                    Mode::Allowlist => self.allowed_selections.remove(value),
                    Mode::Blocklist => self.ignored_selections.insert(value.to_owned()),
                };
                None
            }
            "add" | "remove" if (general && id == active) || (privacy && id == "history") => {
                let list = if privacy {
                    &mut self.ignored_copies
                } else if id == "allowlist" {
                    &mut self.allowed_selections
                } else {
                    &mut self.ignored_selections
                };
                let before = list.len();
                if command.op == "add" {
                    let Some(picked) = command.picked else {
                        return Receipt {
                            input: self,
                            effect: ChooseApplications,
                            unrecognized: false,
                        };
                    };
                    for item in picked {
                        if let Some(bundle) = item.filter(|x| valid_bundle(x)) {
                            list.insert(bundle);
                        } else {
                            unrecognized = true;
                        }
                    }
                } else if let Ok(ids) = serde_json::from_str::<Vec<String>>(value) {
                    for item in ids {
                        list.remove(&item);
                    }
                }
                if privacy && before != list.len() {
                    RefreshHistory
                } else {
                    None
                }
            }
            "guide" if privacy => Guide,
            "check" if privacy => RefreshPermissions,
            op if privacy && op.starts_with("access.") => PermissionAction,
            "history" if general && flag => AuthorizeHistory,
            "history" if general && boolean => {
                self.record = false;
                None
            }
            "hint" if general && boolean && self.record => {
                self.copy_hint = flag;
                None
            }
            "bubble" if general && boolean => {
                self.bubble = flag;
                if flag { CheckAccessibility } else { None }
            }
            "list" if general => {
                match value {
                    "blocklist" => self.selection_app_mode = Mode::Blocklist,
                    "allowlist" => self.selection_app_mode = Mode::Allowlist,
                    _ => {}
                }
                None
            }
            "language"
                if general && !command.trial && matches!(value, "system" | "zh-Hans" | "en") =>
            {
                Language
            }
            "notifications" if general && boolean && !command.requesting => {
                if !flag {
                    DisableNotifications
                } else if command.bundled {
                    Notify
                } else {
                    NoBundle
                }
            }
            "fold" if general && boolean => Fold,
            "pin.wheel" if general => PinWheel::ALL
                .into_iter()
                .find(|mode| mode.tag() == value)
                .map(Wheel)
                .unwrap_or_default(),
            "manage" if general => OpenActions,
            _ => None,
        };
        Receipt {
            input: self,
            effect,
            unrecognized,
        }
    }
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

    fn edit(op: &str, value: &str) -> Edit {
        Edit {
            tab: "tab.general".into(),
            op: op.into(),
            value: value.into(),
            ..Edit::default()
        }
    }
    #[test]
    fn paused_history_never_enables_hints_or_bypasses_consent() {
        let receipt = Input::default().edited(edit("hint", "1"));
        assert!(!receipt.input.copy_hint);
        let receipt = receipt.input.edited(edit("history", "1"));
        assert_eq!(receipt.effect, Effect::AuthorizeHistory);
        assert!(!receipt.input.record);
        let input = Input {
            record: true,
            copy_hint: true,
            ..Input::default()
        };
        assert!(input.edited(edit("history", "0")).input.copy_hint);
    }
    #[test]
    fn modal_return_cannot_change_a_hidden_list() {
        let mut add = edit("add", "");
        add.id = "blocklist".into();
        add.picked = Some(vec![Some("org.sample".into())]);
        let input = Input::default().edited(edit("list", "allowlist")).input;
        assert!(input.edited(add).input.ignored_selections.is_empty());
        let add = || Edit {
            tab: "tab.privacy".into(),
            id: "history".into(),
            picked: Some(vec![Some("org.sample".into()), None]),
            ..edit("add", "")
        };
        let receipt = Input::default().edited(add());
        assert_eq!(receipt.effect, Effect::RefreshHistory);
        assert!(receipt.unrecognized);
        let receipt = receipt.input.edited(add());
        assert_eq!(receipt.effect, Effect::None);
        assert_eq!(receipt.input.ignored_copies.len(), 1);
    }
}
