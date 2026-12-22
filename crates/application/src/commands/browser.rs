//! Decode the GPUI message before queueing it. Resolve it against the live
//! window when dequeued. A selection, section, or draft may have changed.
use super::Command;
use crate::pages::{Frame, Library};
use andthen_core::browse::{Cursor, SelectionAction, navigation::Selection};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserContext {
    pub section: String,
    pub query: String,
    pub focus: Option<String>,
    pub anchor: Option<String>,
    #[serde(skip)]
    pub page: Vec<String>,
    pub draft: Option<String>,
    #[serde(skip)]
    pub orphan: Option<String>,
    pub listed_draft: bool,
    #[serde(skip)]
    pub kind: Option<String>,
    #[serde(skip)]
    pub image: bool,
    #[serde(skip)]
    pub files: bool,
    #[serde(skip)]
    pub video: bool,
    pub chosen: Vec<String>,
    #[serde(skip)]
    pub selected: Vec<String>,
    #[serde(skip)]
    pub dirty: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Batch {
    Tag,
    Export,
    Merge,
    Ai,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum BrowserEffect {
    General,
    PasteAccess,
    Capture,
    Record,
    NewChat,
    ManagePins,
    RequestClear {
        value: String,
    },
    Import,
    ImportFiles {
        paths: Vec<String>,
    },
    Search {
        value: String,
    },
    Reset,
    ReloadFilter,
    Compact,
    Expand,
    Newer,
    More,
    Dismiss,
    Warning,
    ClearSelection,
    Select,
    ReplaceSelection {
        ids: Vec<String>,
        focus: Option<String>,
        anchor: Option<String>,
    },
    DiscardDraft,
    ConfirmDelete,
    CopyOrphan,
    SaveOrphan,
    PrepareBatch {
        mode: Batch,
        flush: Vec<String>,
    },
    Open,
    Reveal {
        value: String,
    },
    OpenHistory {
        event: Option<Uuid>,
    },
    EditNote {
        value: String,
    },
    SaveNote,
    SaveCopy,
    Copy,
    CopyPlain,
    CopyPaths,
    Pin,
    PinVideo,
    PinRecording,
    Edit,
    Sample,
    Export,
    Qr,
    Ocr,
    RepeatOcr,
    Ai,
    Script,
    AsNote,
    History,
    Info,
}

#[derive(Debug)]
enum Intent {
    Immediate(BrowserEffect),
    Search { section: String, query: String },
    Batch(Batch),
    Delete,
    Orphan(bool),
    Select { shift: bool, toggle: bool },
    Row(BrowserEffect),
}

pub struct BrowserCommand {
    pub target: Option<String>,
    intent: Intent,
}

fn key(raw: &str) -> Option<String> {
    if raw.len() != 36 {
        return None;
    }
    Some(
        Uuid::parse_str(raw)
            .ok()?
            .hyphenated()
            .to_string()
            .to_ascii_uppercase(),
    )
}

impl BrowserCommand {
    pub fn parse(cmd: Command<'_>) -> Option<Self> {
        use BrowserEffect as E;
        use Intent::*;
        let Command { op, id, value } = cmd;
        let mut target = None;
        let intent = match op {
            "general" => Immediate(E::General),
            "pasteAccess" => Immediate(E::PasteAccess),
            "capture" => Immediate(E::Capture),
            "record" => Immediate(E::Record),
            "chat" => Immediate(E::NewChat),
            "managePins" => Immediate(E::ManagePins),
            "requestClear"
                if matches!(
                    value,
                    "capture" | "clipboard" | "note" | "recording" | "conversation"
                ) =>
            {
                Immediate(E::RequestClear {
                    value: value.into(),
                })
            }
            "import" => Immediate(E::Import),
            "drop" => {
                let paths: Vec<String> = serde_json::from_str(value).ok()?;
                if paths.is_empty()
                    || paths
                        .iter()
                        .any(|p| !std::path::Path::new(p).is_absolute() || p.contains('\0'))
                {
                    return None;
                }
                Immediate(E::ImportFiles { paths })
            }
            "search" => Search {
                section: id.into(),
                query: value.into(),
            },
            "reset" => Immediate(E::Reset),
            "compact" if value == "1" => Immediate(E::Compact),
            "compact" if value == "0" => Immediate(E::Expand),
            "newer" => Immediate(E::Newer),
            "more" => Immediate(E::More),
            "dismiss" => Immediate(E::Dismiss),
            "warning" => Immediate(E::Warning),
            "select" if id.is_empty() && value.is_empty() => Immediate(E::ClearSelection),
            "batch" => Batch(match value {
                "tag" => self::Batch::Tag,
                "export" => self::Batch::Export,
                "merge" => self::Batch::Merge,
                "ai" => self::Batch::Ai,
                _ => return None,
            }),
            _ => {
                target = Some(key(id)?);
                match op {
                    "select" if matches!(value, "" | "s" | "c" | "cs") => Select {
                        shift: value.contains('s'),
                        toggle: value.contains('c'),
                    },
                    "delete" => Delete,
                    "orphan" if matches!(value, "" | "copy") => Orphan(value == "copy"),
                    "open" => Row(E::Open),
                    "editNote" => {
                        #[derive(Deserialize)]
                        struct Edit {
                            version: i64,
                            base: String,
                            text: String,
                        }
                        let edit: Edit = serde_json::from_str(value).ok()?;
                        if edit.version < 1 || edit.base == edit.text {
                            return None;
                        }
                        Row(E::EditNote {
                            value: value.into(),
                        })
                    }
                    "saveNote" => Row(E::SaveNote),
                    "saveCopy" => Row(E::SaveCopy),
                    "copy" if value.is_empty() => Row(E::Copy),
                    "copy" if value == "plain" => Row(E::CopyPlain),
                    "paths" => Row(E::CopyPaths),
                    "pin" => Row(E::Pin),
                    "edit" => Row(E::Edit),
                    "sample" => Row(E::Sample),
                    "export" => Row(E::Export),
                    "qr" => Row(E::Qr),
                    "ocr" if value.is_empty() => Row(E::Ocr),
                    "ocr" if value == "force" => Row(E::RepeatOcr),
                    "ai" => Row(E::Ai),
                    "script" => Row(E::Script),
                    "asNote" => Row(E::AsNote),
                    "history" => Row(E::History),
                    "info" => Row(E::Info),
                    _ => return None,
                }
            }
        };
        Some(Self { target, intent })
    }

    pub fn needs_selection(&self) -> bool {
        matches!(
            self.intent,
            Intent::Batch(_)
                | Intent::Delete
                | Intent::Select { shift: true, .. }
                | Intent::Select { toggle: true, .. }
        )
    }

    pub fn needs_dirty_notes(&self) -> bool {
        matches!(self.intent, Intent::Batch(_))
    }

    /// Never trust the sender's cached selection. Read the committed frame
    /// and navigator on dequeue, before any host callback can run again.
    pub fn resolve_library(
        self,
        mut live: BrowserContext,
        library: &Library,
    ) -> Option<BrowserEffect> {
        use BrowserEffect::*;
        let frame = library.frame();
        let key = |id: Uuid| id.to_string().to_ascii_uppercase();
        live.chosen.clear();
        live.focus = None;
        live.anchor = None;
        if self.needs_selection()
            || matches!(
                self.intent,
                Intent::Row(EditNote { .. } | SaveNote | SaveCopy)
            )
        {
            let current = library.selection();
            live.focus = current.focus.map(key);
            match self.intent {
                Intent::Delete => {
                    let target = self.target.as_ref()?;
                    if current.chosen.contains(&Uuid::parse_str(target).ok()?) {
                        live.chosen.push(target.clone());
                    }
                }
                Intent::Batch(_) | Intent::Select { .. } => {
                    live.chosen = current.chosen.into_iter().map(key).collect();
                    live.anchor = current.anchor.map(key);
                }
                _ => {}
            }
        }
        let target = self.target.clone();
        if self.needs_dirty_notes() {
            live.dirty = library.drafts().pending().into_iter().map(key).collect();
        }
        if matches!(self.intent, Intent::Orphan(_)) {
            let (loading, _, _) = library.page_status();
            if live.section != "notes" || loading {
                return None;
            }
            let visible = library.selection().focus.filter(|id| {
                frame.as_ref().is_some_and(|page| {
                    page.cards
                        .iter()
                        .any(|card| card.key == *id.as_bytes() && card.kind == "note")
                })
            });
            live.orphan = library.drafts().orphan(visible).map(key);
        }
        let gallery = matches!(live.section.as_str(), "library" | "favorites" | "images");
        let (ids, focus, anchor) = match self.resolve_frame(live, frame.as_deref())? {
            effect @ (Open | History) => {
                let id = Uuid::parse_str(target.as_deref()?).ok()?;
                let card = frame.as_ref()?.lookup(id)?;
                if effect == History {
                    return Some(OpenHistory {
                        event: library.copy_id(card),
                    });
                }
                let route = match card.kind.as_str() {
                    _ if card.picture => "preview",
                    _ if !gallery => "select",
                    "capture" => "images",
                    "conversation" => "conversations",
                    "note" => "notes",
                    "recording" => "recordings",
                    "clipboard" => {
                        library.opening.replace(library.open_source(card));
                        "clipboard"
                    }
                    _ => return None,
                };
                return Some(Reveal {
                    value: route.to_owned(),
                });
            }
            effect @ (EditNote { .. } | SaveNote | SaveCopy | SaveOrphan) => {
                let id = Uuid::parse_str(target.as_deref()?).ok()?;
                library.handle_note(id, &effect);
                return None;
            }
            effect @ PrepareBatch { .. } => {
                library.handle_note(Uuid::nil(), &effect);
                let PrepareBatch { mode, mut flush } = effect else {
                    unreachable!()
                };
                flush.retain(|id| {
                    Uuid::parse_str(id).is_ok_and(|key| library.drafts().note(key).is_some())
                });
                return Some(PrepareBatch { mode, flush });
            }
            Dismiss => {
                library.dismiss_note_alert();
                return Some(Dismiss);
            }
            Search { value } => return library.set_query(value).then_some(ReloadFilter),
            Reset => {
                library.set_query(String::new());
                return Some(Reset);
            }
            effect @ (Compact | Expand) => {
                library.set_compact(effect == Compact);
                return None;
            }
            ClearSelection => (Vec::new(), None, None),
            Select => {
                let id = target?;
                (vec![id.clone()], Some(id.clone()), Some(id))
            }
            ReplaceSelection { ids, focus, anchor } => (ids, focus, anchor),
            effect => return Some(effect),
        };
        library.set_selection(Selection {
            chosen: ids
                .iter()
                .map(|id| Uuid::parse_str(id))
                .collect::<Result<_, _>>()
                .ok()?,
            focus: focus.as_deref().map(Uuid::parse_str).transpose().ok()?,
            anchor: anchor.as_deref().map(Uuid::parse_str).transpose().ok()?,
        });
        Some(ReplaceSelection { ids, focus, anchor })
    }

    pub fn resolve(self, live: BrowserContext) -> Option<BrowserEffect> {
        self.resolve_inner(live, None)
    }

    /// A queued command is checked against the most recently committed
    /// page. No stale view flags or serialized page order can authorize it.
    pub fn resolve_frame(
        self,
        mut live: BrowserContext,
        frame: Option<&Frame>,
    ) -> Option<BrowserEffect> {
        let card = self
            .target
            .as_deref()
            .and_then(|id| frame?.cards.iter().find(|c| c.id == id));
        live.kind = card.map(|c| c.kind.clone());
        live.image = card.is_some_and(|c| c.picture);
        live.files = card.is_some_and(|c| c.files);
        live.video = card.is_some_and(|c| c.video);
        live.listed_draft &= card.is_none();
        live.selected.clear();
        if let Some(card) = card
            && live.chosen.contains(&card.id)
        {
            live.selected.push(card.id.clone());
        }
        self.resolve_inner(live, frame)
    }

    fn resolve_inner(self, live: BrowserContext, frame: Option<&Frame>) -> Option<BrowserEffect> {
        use BrowserEffect::*;
        let id = self.target.as_deref();
        let focused = id.is_some() && live.focus.as_deref() == id;
        let effect = match self.intent {
            Intent::Immediate(effect) => effect,
            Intent::Search { section, query } if section == live.section && query != live.query => {
                Search { value: query }
            }
            Intent::Select { shift, toggle } if live.kind.is_some() || live.listed_draft => {
                // Draft rows cannot join a selection of persisted records.
                if live.listed_draft || live.draft.is_some() || (!shift && !toggle) {
                    Select
                } else {
                    live.pick(id?, shift, toggle, frame)?
                }
            }
            Intent::Delete if focused && id == live.draft.as_deref() => DiscardDraft,
            Intent::Delete if focused && live.selected.iter().any(|s| Some(s.as_str()) == id) => {
                ConfirmDelete
            }
            Intent::Orphan(copy) if id == live.orphan.as_deref() => {
                if copy {
                    CopyOrphan
                } else {
                    SaveOrphan
                }
            }
            Intent::Batch(mode) if !live.chosen.is_empty() => {
                let dirty: HashSet<_> = live.dirty.into_iter().collect();
                let flush = live
                    .chosen
                    .into_iter()
                    .filter(|id| dirty.contains(id))
                    .collect();
                PrepareBatch { mode, flush }
            }
            Intent::Row(effect) => {
                let kind = live.kind.as_deref()?;
                let text =
                    !live.image && !live.files && !matches!(kind, "recording" | "conversation");
                match effect {
                    EditNote { .. } | SaveNote | SaveCopy
                        if !focused || kind != "note" || live.section != "notes" =>
                    {
                        return None;
                    }
                    Edit | Sample | Export | Ocr | RepeatOcr if !live.image => return None,
                    History if kind != "clipboard" => return None,
                    CopyPaths if !live.files => return None,
                    CopyPlain | Script | AsNote if !text => return None,
                    Pin if kind == "recording" => PinRecording,
                    Pin if live.video => PinVideo,
                    Pin | Qr if live.files => return None,
                    _ => effect,
                }
            }
            _ => return None,
        };
        Some(effect)
    }
}

impl BrowserContext {
    // A range uses the committed page order, not GPUI's transient row index.
    // Drafts are mutually exclusive with multi-selection and resolved above.
    fn pick(
        &self,
        id: &str,
        shift: bool,
        toggle: bool,
        frame: Option<&Frame>,
    ) -> Option<BrowserEffect> {
        let count = frame.map_or(self.page.len(), |p| p.cards.len());
        let at = |index: usize| match frame {
            Some(p) => p.cards.get(index).map(|c| &c.id),
            None => self.page.get(index),
        };
        let position = |value: &str| (0..count).find(|i| at(*i).is_some_and(|key| key == value));
        let index = |key: &Option<String>| key.as_deref().and_then(position).unwrap_or(usize::MAX);
        let cursor = Cursor {
            focus: index(&self.focus),
            anchor: index(&self.anchor),
        };
        let chosen: HashSet<_> = self.chosen.iter().collect();
        let mut mask: Vec<_> = (0..count)
            .map(|i| u8::from(at(i).is_some_and(|id| chosen.contains(id))))
            .collect();
        let next = cursor.select(
            &mut mask,
            SelectionAction {
                page: count,
                target: position(id)?,
                refresh: false,
                gallery: false,
                had_focus: self.focus.is_some(),
                draft: false,
                shift,
                toggle,
            },
        );
        Some(BrowserEffect::ReplaceSelection {
            focus: at(next.focus).cloned(),
            anchor: at(next.anchor).cloned(),
            ids: mask
                .into_iter()
                .enumerate()
                .filter(|(_, set)| *set != 0)
                .filter_map(|(i, _)| at(i).cloned())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "5ABD5CAB-4F6B-4A94-A807-BEEDBCC98F73";
    const OTHER: &str = "DA011915-ECCE-4BEE-94B6-820C45EDD16B";

    fn run(op: &str, id: &str, value: &str, context: BrowserContext) -> Option<BrowserEffect> {
        BrowserCommand::parse(Command { op, id, value })?.resolve(context)
    }

    #[test]
    fn workspace_selection_is_committed_before_native_projection() {
        let library = Library::default();
        let run = |op, id, value, context| {
            BrowserCommand::parse(Command { op, id, value })?.resolve_library(context, &library)
        };
        let stale = || BrowserContext {
            listed_draft: true,
            chosen: vec![ID.into()],
            dirty: vec![ID.into(), OTHER.into()],
            ..note()
        };
        let lowercase = OTHER.to_lowercase();
        assert!(run("batch", "", "tag", stale()).is_none());
        assert_eq!(
            run("select", &lowercase, "c", stale()),
            Some(BrowserEffect::ReplaceSelection {
                ids: vec![OTHER.into()],
                focus: Some(OTHER.into()),
                anchor: Some(OTHER.into())
            })
        );
        assert_eq!(library.selection().focus, Uuid::parse_str(OTHER).ok());
        // A stale client cannot claim drafts exist or hide a real edit.
        assert_eq!(
            run("batch", "", "tag", stale()),
            Some(BrowserEffect::PrepareBatch {
                mode: Batch::Tag,
                flush: vec![]
            })
        );
        library
            .drafts()
            .edit(Uuid::parse_str(OTHER).unwrap(), 1, "before", "after", true)
            .unwrap();
        assert_eq!(
            run(
                "batch",
                "",
                "tag",
                BrowserContext {
                    dirty: vec![],
                    ..stale()
                }
            ),
            Some(BrowserEffect::PrepareBatch {
                mode: Batch::Tag,
                flush: vec![OTHER.into()]
            })
        );
        assert_eq!(
            run("select", "", "", stale()),
            Some(BrowserEffect::ReplaceSelection {
                ids: vec![],
                focus: None,
                anchor: None
            })
        );
        assert!(library.selection().chosen.is_empty());
        assert!(run("batch", "", "tag", stale()).is_none());
    }

    #[test]
    fn clear_requires_an_explicit_category_and_only_requests_a_review() {
        assert_eq!(
            run("requestClear", "", "clipboard", note()),
            Some(BrowserEffect::RequestClear {
                value: "clipboard".into()
            })
        );
        assert_eq!(run("requestClear", "", "all", note()), None);
        assert_eq!(run("requestClear", "", "", note()), None);
    }

    fn note() -> BrowserContext {
        BrowserContext {
            focus: Some(ID.into()),
            kind: Some("note".into()),
            section: "notes".into(),
            ..Default::default()
        }
    }

    #[test]
    fn selection_preserves_modifier_meaning_without_grouping_drafts() {
        use BrowserEffect::*;
        assert_eq!(run("select", ID, "", note()), Some(Select));
        let page = || BrowserContext {
            page: vec![ID.into(), OTHER.into(), "third".into()],
            chosen: vec![ID.into(), "third".into()],
            anchor: Some(ID.into()),
            ..note()
        };
        for (mode, expected) in [("s", vec![ID, OTHER]), ("cs", vec![ID, OTHER, "third"])] {
            assert_eq!(
                run("select", OTHER, mode, page()),
                Some(ReplaceSelection {
                    ids: expected.into_iter().map(str::to_owned).collect(),
                    focus: Some(OTHER.into()),
                    anchor: Some(ID.into())
                })
            );
        }
        assert_eq!(
            run("select", ID, "c", page()),
            Some(ReplaceSelection {
                ids: vec!["third".into()],
                focus: Some("third".into()),
                anchor: Some("third".into())
            })
        );
        assert_eq!(
            run(
                "select",
                ID,
                "cs",
                BrowserContext {
                    listed_draft: true,
                    ..Default::default()
                }
            ),
            Some(Select)
        );
        assert_eq!(
            run(
                "select",
                ID,
                "cs",
                BrowserContext {
                    draft: Some(OTHER.into()),
                    ..note()
                }
            ),
            Some(Select)
        );
        assert_eq!(run("select", "", "", note()), Some(ClearSelection));
        assert!(run("select", ID, "", BrowserContext::default()).is_none());
        assert!(run("select", "broken", "", note()).is_none());
        assert!(run("select", ID, "ctrl", note()).is_none());
    }

    #[test]
    fn deletion_is_bound_to_current_focus_and_never_falls_back_from_stale_rows() {
        use BrowserEffect::*;
        let selected = || BrowserContext {
            selected: vec![ID.into(), OTHER.into()],
            ..note()
        };
        assert_eq!(run("delete", ID, "", selected()), Some(ConfirmDelete));
        assert!(run("delete", OTHER, "", selected()).is_none());
        assert!(run("delete", ID, "", note()).is_none());
        assert_eq!(
            run(
                "delete",
                ID,
                "",
                BrowserContext {
                    draft: Some(ID.into()),
                    ..selected()
                }
            ),
            Some(DiscardDraft)
        );
        assert!(run("delete", "", "", selected()).is_none());
    }

    #[test]
    fn note_requires_a_live_editor_and_an_exact_baseline() {
        let payload = r#"{"version":1,"base":"初稿\u0000","text":"新的内容\n"}"#;
        assert_eq!(
            run("editNote", ID, payload, note()),
            Some(BrowserEffect::EditNote {
                value: payload.into()
            })
        );
        assert!(run("editNote", OTHER, payload, note()).is_none());
        assert!(
            run(
                "editNote",
                ID,
                payload,
                BrowserContext {
                    section: "library".into(),
                    ..note()
                }
            )
            .is_none()
        );
        assert!(run("editNote", ID, r#"{"text":"no base"}"#, note()).is_none());
        let detached = || BrowserContext {
            orphan: Some(OTHER.into()),
            ..note()
        };
        assert!(run("orphan", ID, "copy", detached()).is_none());
        assert_eq!(
            run("orphan", OTHER, "copy", detached()),
            Some(BrowserEffect::CopyOrphan)
        );
    }

    #[test]
    fn batch_only_flushes_drafts_in_the_captured_selection() {
        let live = || BrowserContext {
            chosen: vec![ID.into()],
            dirty: vec![OTHER.into(), ID.into()],
            ..note()
        };
        assert_eq!(
            run("batch", "", "merge", live()),
            Some(BrowserEffect::PrepareBatch {
                mode: Batch::Merge,
                flush: vec![ID.into()]
            })
        );
        assert!(run("batch", "", "delete", live()).is_none());
        assert!(run("batch", "", "tag", BrowserContext::default()).is_none());
    }

    #[test]
    fn target_kind_and_queue_state_control_delivery() {
        assert!(run("ocr", ID, "force", note()).is_none());
        assert!(run("history", ID, "", note()).is_none());
        assert_eq!(
            run(
                "pin",
                ID,
                "",
                BrowserContext {
                    kind: Some("recording".into()),
                    ..note()
                }
            ),
            Some(BrowserEffect::PinRecording)
        );
        assert_eq!(
            run(
                "pin",
                ID,
                "",
                BrowserContext {
                    kind: Some("clipboard".into()),
                    video: true,
                    files: true,
                    ..note()
                }
            ),
            Some(BrowserEffect::PinVideo)
        );
        assert!(run("search", "previous", "abc", note()).is_none());
        assert!(run("drop", "", r#"["x\u0000y"]"#, note()).is_none());
        assert!(run("drop", "", r#"["../not-absolute"]"#, note()).is_none());
        assert!(run("compact", "", "bad", note()).is_none());
    }

    #[test]
    fn browser_context_resolves_ids_and_effects_against_the_current_frame() {
        let live:BrowserContext=serde_json::from_str(r#"{"section":"notes","focus":"5ABD5CAB-4F6B-4A94-A807-BEEDBCC98F73","kind":"note","listedDraft":false}"#).unwrap();
        // The current frame determines the record kind.
        assert!(live.kind.is_none());
        let command = || {
            BrowserCommand::parse(Command {
                op: "saveCopy",
                id: &ID.to_lowercase(),
                value: "",
            })
            .unwrap()
        };
        assert!(command().resolve_frame(note(), None).is_none());
        let mut frame = Frame::default();
        for id in [ID, OTHER] {
            frame.cards.push(std::sync::Arc::new(crate::pages::Card {
                payload: Default::default(),
                key: Uuid::parse_str(id).unwrap().into_bytes(),
                id: id.into(),
                kind: "note".into(),
                title: crate::pages::Title::Untitled,
                subtitle: String::new(),
                favorite: false,
                version: 1,
                picture: false,
                files: false,
                video: false,
                offline: false,
                day: String::new(),
                time: String::new(),
                thumbnail: None,
            }));
        }
        let effect = command().resolve_frame(live, Some(&frame)).unwrap();
        let select = BrowserCommand::parse(Command {
            op: "select",
            id: OTHER,
            value: "s",
        })
        .unwrap();
        let mut context = note();
        context.anchor = Some(ID.into());
        context.page = vec![OTHER.into()];
        assert_eq!(
            select.resolve_frame(context, Some(&frame)),
            Some(BrowserEffect::ReplaceSelection {
                ids: vec![ID.into(), OTHER.into()],
                focus: Some(OTHER.into()),
                anchor: Some(ID.into())
            })
        );
        assert_eq!(
            serde_json::to_value(effect).unwrap(),
            serde_json::json!({"op":"saveCopy"})
        );
    }
}
