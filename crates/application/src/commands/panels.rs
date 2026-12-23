//! The current card supplies the inspector and its commands. Only timeline
//! pages and edit failures live in the panel. Drafts outlive the panel.
use crate::inspector::{Controls, Projection, Timeline, Update};
use crate::{
    pages::{Card, Library},
    workspace::DesktopWorkspace,
};
use andthen_core::browse::{drafts::InspectorField, navigation::Selection};
use uuid::Uuid;

#[derive(Default)]
pub struct LibraryPanels {
    issue: Option<i32>,
    id: String,
    timeline: Option<(u64, String)>,
    events: Timeline,
}

fn offline(card: &Card, english: bool) -> String {
    if !card.offline {
        return String::new();
    }
    let volumes = &card.payload.missing;
    if volumes.is_empty() {
        return if english {
            "Original location missing. Check image volumes in Storage."
        } else {
            "未找到原件位置，请在存储管理中检查图片卷。"
        }
        .into();
    }
    let list = volumes
        .iter()
        .map(|v| format!("#{v:03}"))
        .collect::<Vec<_>>()
        .join(if english { ", " } else { "、" });
    if english {
        format!("Original offline. Reconnect image volume {list}")
    } else {
        format!("原件离线，请接回图片卷 {list}")
    }
}

impl Library {
    pub fn reveal_inspector(&self, id: Uuid) {
        if self.frame().is_none_or(|frame| frame.lookup(id).is_none()) {
            return;
        }
        self.set_preview_id(None);
        if self.active_card().is_none_or(|c| c.key != id.into_bytes()) {
            self.set_selection(Selection::single(Some(id)));
        }
        self.inspector
            .borrow_mut()
            .get_or_insert_with(Default::default);
    }

    pub fn inspector_view(&self, english: bool) -> Option<Projection> {
        let mut state = self.inspector.borrow_mut();
        let inspector = state.as_mut()?;
        let Some(card) = self.active_card() else {
            *inspector = LibraryPanels::default();
            return None;
        };
        let timeline = (card.kind == "clipboard").then(|| card.timeline_key());
        let switched = inspector.id != card.id;
        if switched {
            inspector.issue = None;
            inspector.id.clone_from(&card.id);
        }
        if switched || inspector.timeline != timeline {
            inspector.events.reset(timeline.is_some());
            inspector.timeline = timeline;
        }
        inspector.events.collect();
        let issue=match (inspector.issue,english) {
            (None,_)=>"",
            (Some(-1),true)=>"The record has been deleted.",
            (Some(-1),false)=>"记录已删除。",
            (Some(-3),true)=>"This comment changed elsewhere. Your draft is still here. Copy it before discarding changes to view the latest comment.",
            (Some(-3),false)=>"其他操作已更新备注。草稿仍保留，可先复制，再撤销改动以查看新备注。",
            (_,true)=>"Could not save the changes. Your draft has been retained.",
            (_,false)=>"无法保存更改，草稿已保留。",
        }.to_owned();
        let (created, used) = card.dates();
        Some(Projection {
            created,
            used,
            issue,
            controls: Controls {
                events: inspector.events.rows(),
                requested: inspector.events.requested,
                loading: inspector.events.loading,
                failed: inspector.events.failed,
                more: inspector.events.more(),
                editable: card.kind != "recording",
            },
            offline: offline(&card, english),
        })
    }

    pub fn read_inspector(
        &self,
        id: &str,
        label: fn(f64) -> String,
        wake: impl FnOnce() + Send + 'static,
    ) {
        let mut state = self.inspector.borrow_mut();
        if let Some(inspector) = state.as_mut()
            && inspector.id == id
            && let Some(store) = DesktopWorkspace::store()
        {
            inspector
                .events
                .start(inspector.id.clone(), store, label, wake);
        }
    }

    pub(crate) fn edit_inspector(
        &self,
        id: &str,
        field: InspectorField,
        base: &str,
        text: &str,
    ) -> Option<()> {
        let card = self
            .active_card()
            .filter(|v| v.id == id && v.kind != "recording")?;
        let mut state = self.inspector.borrow_mut();
        let inspector = state.as_mut().filter(|panel| panel.id == id)?;
        let info = self.inspection(None)?;
        let saved = match field {
            InspectorField::Tags => &info.tags,
            InspectorField::Comment => &info.comment,
        };
        self.drafts()
            .edit_inspector(Uuid::from_bytes(card.key), field, saved, base, text)
            .then_some(())?;
        inspector.issue = None;
        Some(())
    }

    pub fn command_inspector(&self, op: &str, id: &str, value: &str) -> Option<Update> {
        let card = self.active_card().filter(|v| v.id == id)?;
        let key = Uuid::from_bytes(card.key);
        let mut state = self.inspector.borrow_mut();
        let inspector = state.as_mut().filter(|panel| panel.id == id)?;
        let timeline = || {
            card.kind == "clipboard" && inspector.timeline.as_ref() == Some(&card.timeline_key())
        };
        let editable = card.kind != "recording";
        let book = self.drafts();
        match op.strip_prefix("inspector.")? {
            "close" => {
                state.take();
            }
            "retry" => return Some(Update::Reload),
            "more" if timeline() && inspector.events.advance() => (),
            "reload" if timeline() && inspector.events.failed => inspector.events.reset(true),
            cmd @ ("reset" | "select") if timeline() => {
                let copy = if cmd == "select" {
                    Some(inspector.events.select(key, value)?)
                } else {
                    None
                };
                self.choose_event(key, copy);
            }
            "recognize" if card.picture && !card.offline => return Some(Update::Recognize(key)),
            "discard" if editable => {
                book.discard_inspectors(&[card.key].into());
                inspector.issue = None;
            }
            "save" if editable => {
                let store = DesktopWorkspace::store()?;
                match crate::inspector::save(&store, book, key) {
                    Ok(()) => {
                        inspector.issue = None;
                        return Some(Update::Reload);
                    }
                    Err(-4) => return None, // Repeated activation after a committed save.
                    Err(code) => inspector.issue = Some(code),
                }
            }
            _ => return None,
        }
        Some(Update::Project)
    }
}
