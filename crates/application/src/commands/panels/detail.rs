//! A single panel per library survives selection updates. Drafts outlive the
//! panel, but detached readers, failure messages and copy cursors do not.
use super::*;
use andthen_core::browse::navigation::Selection;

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
        let panel = state.as_mut()?;
        let Some(card) = self.active_card() else {
            panel.inspector = Inspector::default();
            return None;
        };
        let inspector = &mut panel.inspector;
        let row = inspector.row(&card);
        inspector.card = Arc::downgrade(&card);
        inspector.refresh(&row);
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
            controls: panel.inspector_controls(&card.id)?,
            offline: panel.inspector_offline(english).unwrap_or_default(),
        })
    }

    pub fn read_inspector(
        &self,
        id: &str,
        label: fn(f64) -> String,
        wake: impl FnOnce() + Send + 'static,
    ) {
        let mut state = self.inspector.borrow_mut();
        if let Some(inspector) = state.as_mut().map(|v| &mut v.inspector)
            && inspector.id == id
            && let Some(store) = DesktopWorkspace::store()
        {
            inspector
                .events
                .start(inspector.id.clone(), store, label, wake);
        }
    }

    pub fn command_inspector(&self, op: &str, id: &str, value: &str) -> Option<Update> {
        let card = self.active_card().filter(|v| v.id == id)?;
        let key = Uuid::from_bytes(card.key);
        let mut state = self.inspector.borrow_mut();
        let inspector = &mut state.as_mut()?.inspector;
        let effect = inspector.resolve(op, id, value, inspector.row(&card), Some(self))?;
        let book = self.drafts();
        match effect {
            "close" => {
                state.take();
            }
            "retry" => return Some(Update::Reload),
            "refresh" => (),
            "recognize" => return Some(Update::Recognize(key)),
            "tags" | "comment" => {
                let info = self.inspection(None)?;
                let tags = effect == "tags";
                book.edit_inspector(
                    key,
                    tags,
                    if tags { &info.tags } else { &info.comment },
                    value,
                );
                inspector.issue = None;
            }
            "discard" => {
                book.discard_inspectors(&[card.key].into());
                inspector.issue = None;
            }
            "save" => {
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
