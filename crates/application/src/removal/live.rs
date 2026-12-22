//! An open review binds the actual order and clipboard event proof. A
//! platform confirmation carries only the identity of the presented sheet.
use super::*;
use crate::workspace::DesktopWorkspace;
use andthen_storage::{clipboard::index::Entry, documents::Catalog};
use std::{collections::HashSet, rc::Rc};
use uuid::Uuid;

pub(super) struct Frozen {
    order: Option<crate::input::archive::order::Review>,
    records: Rc<Vec<Id>>,
    pub(super) members: HashSet<Id>,
    proof: Option<(Vec<Entry>, usize)>,
    selected: Option<Arc<crate::pages::Frame>>,
    category: Option<&'static str>,
    stamps: Vec<(i64, i64)>,
    queued: Cell<bool>,
    #[cfg(test)]
    committed: Cell<bool>,
    pub(super) changed: Cell<bool>,
}
impl Frozen {
    fn category_ids(db: &Catalog<'_>, kind: &str) -> Result<Vec<Id>, i32> {
        let mut ids = vec![];
        db.matching_ids("", Some(kind), true, false, |id| {
            ids.push(Uuid::parse_str(id).map_err(|_| -2)?.into_bytes());
            Ok(())
        })?;
        Ok(ids)
    }

    fn capture(scope: i32, app: &crate::workspace::Application) -> Result<Self, i32> {
        let store = app.store().ok_or(-1)?;
        let mut proof = None;
        let mut order = None;
        let mut selected = None;
        let mut category = None;
        let mut stamps = Vec::new();
        let records = match scope {
            0 => {
                if app.library.page_status().0 {
                    return Err(-1);
                }
                selected = Some(app.library.frame().ok_or(-1)?);
                let ids = app.library.chosen_ids().ok_or(-1)?;
                if selected.as_ref().is_some_and(|frame| {
                    ids.iter().any(|id| {
                        frame
                            .lookup(Uuid::from_bytes(*id))
                            .is_some_and(|card| card.kind == "clipboard")
                    })
                }) {
                    order = Some(app.tasks.history.review()?);
                }
                stamps = store.read(|db, _| db.removal_stamps(&ids))?;
                ids
            }
            2 => {
                order = Some(app.tasks.history.review()?);
                let snapshot = store.read(|db, _| db.clipboard_snapshot("", "all", true))?;
                let ids = snapshot.0.iter().rev().map(|r| r.id).collect();
                proof = Some(snapshot);
                ids
            }
            1 | 3..=5 => {
                let kind = crate::pages::catalog::filter_kind(scope).ok_or(-2)?;
                category = Some(kind);
                store.read(|db, _| {
                    let ids = Self::category_ids(&db, kind)?;
                    stamps = db.removal_stamps(&ids)?;
                    Ok(ids)
                })?
            }
            _ => return Err(-2),
        };
        if proof.is_none() && stamps.len() != records.len() {
            return Err(-603);
        }
        Ok(Self {
            order,
            category,
            stamps,
            members: records.iter().copied().collect(),
            records: Rc::new(records),
            proof,
            selected,
            queued: Cell::default(),
            #[cfg(test)]
            committed: Cell::default(),
            changed: Cell::default(),
        })
    }
    pub(super) fn begin_removal(
        &self,
    ) -> Result<Option<crate::input::archive::order::Clearing>, i32> {
        self.order
            .as_ref()
            .map(|order| order.begin())
            .transpose()
            .inspect_err(|_| self.changed.set(true))
    }
    /// Keep the exact page that supplied the reviewed IDs. A recopy or edit
    /// can change the material while the sheet is open, even with the same ID.
    /// Verify all rows while holding the same writer lease as the deletion.
    pub(super) fn verify(
        &self,
        db: &Catalog<'_>,
        repo: &andthen_storage::repository::Repository,
    ) -> Result<(), i32> {
        if let Some(kind) = self.category
            && Self::category_ids(db, kind)? != *self.records
        {
            self.changed.set(true);
            return Err(-603);
        }
        if db.removal_stamps(&self.records)? != self.stamps {
            self.changed.set(true);
            return Err(-603);
        }
        let Some(frame) = &self.selected else {
            return Ok(());
        };
        for id in self.records.iter() {
            let card = frame.lookup(Uuid::from_bytes(*id)).ok_or(-2)?;
            if repo.body(&card.id)?.as_ref() != Some(&card.payload.body) {
                self.changed.set(true);
                return Err(-603);
            }
        }
        Ok(())
    }
    fn clear(&self, store: &Live) -> Result<(), i32> {
        let proof = self.proof.as_ref().ok_or(-1)?;
        store.publish_record(false, |repo| {
            repo.clear_history(&proof.0, |db| {
                if db.clipboard_snapshot("", "all", true)? != *proof {
                    self.changed.set(true);
                    return Err(-603);
                }
                Ok(())
            })
        })
    }
}

pub struct Summary {
    pub count: usize,
    pub clear: bool,
    pub title: String,
    pub warning: String,
    pub detail: String,
}
impl Removals {
    pub fn summary(&self, id: Uuid, en: bool) -> Option<Summary> {
        let pending = self.pending.borrow();
        let ticket = pending.as_ref()?;
        if ticket.id != *id.as_bytes() {
            return None;
        }
        let frozen = ticket.frozen.as_ref()?;
        let count = frozen.records.len();
        let clear = ticket.clipboard;
        let title = match (en, clear) {
            (true, true) => format!("Clear all {count} clipboard items?"),
            (true, false) => format!("Delete {count} items?"),
            (false, true) => format!("清空全部 {count} 条剪贴板历史？"),
            (false, false) => format!("删除 {count} 条记录？"),
        };
        let warning = if let Some((rows, _)) = &frozen.proof {
            let favorites = rows.iter().filter(|row| row.favorite).count();
            let pinned = rows.iter().filter(|row| row.pinned).count();
            let events = rows.iter().map(|row| row.observations.len()).sum::<usize>();
            let positions = rows
                .iter()
                .flat_map(|row| &row.observations)
                .map(|event| event.members.len())
                .sum::<usize>();
            if en {
                let counts = crate::input::DeletionReview::english_copy_counts(events, positions);
                format!(
                    "Ignores current filters. Includes {favorites} favorites and {pinned} pinned items. Deletes {counts}."
                )
            } else {
                format!(
                    "不受当前筛选限制，含收藏 {favorites} 条，置顶 {pinned} 条。将移除 {events} 次复制事件中的全部 {positions} 个成员位置。"
                )
            }
        } else {
            String::new()
        };
        let pins = DesktopWorkspace::application()?
            .pins
            .borrow()
            .linked_count(&frozen.members);
        let mut detail = if en {
            format!(
                "{pins} linked pins will be kept. Image originals require separate cleanup in Storage. Files and videos are unaffected."
            )
        } else {
            format!(
                "保留 {pins} 个关联贴窗。图片原件须在存储管理中另行确认清理，原文件与视频不受影响。"
            )
        };
        if frozen.queued.get() {
            detail.push_str(if en {
                "\nThe paste queue contains these items and will pause."
            } else {
                "\n粘贴队列中包含这些记录，届时将暂停。"
            });
        }
        Some(Summary {
            count,
            clear,
            title,
            warning,
            detail,
        })
    }
    pub(crate) fn identity(&self, id: Uuid) -> Option<(usize, bool)> {
        let pending = self.pending.borrow();
        let ticket = pending.as_ref()?;
        (ticket.id == *id.as_bytes()).then_some((ticket.records.len(), ticket.clipboard))
    }
    #[cfg(test)]
    pub(super) fn live_run(
        &self,
        request: Request,
        book: &DraftBook,
        port: &mut Port<'_>,
    ) -> Receipt {
        if request.count != 0
            || (request.scope == -1
                && (!request.explicit_token
                    || !request.presented
                    || request.token != request.visible))
        {
            return Receipt::Stale;
        }
        self.drive(request.scope, request.token, book, port)
    }
    pub(super) fn drive(
        &self,
        scope: i32,
        token: Id,
        book: &DraftBook,
        port: &mut Port<'_>,
    ) -> Receipt {
        use Step::*;
        let Some(app) = DesktopWorkspace::application() else {
            return Receipt::Stale;
        };
        if !std::ptr::eq(app.removals.as_ref(), self) || self.executing.get() {
            return Receipt::Stale;
        }
        let confirm = scope == -1;
        let frozen = if confirm {
            let state = self.pending.borrow();
            let Some(ticket) = state.as_ref() else {
                return Receipt::Stale;
            };
            if token != ticket.id {
                return Receipt::Stale;
            }
            let Some(frozen) = ticket.frozen.clone() else {
                return Receipt::Stale;
            };
            frozen
        } else {
            let Ok(capture) = Frozen::capture(scope, &app) else {
                return Receipt::Failed;
            };
            Rc::new(capture)
        };
        self.active.replace(Some(frozen.clone()));
        let mut bridge = |step, note| match step {
            CollectClipboard | Collect => Reply {
                records: frozen.records.as_ref().clone(),
                ..Default::default()
            },
            Clipboard => Reply {
                failed: app
                    .store()
                    .is_none_or(|store| frozen.clear(&store).is_err()),
                ..Default::default()
            },
            Flush => {
                if let Some(key) = note {
                    app.library
                        .handle_note(Uuid::from_bytes(key), &crate::BrowserEffect::SaveNote);
                }
                Reply {
                    failed: note.is_none(),
                    ..Reply::default()
                }
            }
            PreservePins
                if !crate::pins::registry::managed::preserve(&app.pins, &frozen.members) =>
            {
                // The host only presents the localized write failure.
                port(PreservePins, None);
                Reply {
                    failed: true,
                    ..Default::default()
                }
            }
            PreservePins => Reply::default(),
            Inspector => {
                book.discard_inspectors(&frozen.members);
                Reply::default()
            }
            Summary => {
                let result = port(step, note);
                frozen.queued.set(result.flag);
                result
            }
            Running => Reply {
                flag: frozen.proof.is_none()
                    && frozen
                        .records
                        .iter()
                        .any(|id| app.conversations.running(Uuid::from_bytes(*id))),
                ..Default::default()
            },
            Ai => Reply::default(), // Navigation retired the live jobs before callbacks.
            Navigation => {
                #[cfg(test)]
                frozen.committed.set(true);
                crate::pins::registry::managed::unlink(&app.pins, &frozen.members);
                // Invalidate mounted conversations before re-entrant UI
                // notifications can submit another turn to the removed id.
                if frozen.proof.is_none()
                    && let Some(directory) = DesktopWorkspace::conversations()
                {
                    for id in frozen.records.iter() {
                        directory.removed(Uuid::from_bytes(*id));
                    }
                }
                port(step, note)
            }
            _ => port(step, note),
        };
        let result = if confirm {
            self.confirm(book, &frozen.records, Some(token), Some(token), &mut bridge)
        } else {
            let scope = match scope {
                0 => Scope::Selection,
                2 => Scope::Clipboard,
                _ => Scope::Category,
            };
            self.prepare(scope, &frozen.records, &mut bridge)
        };
        self.active.take();
        result
    }
}

#[cfg(test)]
pub(crate) fn committed_ids() -> Option<Rc<Vec<Id>>> {
    let app = DesktopWorkspace::application()?;
    let active = app.removals.active.borrow();
    let frozen = active.as_ref()?;
    frozen.committed.get().then(|| frozen.records.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::archive::Content;
    #[test]
    fn running_chat_blocks_commit_and_removed_chat_rejects_late_wakes() {
        crate::ai::runner::mounted_conversation(|runner, id| {
            let app = DesktopWorkspace::application().unwrap();
            let book = DraftBook::default();
            let token = Uuid::new_v4().into_bytes();
            let step = |scope| {
                app.removals.live_run(
                    Request {
                        scope,
                        token,
                        presented: scope == -1,
                        visible: token,
                        explicit_token: scope == -1,
                        count: 0,
                        records: std::ptr::null(),
                    },
                    &book,
                    &mut |step, _| {
                        if step == Step::Navigation {
                            assert!(runner.borrow().is_removed());
                        }
                        Reply {
                            token,
                            ..Default::default()
                        }
                    },
                )
            };
            assert_eq!(step(5), Receipt::Prepared);
            assert!(
                runner
                    .borrow_mut()
                    .command("chat.send", "后续问题", || panic!())
            );
            assert_eq!(step(-1), Receipt::Busy);
            assert!(runner.borrow_mut().command("chat.stop", "", || panic!()));
            assert_eq!(step(5), Receipt::Prepared);
            let pending = crate::ai::directory::ArchiveRead::start(id, false)
                .unwrap()
                .load();
            assert_eq!(step(-1), Receipt::Committed);
            assert!(!pending.install(8, |_| panic!("retired reads cannot format or publish")));
            assert!(runner.borrow().is_removed());
            runner.borrow_mut().wake();
            assert!(
                !runner
                    .borrow_mut()
                    .command("chat.send", "迟到", || panic!())
            );
            assert!(
                !crate::ai::directory::ArchiveRead::start(id, false)
                    .unwrap()
                    .load()
                    .install(8, |_| String::new())
            );
        });
    }

    #[test]
    fn a_review_rechecks_membership_metadata_and_even_equal_time_clipboard_events() {
        let root = std::env::temp_dir().join(format!("andthen-review-{}", Uuid::new_v4()));
        {
            let store = Live::open(&root, false, 1 << 30).unwrap();
            let _runtime = DesktopWorkspace::isolated(store.clone());
            let app = DesktopWorkspace::application().unwrap();
            let book = DraftBook::default();
            let prepare = |scope, token| Request {
                scope,
                token,
                presented: scope == -1,
                visible: token,
                explicit_token: scope == -1,
                count: 0,
                records: std::ptr::null(),
            };
            let id = Uuid::new_v4().into_bytes();
            let run = |scope| {
                app.removals
                    .live_run(prepare(scope, id), &book, &mut |step, _| {
                        assert!(!matches!(
                            step,
                            Step::Records
                                | Step::Clipboard
                                | Step::Collect
                                | Step::CollectClipboard
                        ));
                        if step == Step::Navigation {
                            assert_eq!(committed_ids().unwrap().len(), 1);
                        }
                        Reply {
                            token: id,
                            ..Default::default()
                        }
                    })
            };
            crate::notes::save_note(&store, "已确认").unwrap();
            assert_eq!(run(3), Receipt::Prepared);
            crate::notes::save_note(&store, "确认后新建").unwrap();
            assert_eq!(run(-1), Receipt::Failed);
            assert!(committed_ids().is_none());
            let notes = Frozen::capture(3, &app).unwrap();
            assert_eq!(notes.records.len(), 2);
            assert_eq!(run(-1), Receipt::Stale);
            let note = Uuid::from_bytes(notes.records[0])
                .to_string()
                .to_ascii_uppercase();
            assert_eq!(run(3), Receipt::Prepared);
            for _ in 0..2 {
                assert!(store.write(|db| db.toggle_pinned(&note, 1.)).unwrap());
            }
            assert_eq!(run(-1), Receipt::Failed);
            assert_eq!(run(3), Receipt::Prepared);
            store
                .write(|db| {
                    db.edit_metadata(&note, |old| {
                        let mut body: serde_json::Value = serde_json::from_slice(old).unwrap();
                        body["favorite"] = true.into();
                        Ok(serde_json::to_vec(&body).unwrap())
                    })
                })
                .unwrap();
            assert_eq!(run(-1), Receipt::Failed);
            assert_eq!(run(3), Receipt::Prepared);
            store
                .publish_record(false, |repo| repo.remove(&[note]))
                .unwrap();
            crate::notes::save_note(&store, "同数量替换").unwrap();
            assert_eq!(run(-1), Receipt::Failed);
            assert_eq!(Frozen::capture(3, &app).unwrap().records.len(), 2);
            let copy = || {
                Content {
                    text: "相同正文",
                    ..Default::default()
                }
                .save(&store, crate::library::new_record_id(), 101.)
                .unwrap()
            };
            let first = copy();
            assert_eq!(run(2), Receipt::Prepared);
            assert_eq!(copy(), first);
            assert_eq!(run(-1), Receipt::Failed);
            assert_eq!(Frozen::capture(2, &app).unwrap().records.len(), 1);
            assert_eq!(run(2), Receipt::Prepared);
            assert_eq!(run(-1), Receipt::Committed);
            assert!(Frozen::capture(2, &app).unwrap().records.is_empty());
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
