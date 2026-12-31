use crate::{hotkeys::Hotkeys, preferences};
use gpui::{App, Global, KeybindingKeystroke as Key, Keystroke};
use std::{collections::BTreeMap, sync::LazyLock};

type File = BTreeMap<String, BTreeMap<String, Vec<String>>>;
static DEFAULTS: LazyLock<File> = LazyLock::new(|| {
    serde_saphyr::from_str(include_str!("../keymap.yml")).expect("Invalid keymap.yml")
});

pub struct Shortcut {
    pub scope: &'static str,
    pub id: &'static str,
    pub keys: Vec<Key>,
    pub defaults: Vec<Key>,
    in_capture: bool,
}

impl Shortcut {
    // Embedded editors and video players receive keys before their host.
    fn overlaps(&self, other: &Self) -> bool {
        if self.scope == other.scope || self.scope == "global" || other.scope == "global" {
            return true;
        }
        match (self.scope, other.scope) {
            // While watching a video, its player owns the preview key.
            ("video", "library") => other.id != "preview",
            ("library", "video") => other.overlaps(self),
            ("video", "pin") | ("pin", "video") => true,
            ("capture", "editor") => other.in_capture && self.id != other.id,
            ("editor", "capture") => other.overlaps(self),
            _ => false,
        }
    }
}

pub struct Keymap(pub Vec<Shortcut>);
impl Global for Keymap {}

impl Keymap {
    pub fn init(presets: impl Iterator<Item = (&'static str, bool)>, cx: &mut App) {
        let saved: File = preferences::load("keymap.yml", cx, || {
            let mut saved = File::new();
            for id in DEFAULTS["global"].keys() {
                if let Some(key) = preferences::legacy(id) {
                    let keys = (!key.is_empty()).then_some(key).into_iter().collect();
                    saved
                        .entry("global".into())
                        .or_default()
                        .insert(id.clone(), keys);
                }
            }
            saved
        });
        let os = cx.platform_info().os;
        let parse = |keys: &[String]| {
            keys.iter()
                .map(|s| Keystroke::parse_with_os(s, os).map(Key::from_keystroke))
                .collect::<Result<Vec<_>, _>>()
        };
        let mut shortcuts = vec![];
        let mut overrides = vec![];
        let presets = presets.collect::<Vec<_>>();
        for scope in ["global", "library", "capture", "editor", "pin", "video"] {
            let defaults = &DEFAULTS[scope];
            let mut ids = defaults.keys().map(String::as_str).collect::<Vec<_>>();
            if scope == "editor" {
                for &(id, _) in &presets {
                    if !defaults.contains_key(id) {
                        ids.push(id);
                    }
                }
            }
            for id in ids {
                let in_capture = scope == "editor"
                    && presets.iter().find(|(name, _)| *name == id).map_or(
                        !matches!(id, "pan" | "lower" | "raise"),
                        |&(_, available)| available,
                    );
                let defaults = defaults
                    .get(id)
                    .map(|v| parse(v).expect("Invalid shortcut"))
                    .unwrap_or_default();
                let keys = saved
                    .get(scope)
                    .and_then(|map| map.get(id))
                    .and_then(|keys| parse(keys).ok())
                    .filter(|keys| keys.iter().all(|key| Self::allowed(scope, key, cx)))
                    .filter(|keys| scope != "global" || keys.len() <= 1);
                if let Some(keys) = &keys {
                    overrides.push((shortcuts.len(), keys.clone()));
                }
                let keys = keys.unwrap_or_else(|| defaults.clone());
                shortcuts.push(Shortcut {
                    scope,
                    id,
                    in_capture,
                    keys,
                    defaults,
                });
            }
        }
        // Saved bindings take priority over defaults introduced by an update.
        let mut map = Self(shortcuts);
        for (index, keys) in map.conflicts(&overrides) {
            map.0[index].keys = keys;
        }
        cx.set_global(map);
    }

    pub fn quit() -> &'static str {
        &DEFAULTS["app"]["quit"][0]
    }

    pub fn close() -> &'static str {
        let id = if cfg!(windows) {
            "close-windows"
        } else {
            "close-macos"
        };
        &DEFAULTS["app"][id][0]
    }

    pub fn allowed(scope: &str, key: &Key, cx: &App) -> bool {
        !key.inner().is_modifier_key() && Hotkeys::allowed(key.inner(), scope == "global", cx)
    }

    pub fn action(scope: &str, key: &Keystroke, cx: &App) -> Option<&'static str> {
        cx.global::<Self>()
            .0
            .iter()
            .find(|s| s.scope == scope && s.keys.iter().any(|k| key.should_match(k)))
            .map(|s| s.id)
    }

    pub fn keys<'a>(scope: &str, id: &str, cx: &'a App) -> &'a [Key] {
        cx.global::<Self>()
            .0
            .iter()
            .find(|s| s.scope == scope && s.id == id)
            .map_or(&[], |s| s.keys.as_slice())
    }

    pub fn conflicts(&self, changes: &[(usize, Vec<Key>)]) -> Vec<(usize, Vec<Key>)> {
        let mut conflicts = vec![];
        for (i, shortcut) in self.0.iter().enumerate() {
            if changes.iter().any(|(index, _)| *index == i) {
                continue;
            }
            let mut remaining = shortcut.keys.clone();
            remaining.retain(|key| {
                !changes
                    .iter()
                    .any(|(index, keys)| shortcut.overlaps(&self.0[*index]) && keys.contains(key))
            });
            if remaining != shortcut.keys {
                conflicts.push((i, remaining));
            }
        }
        conflicts
    }

    pub fn apply(changes: Vec<(usize, Vec<Key>)>, cx: &mut App) {
        let map = cx.global_mut::<Self>();
        for (index, keys) in changes {
            map.0[index].keys = keys;
        }
        preferences::save("keymap.yml", cx, Self::persist);
        Hotkeys::sync(cx);
        cx.refresh_windows();
    }

    fn persist(name: &str, cx: &App) -> anyhow::Result<()> {
        let os = cx.platform_info().os;
        let mut saved = File::new();
        for s in &cx.global::<Self>().0 {
            if s.keys != s.defaults {
                saved
                    .entry(s.scope.into())
                    .or_default()
                    .insert(s.id.into(), s.keys.iter().map(|k| k.unparse(os)).collect());
            }
        }
        preferences::write(name, &saved)
    }
}
