//! All editors in one workspace see the same committed canvas presets.
use andthen_core::graphics::style::Backdrop;
use andthen_storage::live::Live;
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Style {
    #[serde(flatten)]
    pub paint: Backdrop,
    #[serde(skip_serializing_if = "Option::is_none")]
    edge_style: Option<Edge>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Edge {
    Window,
}

impl Default for Style {
    fn default() -> Self {
        use andthen_core::graphics::style::Color;
        Self {
            paint: Backdrop {
                background: Color {
                    red: 0.92,
                    green: 0.94,
                    blue: 0.96,
                },
                second: Color {
                    red: 0.65,
                    green: 0.74,
                    blue: 0.83,
                },
                radius: 18.,
                padding: 64.,
                shadow: 17.,
                ratio: 0.,
                gradient: true,
            },
            edge_style: Some(Edge::Window),
        }
    }
}

impl Style {
    pub(super) fn from_sheet(s: super::Sheet) -> Self {
        if !s.enabled {
            return Self::default();
        }
        Self {
            paint: s.style,
            edge_style: s.window.then_some(Edge::Window),
        }
    }
    pub(super) fn window(self) -> bool {
        self.edge_style.is_some()
    }

    pub(super) fn valid(self) -> bool {
        let p = self.paint;
        [p.background, p.second]
            .iter()
            .all(|c| c.red.is_finite() && c.green.is_finite() && c.blue.is_finite())
            && [p.padding, p.radius, p.shadow]
                .iter()
                .all(|n| (0.0..=32768.0).contains(n))
            && (p.ratio == 0. || (0.01..=100.).contains(&p.ratio))
    }
}

type Entries = BTreeMap<String, Style>;

#[derive(Default)]
pub struct Presets(RefCell<Option<Entries>>);

impl Presets {
    pub fn reload(&self, store: &Live) -> bool {
        let entries = store
            .read(|catalog, _| catalog.preference("capture", "presets"))
            .ok()
            .and_then(|raw| match raw {
                None => Some(Entries::new()),
                Some(bytes) => serde_json::from_slice::<Entries>(&bytes).ok(),
            })
            .filter(|values| {
                values
                    .iter()
                    .all(|(k, v)| !k.trim().is_empty() && v.valid())
            });
        let loaded = entries.is_some();
        self.0.replace(entries);
        loaded
    }

    pub fn names(&self) -> Option<Vec<String>> {
        self.0
            .borrow()
            .as_ref()
            .map(|values| values.keys().cloned().collect())
    }

    pub fn get(&self, name: &str) -> Option<Style> {
        self.0.borrow().as_ref()?.get(name).copied()
    }

    /// A failed load or commit must not turn a damaged book into an empty one.
    pub fn update(&self, store: &Live, name: &str, value: Option<Style>) -> bool {
        let name = name.trim();
        let mut book = self.0.borrow_mut();
        let Some(entries) = book.as_mut() else {
            return false;
        };
        if name.is_empty() || value.is_some_and(|v| !v.valid()) {
            return false;
        }
        if entries.get(name).copied() == value {
            return true;
        }
        let mut next = entries.clone();
        match value {
            Some(style) => {
                next.insert(name.to_owned(), style);
            }
            None => {
                next.remove(name);
            }
        }
        let Ok(bytes) = serde_json::to_vec(&next) else {
            return false;
        };
        if store
            .write(|catalog| catalog.set_preference("capture", "presets", &bytes))
            .is_err()
        {
            return false;
        }
        *entries = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Application;

    #[test]
    fn shared_canvas_styles_reopen_delete_and_preserve_unreadable_book() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let store = Live::open(&root, false, 1 << 30).unwrap();
        let app = Application::new(store.clone());
        let mut style = Style {
            paint: Backdrop {
                ratio: 16. / 9.,
                ..Default::default()
            },
            edge_style: Some(Edge::Window),
        };
        assert!(app.presets.update(&store, " 竖屏 ", Some(style)));
        let book = Presets::default();
        assert!(book.reload(&store));
        assert!(book.get("竖屏") == Some(style));
        style.paint.radius = -1.;
        assert!(!book.update(&store, "竖屏", Some(style)));
        assert!(book.update(&store, "竖屏", None));
        assert!(book.reload(&store));
        assert_eq!(book.names(), Some(vec![]));
        store
            .write(|db| db.set_preference("capture", "presets", b"broken"))
            .unwrap();
        assert!(!book.reload(&store));
        assert!(!book.update(&store, "竖屏", None));
        assert_eq!(
            store
                .read(|db, _| db.preference("capture", "presets"))
                .unwrap()
                .unwrap(),
            b"broken"
        );
        drop(app);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
