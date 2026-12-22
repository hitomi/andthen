//! UI intents are scoped before choosing a service. An overlay's "delete"
//! must never become a library deletion, even if its window is already gone.
mod batch;
pub(crate) use batch::Exporter;
pub use batch::{BatchSession, Record as BatchRecord};
mod browser;
mod panels;
pub mod source;
use crate::library::Mutation;
pub use browser::{Batch as BrowserBatch, BrowserCommand, BrowserContext, BrowserEffect};
pub use panels::LibraryPanels;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Shell,
    Library,
    Panel(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Command<'a> {
    pub op: &'a str,
    pub id: &'a str,
    pub value: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Destination {
    Browser,
    Batch,
    Storage,
    Player,
    Filters,
    Inspector,
    Preview,
    Actions,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action<'a> {
    Catalog(Mutation),
    Shell(&'a str),
    Library(Destination, Command<'a>),
    Panel(u8, Command<'a>),
}

/// Adapters schedule work outside the UI borrow. Only the affected window
/// receives an event. Catalog mutations take a writer lease when dequeued.
pub trait Services {
    fn submit(&self, action: Action<'_>);
}

pub fn dispatch(services: &impl Services, surface: Surface, op: &str, id: &str, value: &str) {
    let command = Command { op, id, value };
    let action = match surface {
        Surface::Shell => Action::Shell(op),
        Surface::Panel(key) => Action::Panel(key, command),
        Surface::Library => match op {
            "note" => Action::Catalog(Mutation::new_note()),
            "star" | "favorite" if !id.is_empty() => {
                Action::Catalog(Mutation::ToggleFavorite { id: id.to_owned() })
            }
            "star" | "favorite" => return,
            _ => {
                let destination = match op.split_once('.').map(|(scope, _)| scope) {
                    Some("batch") => Destination::Batch,
                    Some("chat") => return,
                    Some("storage") => Destination::Storage,
                    Some("player") => Destination::Player,
                    Some("filters") => Destination::Filters,
                    Some("inspector") => Destination::Inspector,
                    Some("preview") => Destination::Preview,
                    Some("action") => Destination::Actions,
                    _ => Destination::Browser,
                };
                Action::Library(destination, command)
            }
        },
    };
    services.submit(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    #[derive(Default)]
    struct Spy(RefCell<Vec<String>>);
    impl Services for Spy {
        fn submit(&self, a: Action<'_>) {
            self.0.borrow_mut().push(match a {
                Action::Catalog(Mutation::ToggleFavorite { id }) => id,
                Action::Catalog(Mutation::CreateNote { .. }) => "create".into(),
                Action::Panel(key, _) => format!("panel {key}"),
                Action::Library(Destination::Inspector, c) => c.value.to_owned(),
                _ => panic!("unexpected destination"),
            })
        }
    }
    #[test]
    fn namespaces_and_legacy_verbs_do_not_leak_between_windows() {
        let host = Spy::default();
        for surface in [Surface::Panel(1), Surface::Library] {
            dispatch(&host, surface, "note", "", "");
        }
        dispatch(&host, Surface::Library, "star", "a", "");
        dispatch(&host, Surface::Library, "favorite", "b", "");
        dispatch(&host, Surface::Library, "star", "", "");
        dispatch(&host, Surface::Library, "chat.send", "a", "private");
        dispatch(
            &host,
            Surface::Library,
            "inspector.edit",
            "a",
            "hello\0世界",
        );
        assert_eq!(
            *host.0.borrow(),
            ["panel 1", "create", "a", "b", "hello\0世界"]
        );
    }
}
