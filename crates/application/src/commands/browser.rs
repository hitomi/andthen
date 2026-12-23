//! Decode the GPUI message before queueing it. Resolve it against the live
//! window when dequeued. A selection, section, or draft may have changed.
use super::Command;
use crate::pages::{Frame, Library};
use andthen_core::browse::{Cursor, SelectionAction, navigation::Selection};
use std::{collections::HashSet, path::PathBuf};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Batch {
    Tag,
    Export,
    Merge,
    Ai,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BrowserEffect {
    General,
    PasteAccess,
    Capture,
    Record,
    NewChat,
    ManagePins,
    RequestClear { value: String },
    Import(Option<Vec<PathBuf>>),
    Reset,
    ReloadFilter,
    Newer,
    More,
    Dismiss,
    Warning,
    SelectionChanged,
    DiscardDraft,
    ConfirmDelete,
    CopyOrphan,
    PrepareBatch { mode: Batch, unsaved: bool },
    Open,
    Reveal { value: String },
    OpenHistory { event: Option<Uuid> },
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
    Compact(bool),
    Batch(Batch),
    Delete,
    Orphan(bool),
    Select { shift: bool, toggle: bool },
    Row(BrowserEffect),
}

pub struct BrowserCommand {
    pub(crate) target: Option<Uuid>,
    intent: Intent,
}

impl BrowserCommand {
    pub fn dropped(paths: &[PathBuf]) -> Option<Self> {
        if paths.is_empty()
            || paths
                .iter()
                .any(|p| !p.is_absolute() || p.as_os_str().as_encoded_bytes().contains(&0))
        {
            return None;
        }
        Some(Self {
            target: None,
            intent: Intent::Immediate(BrowserEffect::Import(Some(paths.to_vec()))),
        })
    }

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
            "import" => Immediate(E::Import(None)),
            "search" => Search {
                section: id.into(),
                query: value.into(),
            },
            "reset" => Immediate(E::Reset),
            "compact" if matches!(value, "1" | "0") => Compact(value == "1"),
            "newer" => Immediate(E::Newer),
            "more" => Immediate(E::More),
            "dismiss" => Immediate(E::Dismiss),
            "warning" => Immediate(E::Warning),
            "select" if id.is_empty() && value.is_empty() => Select {
                shift: false,
                toggle: false,
            },
            "batch" => Batch(match value {
                "tag" => self::Batch::Tag,
                "export" => self::Batch::Export,
                "merge" => self::Batch::Merge,
                "ai" => self::Batch::Ai,
                _ => return None,
            }),
            _ => {
                if id.len() != 36 {
                    return None;
                }
                target = Some(Uuid::parse_str(id).ok()?);
                match op {
                    "select" if matches!(value, "" | "s" | "c" | "cs") => Select {
                        shift: value.contains('s'),
                        toggle: value.contains('c'),
                    },
                    "delete" => Delete,
                    "orphan" if matches!(value, "" | "copy") => Orphan(value == "copy"),
                    "open" => Row(E::Open),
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

    /// Resolve only against the committed page and current selection at dequeue.
    pub fn resolve_library(self, library: &Library) -> Option<BrowserEffect> {
        use BrowserEffect::*;
        let effect = match self.intent {
            Intent::Immediate(Dismiss) => {
                library.dismiss_note_alert();
                Dismiss
            }
            Intent::Immediate(Reset) => {
                library.set_query(String::new());
                Reset
            }
            Intent::Immediate(effect) => effect,
            Intent::Search { section, query } => {
                if section != library.section() || query == library.query() {
                    return None;
                }
                return library.set_query(query).then_some(ReloadFilter);
            }
            Intent::Compact(value) => {
                library.set_compact(value);
                return None;
            }
            Intent::Select { shift, toggle } => {
                let selection = match self.target {
                    None => Selection::default(),
                    Some(id) => {
                        let frame = library.frame();
                        if let Some(page) = frame.as_ref().filter(|f| f.contains(&id)) {
                            if (shift || toggle) && library.focused_draft().is_none() {
                                pick(page, library.selection(), id, shift, toggle)?
                            } else {
                                Selection::single(Some(id))
                            }
                        } else if library.listed_drafts().contains(&id) {
                            // Drafts cannot join a selection of persisted records.
                            Selection::single(Some(id))
                        } else {
                            return None;
                        }
                    }
                };
                library.set_selection(selection);
                SelectionChanged
            }
            Intent::Delete => {
                let id = self.target?;
                let selected = library.selection();
                if selected.focus != Some(id) {
                    return None;
                }
                if library.focused_draft() == Some(id) {
                    DiscardDraft
                } else if selected.chosen.contains(&id) && library.frame()?.contains(&id) {
                    ConfirmDelete
                } else {
                    return None;
                }
            }
            Intent::Orphan(copy) => {
                if library.section() != "notes" || library.page_status().0 {
                    return None;
                }
                let frame = library.frame();
                let visible = library.selection().focus.filter(|id| {
                    frame
                        .as_ref()
                        .and_then(|f| f.lookup(*id))
                        .is_some_and(|card| card.kind == "note")
                });
                let id = self.target?;
                if library.drafts().orphan(visible) != Some(id) {
                    return None;
                }
                if !copy {
                    library.handle_note(id, &SaveCopy);
                    return None;
                }
                CopyOrphan
            }
            Intent::Batch(mode) => {
                let chosen = library.selection().chosen;
                if chosen.is_empty() {
                    return None;
                }
                let unsaved = !library.flush_selected_notes(&chosen);
                PrepareBatch { mode, unsaved }
            }
            Intent::Row(effect) => {
                let id = self.target?;
                let frame = library.frame()?;
                let card = frame.lookup(id)?;
                let kind = card.kind.as_str();
                let text =
                    !card.picture && !card.files && !matches!(kind, "recording" | "conversation");
                match effect {
                    Open => {
                        let route = match kind {
                            _ if card.picture => "preview",
                            _ if !matches!(
                                library.section(),
                                "library" | "favorites" | "images"
                            ) =>
                            {
                                "select"
                            }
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
                        Reveal {
                            value: route.into(),
                        }
                    }
                    SaveNote | SaveCopy => {
                        if kind == "note"
                            && library.section() == "notes"
                            && library.selection().focus == Some(id)
                        {
                            library.handle_note(id, &effect);
                        }
                        return None;
                    }
                    Edit | Sample | Export | Ocr | RepeatOcr if !card.picture => return None,
                    History if kind == "clipboard" => OpenHistory {
                        event: library.copy_id(card),
                    },
                    History => return None,
                    CopyPaths if !card.files => return None,
                    CopyPlain | Script | AsNote if !text => return None,
                    Pin if kind == "recording" => PinRecording,
                    Pin if card.video => PinVideo,
                    Pin | Qr if card.files => return None,
                    _ => effect,
                }
            }
        };
        Some(effect)
    }
}

// Ranges use the committed page order, never a transient GPUI row index.
fn pick(
    frame: &Frame,
    selection: Selection,
    id: Uuid,
    shift: bool,
    toggle: bool,
) -> Option<Selection> {
    let position = |value: Uuid| frame.cards.iter().position(|c| c.key == *value.as_bytes());
    let cursor = Cursor {
        focus: selection.focus.and_then(position).unwrap_or(usize::MAX),
        anchor: selection.anchor.and_then(position).unwrap_or(usize::MAX),
    };
    let chosen: HashSet<_> = selection.chosen.into_iter().map(Uuid::into_bytes).collect();
    let mut mask: Vec<_> = frame
        .cards
        .iter()
        .map(|c| u8::from(chosen.contains(&c.key)))
        .collect();
    let next = cursor.select(
        &mut mask,
        SelectionAction {
            page: frame.cards.len(),
            target: position(id)?,
            refresh: false,
            gallery: false,
            had_focus: selection.focus.is_some(),
            draft: false,
            shift,
            toggle,
        },
    );
    let at = |index: usize| frame.cards.get(index).map(|c| Uuid::from_bytes(c.key));
    Some(Selection {
        focus: at(next.focus),
        anchor: at(next.anchor),
        chosen: frame
            .cards
            .iter()
            .zip(mask)
            .filter(|(_, set)| *set != 0)
            .map(|(c, _)| Uuid::from_bytes(c.key))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use BrowserEffect::*;
    use andthen_core::browse::navigation::{Mode, Section};
    use andthen_storage::live::Live;
    use std::{path::Path, sync::Arc};

    const ID: &str = "5ABD5CAB-4F6B-4A94-A807-BEEDBCC98F73";
    const OTHER: &str = "DA011915-ECCE-4BEE-94B6-820C45EDD16B";
    const THIRD: &str = "B534E561-A738-4F8B-9C05-92D88F695074";

    fn run(library: &Library, op: &str, id: &str, value: &str) -> Option<BrowserEffect> {
        BrowserCommand::parse(Command { op, id, value })?.resolve_library(library)
    }

    fn load(library: &Library, store: &Arc<Live>, section: Section) {
        library.visit(section, None);
        let ticket = library
            .request_page(store.clone(), Mode::Refresh, false)
            .unwrap()
            .unwrap()
            .recv_blocking()
            .unwrap();
        assert!(library.accept_page(ticket).unwrap().accepted);
    }

    fn notes(test: impl FnOnce(&Library, &Arc<Live>, &Path)) {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        {
            let store = Live::open(&root, false, 1 << 20).unwrap();
            for (i, key) in [THIRD, OTHER, ID].into_iter().enumerate() {
                store
                    .write(|db| crate::notes::create_note(&db, key, (i + 1) as f64, "base"))
                    .unwrap();
            }
            let library = Library::default();
            library.media_dates(
                |_| Default::default(),
                |_, _| 20261218.,
                |file| file.ends_with(".mp4"),
            );
            load(&library, &store, Section::Notes);
            test(&library, &store, &root);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clear_requires_an_explicit_category_and_only_requests_a_review() {
        let library = Library::default();
        assert_eq!(
            run(&library, "requestClear", "", "clipboard"),
            Some(RequestClear {
                value: "clipboard".into()
            })
        );
        assert_eq!(run(&library, "requestClear", "", "all"), None);
        assert_eq!(run(&library, "requestClear", "", ""), None);
    }

    #[test]
    fn selection_preserves_modifier_meaning_in_committed_page_order() {
        notes(|library, _, _| {
            let [first, second, third] =
                [ID, OTHER, THIRD].map(|key| Uuid::parse_str(key).unwrap());
            let select = |key: &str, value: &str| run(library, "select", key, value);
            assert_eq!(select(&OTHER.to_lowercase(), ""), Some(SelectionChanged));
            assert_eq!(library.selection(), Selection::single(Some(second)));
            let initial = || {
                library.set_selection(Selection {
                    chosen: vec![first, third],
                    focus: Some(first),
                    anchor: Some(first),
                })
            };
            for (mode, chosen) in [
                ("s", vec![first, second]),
                ("cs", vec![first, second, third]),
            ] {
                initial();
                assert_eq!(select(OTHER, mode), Some(SelectionChanged));
                assert_eq!(
                    library.selection(),
                    Selection {
                        chosen,
                        focus: Some(second),
                        anchor: Some(first)
                    }
                );
            }
            initial();
            assert_eq!(select(ID, "c"), Some(SelectionChanged));
            assert_eq!(library.selection(), Selection::single(Some(third)));
            assert_eq!(select("", ""), Some(SelectionChanged));
            assert_eq!(library.selection(), Selection::default());
            assert!(select("broken", "").is_none());
            assert!(select(ID, "ctrl").is_none());
            assert!(select(&Uuid::new_v4().to_string(), "").is_none());
        });
    }

    #[test]
    fn deletion_is_bound_to_current_focus_and_never_falls_back_from_stale_rows() {
        notes(|library, _, _| {
            let delete = || {
                BrowserCommand::parse(Command {
                    op: "delete",
                    id: ID,
                    value: "",
                })
                .unwrap()
            };
            let first = Uuid::parse_str(ID).unwrap();
            library.set_selection(Selection::single(Some(first)));
            assert_eq!(delete().resolve_library(library), Some(ConfirmDelete));
            let queued = delete();
            run(library, "select", OTHER, "s");
            assert!(queued.resolve_library(library).is_none());
            library.set_selection(Selection {
                focus: Some(first),
                ..Default::default()
            });
            assert!(delete().resolve_library(library).is_none());
            assert!(run(library, "delete", "", "").is_none());
            library.visit(Section::Images, None);
            library.set_selection(Selection::single(Some(first)));
            assert!(delete().resolve_library(library).is_none());
        });
    }

    #[test]
    fn note_save_requires_a_live_editor_and_current_focus() {
        notes(|library, store, _| {
            let session = crate::workspace::CatalogSession::new(store.clone());
            let _observer = library.observe_test_notes(session.token());
            let id = Uuid::parse_str(ID).unwrap();
            let text = "new\0text\n";
            library.set_selection(Selection::single(Some(id)));
            library.edit_note(ID, 1, "base".into(), text.into());
            let queued = BrowserCommand::parse(Command {
                op: "saveNote",
                id: ID,
                value: "",
            })
            .unwrap();
            run(library, "select", OTHER, "");
            queued.resolve_library(library);
            assert_eq!(library.drafts().note(id).unwrap().text.as_ref(), text);
            run(library, "select", ID, "");
            run(library, "saveNote", ID, "");
            assert!(library.drafts().note(id).is_none());
            load(library, store, Section::Library);
            library.set_selection(Selection::single(Some(id)));
            library.edit_note(ID, 2, text.into(), "wrong section".into());
            assert!(library.drafts().note(id).is_none());
            assert!(
                BrowserCommand::parse(Command {
                    op: "editNote",
                    id: ID,
                    value: r#"{"version":1,"base":"old","text":"new"}"#
                })
                .is_none()
            );
        });
    }

    #[test]
    fn batch_only_flushes_drafts_in_the_current_selection() {
        notes(|library, store, _| {
            let [first, second] = [ID, OTHER].map(|key| Uuid::parse_str(key).unwrap());
            let batch = || {
                BrowserCommand::parse(Command {
                    op: "batch",
                    id: "",
                    value: "merge",
                })
                .unwrap()
            };
            library.set_selection(Selection::default());
            assert!(batch().resolve_library(library).is_none());
            assert!(run(library, "batch", "", "delete").is_none());
            for id in [first, second] {
                library
                    .drafts()
                    .edit(id, 1, "base", "edited", true)
                    .unwrap();
            }
            library.set_selection(Selection::single(Some(first)));
            assert_eq!(
                batch().resolve_library(library),
                Some(PrepareBatch {
                    mode: Batch::Merge,
                    unsaved: true
                })
            );
            let queued = batch();
            let session = crate::workspace::CatalogSession::new(store.clone());
            let _observer = library.observe_test_notes(session.token());
            run(library, "select", OTHER, "");
            assert_eq!(
                queued.resolve_library(library),
                Some(PrepareBatch {
                    mode: Batch::Merge,
                    unsaved: false
                })
            );
            assert_eq!(library.drafts().pending(), [first]);
        });
    }

    #[test]
    fn target_kind_and_queue_state_control_delivery() {
        use crate::input::archive::{Content, Details};
        notes(|library, store, root| {
            assert!(run(library, "ocr", ID, "force").is_none());
            assert!(run(library, "history", ID, "").is_none());
            assert!(run(library, "search", "previous", "abc").is_none());
            assert!(BrowserCommand::dropped(&[]).is_none());
            assert!(BrowserCommand::dropped(&[root.join("x\0y")]).is_none());
            assert!(
                BrowserCommand::dropped(&[root.join("image"), PathBuf::from("../not-absolute")])
                    .is_none()
            );
            let paths = [
                root.join("图像.png"),
                root.join("图像.png"),
                root.join("other.png"),
            ];
            assert_eq!(
                BrowserCommand::dropped(&paths)
                    .unwrap()
                    .resolve_library(library),
                Some(BrowserEffect::Import(Some(paths.to_vec())))
            );
            assert!(run(library, "compact", "", "bad").is_none());

            let path = root.join("test.mp4");
            std::fs::write(&path, b"movie").unwrap();
            let file = path.to_str().unwrap();
            store
                .write(|db| crate::recording::register::register(db, file, None))
                .unwrap();
            let clipboard = Content {
                details: Details {
                    files: vec![file.to_owned()],
                    ..Default::default()
                },
                ..Default::default()
            }
            .publish(store)
            .unwrap();
            load(library, store, Section::Library);
            let frame = library.frame().unwrap();
            let recording = frame
                .cards
                .iter()
                .find(|card| card.kind == "recording")
                .unwrap();
            assert_eq!(run(library, "pin", &recording.id, ""), Some(PinRecording));
            assert_eq!(run(library, "pin", &clipboard, ""), Some(PinVideo));
            assert_eq!(run(library, "search", "library", "abc"), Some(ReloadFilter));
            assert!(run(library, "search", "library", "abc").is_none());
            assert_eq!(library.query(), "abc");
        });
    }
}
