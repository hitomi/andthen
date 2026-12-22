//! Library side panels belong to their originating window. Keep deferred
//! menu edits, OCR revisions and timeline receipts bound to one session.
//! No platform objects or clipboard payloads cross this boundary.
mod detail;
use crate::inspector::{Controls, Projection, Timeline, Update};
use crate::{
    pages::{Card, Library},
    workspace::DesktopWorkspace,
};
#[cfg(test)]
use serde::Deserialize;
#[cfg(test)]
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
pub struct LibraryPanels {
    #[cfg(test)]
    sheet: Option<super::batch::Sheet>,
    inspector: Inspector,
    #[cfg(test)]
    scope: Option<Scope>,
    #[cfg(test)]
    menu: Option<(String, Vec<MenuItem>)>,
}

fn token() -> String {
    Uuid::new_v4().to_string()
}

#[cfg(test)]
#[derive(Deserialize)]
struct Request {
    op: String,
    #[serde(default)]
    #[cfg(test)]
    id: String,
    #[serde(default)]
    #[cfg(test)]
    value: String,
}

#[cfg(test)]
impl LibraryPanels {
    pub fn step(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        let req: Request = serde_json::from_slice(bytes).ok()?;
        match req.op.split_once('.')?.0 {
            "batch" => super::batch::step(&mut self.sheet, &req.op, bytes),
            "inspector" => serde_json::to_vec(&self.inspector.step(&req, bytes)?).ok(),
            #[cfg(test)]
            "strip" => serde_json::to_vec(&self.strip(&req, bytes)?).ok(),
            _ => None,
        }
    }
}

impl LibraryPanels {
    pub fn inspector_offline(&self, english: bool) -> Option<String> {
        let card = self.inspector.card.upgrade().filter(|c| c.offline)?;
        let volumes = &card.payload.missing;
        if volumes.is_empty() {
            return Some(
                if english {
                    "Original location missing. Check image volumes in Storage."
                } else {
                    "未找到原件位置，请在存储管理中检查图片卷。"
                }
                .into(),
            );
        }
        let list = volumes
            .iter()
            .map(|v| format!("#{v:03}"))
            .collect::<Vec<_>>()
            .join(if english { ", " } else { "、" });
        Some(if english {
            format!("Original offline. Reconnect image volume {list}")
        } else {
            format!("原件离线，请接回图片卷 {list}")
        })
    }

    pub fn inspector_controls(&self, id: &str) -> Option<Controls> {
        let inspector = &self.inspector;
        let card = inspector.card.upgrade()?;
        (inspector.id == id && card.id == id).then(|| Controls {
            revision: inspector.picture.clone(),
            events: inspector.events.rows(),
            requested: inspector.events.requested,
            loading: inspector.events.loading,
            failed: inspector.events.failed,
            more: inspector.events.more(),
            editable: card.kind != "recording",
        })
    }
}

#[derive(Default)]
struct Inspector {
    issue: Option<i32>,
    card: std::sync::Weak<Card>,
    id: String,
    picture: String,
    timeline: Option<(u64, String)>,
    events: Timeline,
}

#[cfg_attr(test, derive(Deserialize), serde(rename_all = "camelCase"))]
struct Record {
    active: String,
    kind: String,
    last_used: u64,
    copy: String,
    picture: bool,
    changed: bool,
    text: bool,
    offline: bool,
}

impl Inspector {
    #[cfg(test)]
    fn step(&mut self, req: &Request, _bytes: &[u8]) -> Option<Value> {
        let library = DesktopWorkspace::library();
        #[cfg(test)]
        if library.is_none() {
            return self.handle(req, serde_json::from_slice(_bytes).ok()?, None);
        }
        let library = library?;
        let card = library.active_card()?;
        if req.id != card.id {
            return None;
        }
        self.handle(req, self.row(&card), Some(&library))
    }

    fn row(&self, card: &Arc<Card>) -> Record {
        let (last_used, copy) = card.timeline_key();
        Record {
            active: card.id.clone(),
            kind: card.kind.clone(),
            last_used,
            copy,
            picture: card.picture,
            changed: self.card.as_ptr() != Arc::as_ptr(card),
            text: card.picture && card.payload.recognized == Some(true),
            offline: card.offline,
        }
    }

    fn refresh(&mut self, row: &Record) -> bool {
        let key = (row.kind == "clipboard").then(|| (row.last_used, row.copy.clone()));
        let switched = self.id != row.active;
        if switched {
            self.issue = None;
            self.id.clone_from(&row.active);
            self.picture.clear();
        }
        if !row.picture {
            self.picture.clear();
        } else if row.changed || self.picture.is_empty() {
            self.picture = token();
        }
        if switched || self.timeline != key {
            self.events.reset(key.is_some());
            self.timeline = key;
        }
        self.events.collect();
        switched
    }

    #[cfg(test)]
    fn handle(&mut self, req: &Request, row: Record, library: Option<&Library>) -> Option<Value> {
        #[cfg(test)]
        if req.op == "inspector.snapshot" {
            let switched = self.refresh(&row);
            return Some(json!({
                "switched": switched, "revision":self.picture, "load": self.events.requested
            }));
        }
        let effect = self.resolve(&req.op, &req.id, &req.value, row, library)?;
        Some(json!({"effect":effect}))
    }

    fn resolve<'a>(
        &mut self,
        op: &'a str,
        id: &str,
        value: &str,
        row: Record,
        library: Option<&Library>,
    ) -> Option<&'a str> {
        let editable = row.kind != "recording";
        let clipboard = row.kind == "clipboard";
        let key = clipboard.then_some((row.last_used, row.copy));
        if row.active != self.id || id != self.id || self.id.is_empty() {
            return None;
        }
        let timeline = clipboard && self.timeline == key;
        let effect = match op.strip_prefix("inspector.")? {
            cmd @ ("close" | "retry") => cmd,
            "more" if timeline && self.events.advance() => "refresh",
            "reload" if timeline && self.events.failed => {
                self.events.reset(true);
                "refresh"
            }
            cmd @ ("reset" | "select") if timeline => {
                let item = Uuid::parse_str(&self.id).ok()?;
                let copy = if cmd == "select" {
                    Some(self.events.select(item, value)?)
                } else {
                    None
                };
                library?.choose_event(item, copy);
                "refresh"
            }
            "recognize" if row.picture && !row.offline => "recognize",
            cmd @ ("copy" | "qr" | "ai")
                if row.picture
                    && !row.changed
                    && row.text
                    && !self.picture.is_empty()
                    && self.picture == value =>
            {
                cmd
            }
            cmd @ ("tags" | "comment" | "discard" | "save") if editable => cmd,
            _ => return None,
        };
        Some(effect)
    }
}

// The document draft and action catalog are compared natively without
// copying user text or settings into a per-frame payload. A revision change
// invalidates any queued command, as does choosing another copy event.
#[cfg(test)]
#[derive(Deserialize, PartialEq, Eq)]
struct Scope {
    active: String,
    selected: Option<String>,
    section: String,
    kind: String,
    version: i64,
    event: Option<String>,
    language: Option<String>,
    revision: u64,
    #[serde(default)]
    lease: u64,
    picture: bool,
    files: bool,
}

#[cfg(test)]
impl Scope {
    fn current(bytes: &[u8]) -> Option<Self> {
        #[derive(Deserialize)]
        struct Focus {
            section: String,
            language: Option<String>,
            lease: u64,
        }
        let input: Focus = serde_json::from_slice(bytes).ok()?;
        let library = DesktopWorkspace::library()?;
        let card = library.active_card()?;
        let id = Uuid::from_bytes(card.key);
        Some(Self {
            active: card.id.clone(),
            selected: Some(card.id.clone()),
            section: input.section,
            kind: card.kind.clone(),
            version: card.version,
            event: library.copy_id(&card).map(|v| v.to_string()),
            language: input.language,
            revision: library.drafts().note(id).map_or(0, |draft| draft.revision),
            lease: input.lease,
            picture: card.picture,
            files: card.files,
        })
    }

    fn eligible(&self) -> bool {
        !self.active.is_empty()
            && self.selected.as_ref() == Some(&self.active)
            && matches!(
                self.section.as_str(),
                "library"
                    | "favorites"
                    | "images"
                    | "notes"
                    | "recordings"
                    | "conversations"
                    | "clipboard"
            )
            && matches!(self.kind.as_str(), "note" | "clipboard")
            && !self.picture
            && !self.files
    }
}

#[cfg(test)]
#[derive(Deserialize)]
struct MenuItem {
    key: Option<String>,
    options: Vec<String>,
}
#[cfg(test)]
#[derive(Deserialize)]
#[serde(untagged)]
enum Menu {
    Lease {
        items: crate::editor::menu::Projection,
    },
    Native {
        items: Vec<MenuItem>,
    },
}

#[cfg(test)]
impl LibraryPanels {
    fn strip(&mut self, req: &Request, bytes: &[u8]) -> Option<Value> {
        if matches!(req.op.as_str(), "strip.focus" | "strip.current") {
            let scope = if req.op == "strip.current" {
                Scope::current(bytes)
            } else {
                serde_json::from_slice(bytes).ok()
            };
            let Some(scope) = scope.filter(Scope::eligible) else {
                self.scope = None;
                self.menu = None;
                return Some(json!({"effect":"hide"}));
            };
            if self.scope.as_ref() == Some(&scope) && self.menu.is_some() {
                return Some(json!({"effect":"reuse"}));
            }
            self.menu = None;
            self.scope = Some(scope);
            return Some(json!({"effect":"bind"}));
        }
        if req.op == "strip.bind" {
            let menu: Menu = serde_json::from_slice(bytes).ok()?;
            let id = if req.id.is_empty() {
                token()
            } else {
                req.id.clone()
            };
            let items = match menu {
                Menu::Lease { items } => items
                    .options()?
                    .into_iter()
                    .map(|options| match options {
                        Some((key, values)) => MenuItem {
                            key: Some(key),
                            options: values,
                        },
                        None => MenuItem {
                            key: None,
                            options: vec![],
                        },
                    })
                    .collect(),
                Menu::Native { items } => items,
            };
            self.menu = Some((id.clone(), items));
            return Some(json!({"effect":"bound", "id":id}));
        }
        let (active, items) = self.menu.as_ref()?;
        if *active != req.id {
            return None;
        }
        let value = match req.op.as_str() {
            "strip.manage" => return Some(json!({"effect":"manage"})),
            "strip.ai" => return Some(json!({"effect":"ai"})),
            "strip.run" => req.value.clone(),
            "strip.merge" => {
                #[derive(Deserialize)]
                struct Merge {
                    command: String,
                }
                let merge: Merge = serde_json::from_str(&req.value).ok()?;
                if merge.command == "ai" {
                    return Some(json!({"effect":"ai"}));
                }
                merge.command
            }
            _ => return None,
        };
        let mut parts = value.split(':');
        let index = parts.next()?.parse::<usize>().ok()?;
        let item = items.get(index)?;
        let arguments = if let Some(key) = &item.key {
            let n = parts.next()?.parse::<usize>().ok()?;
            Some(json!({(key):item.options.get(n)?}))
        } else {
            None
        };
        if parts.next().is_some() {
            return None;
        }
        Some(json!({"effect":"run", "index":index, "arguments":arguments}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(state: &mut LibraryPanels, req: &Value) -> Option<Value> {
        let bytes = state.step(&serde_json::to_vec(req).unwrap())?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    fn record() -> Value {
        json!({"op":"inspector.snapshot","active":"item","id":"item","kind":"clipboard",
            "lastUsed":1,"copy":"recent","picture":true,"changed":false,"text":true,"offline":false})
    }

    #[test]
    fn inspector_rejects_forged_rows_and_legacy_completion_commands() {
        let mut s = LibraryPanels::default();
        let mut r = record();
        assert_eq!(send(&mut s, &r).unwrap()["load"], true);
        assert_eq!(
            send(
                &mut s,
                &json!({"op":"inspector.loaded","id":"forged","count":42})
            ),
            None
        );
        r["op"] = json!("inspector.select");
        r["value"] = json!("forged");
        r["event"] = json!({"id":"forged","action":"copy","index":0});
        assert_eq!(send(&mut s, &r), None);
        r["op"] = json!("inspector.more");
        assert_eq!(send(&mut s, &r), None);
        r["op"] = json!("inspector.reset");
        r["lastUsed"] = json!(3);
        assert_eq!(send(&mut s, &r), None);
    }

    #[test]
    fn inspector_invalidates_ocr_at_command_time_and_guards_recordings() {
        let mut s = LibraryPanels::default();
        let mut r = record();
        let first = send(&mut s, &r).unwrap();
        r["op"] = json!("inspector.copy");
        r["value"] = first["revision"].clone();
        assert_eq!(send(&mut s, &r).unwrap()["effect"], "copy");
        r["changed"] = json!(true);
        assert_eq!(send(&mut s, &r), None);
        r["op"] = json!("inspector.snapshot");
        assert_ne!(send(&mut s, &r).unwrap()["revision"], first["revision"]);
        r["changed"] = json!(false);
        r["op"] = json!("inspector.ai");
        assert_eq!(send(&mut s, &r), None);
        r["op"] = json!("inspector.recognize");
        r["offline"] = json!(true);
        assert_eq!(send(&mut s, &r), None);
        r["op"] = json!("inspector.save");
        r["kind"] = json!("recording");
        assert_eq!(send(&mut s, &r), None);
    }

    #[test]
    fn strip_context_invalidates_menu_before_a_deferred_pick() {
        let mut s = LibraryPanels::default();
        let mut focus = json!({"op":"strip.focus","active":"item","selected":"item","version":1,
            "section":"clipboard","kind":"clipboard","picture":false,"files":false,"revision":0});
        let bind = json!({"op":"strip.bind","items":[{"options":[]}]});
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "bind");
        let id = send(&mut s, &bind).unwrap()["id"].clone();
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "reuse");
        let no_card = json!({"op":"strip.current","section":"clipboard","lease":1});
        assert_eq!(send(&mut s, &no_card).unwrap()["effect"], "hide");
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "bind");
        send(&mut s, &bind).unwrap();
        focus["event"] = json!("other");
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "bind");
        assert_eq!(
            send(&mut s, &json!({"op":"strip.run","id":id,"value":"0"})),
            None
        );
        send(&mut s, &bind).unwrap();
        focus["revision"] = json!(1);
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "bind");
        focus["picture"] = json!(true);
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "hide");
        focus["picture"] = json!(false);
        focus["selected"] = Value::Null;
        assert_eq!(send(&mut s, &focus).unwrap()["effect"], "hide");
    }

    #[test]
    fn strip_and_merge_bind_untranslated_choice_values_to_the_original_menu() {
        let mut s = LibraryPanels::default();
        let bind = json!({"op":"strip.bind","items":[{"options":[]},{"key":"lang","options":["中文","日本語"]}]});
        let id = send(&mut s, &bind).unwrap()["id"].clone();
        let mut run = json!({"op":"strip.run","id":id,"value":"1:1"});
        let command = send(&mut s, &run).unwrap();
        assert_eq!(command["arguments"], json!({"lang":"日本語"}));
        let merge =
            json!({"op":"strip.merge","id":id,"value":r#"{"command":"1:1","separator":"\n"}"#});
        assert_eq!(send(&mut s, &merge), Some(command));
        for value in ["0:0", "1", "1:2", "1:0:1", "2", "-1", ""] {
            run["value"] = json!(value);
            assert_eq!(send(&mut s, &run), None);
        }
        send(&mut s, &bind).unwrap();
        run["value"] = json!("1:1");
        assert_eq!(send(&mut s, &run), None);
    }
}
