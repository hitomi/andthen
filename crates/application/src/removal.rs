//! One library owns one active confirmation. The sheet projects its immutable
//! IDs. Rust owns the matching database snapshot for a checked
//! clipboard clear. No state borrow crosses an observer or storage callback.
use andthen_core::browse::{
    drafts::DraftBook,
    workflow::{Removal, deletion},
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    sync::{Arc, Weak},
};

use andthen_storage::live::Live;

mod desktop;
pub(crate) mod live;
pub use desktop::{Applied, Decision, Issue, Removed};
mod review;
pub use review::Review;

pub type Id = [u8; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Selection,
    Category,
    Clipboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Step {
    Collect,
    CollectClipboard,
    Summary,
    Present,
    PresentQueue,
    Running,
    Close,
    Flush,
    Blocked,
    PreservePins,
    Records,
    Clipboard,
    Navigation,
    Inspector,
    Ai,
    Reload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Receipt {
    Stale,
    Empty,
    Prepared,
    Busy,
    Failed,
    Committed,
}

#[derive(Default)]
pub struct Reply {
    pub records: Vec<Id>,
    pub token: Id,
    pub flag: bool,
    pub failed: bool,
}

type Port<'a> = dyn FnMut(Step, Option<Id>) -> Reply + 'a;

struct Ticket {
    frozen: Option<std::rc::Rc<live::Frozen>>,
    id: Id,
    records: Vec<Id>,
    clipboard: bool,
}

#[derive(Default)]
pub struct Removals {
    active: RefCell<Option<std::rc::Rc<live::Frozen>>>,
    pending: RefCell<Option<Ticket>>,
    executing: Cell<bool>,
    owner: OnceCell<Weak<Live>>,
    workspace: OnceCell<std::rc::Weak<crate::workspace::tasks::Tasks>>,
}

// Most requests have no edited notes. Index only the current draft book,
// never the entire clipboard history. Repeated records cannot flush twice.
fn affected(book: &DraftBook, records: &[Id]) -> Option<Vec<(Id, bool)>> {
    let mut dirty: HashMap<Id, bool> = book
        .pending_deletion()?
        .into_iter()
        .map(|(id, failed)| (id.into_bytes(), failed))
        .collect();
    if dirty.is_empty() {
        return Some(vec![]);
    }
    Some(
        records
            .iter()
            .filter_map(|id| dirty.remove(id).map(|failed| (*id, failed)))
            .collect(),
    )
}

impl Removals {
    pub(crate) fn pending_review(&self) -> Option<uuid::Uuid> {
        Some(uuid::Uuid::from_bytes(self.pending.borrow().as_ref()?.id))
    }

    pub(crate) fn attach(
        &self,
        store: &Arc<Live>,
        workspace: &std::rc::Rc<crate::workspace::tasks::Tasks>,
    ) {
        self.bind(store);
        self.workspace
            .set(std::rc::Rc::downgrade(workspace))
            .expect("single removal owner");
    }

    pub(crate) fn bind(&self, store: &Arc<Live>) {
        self.owner
            .set(Arc::downgrade(store))
            .expect("one catalog per removal session");
    }

    pub fn cancel(&self, id: Id) {
        let mut pending = self.pending.borrow_mut();
        if pending.as_ref().is_some_and(|p| p.id == id) {
            pending.take();
        }
    }

    fn exclusive(&self, perform: impl FnOnce() -> Receipt) -> Receipt {
        if self.executing.replace(true) {
            return Receipt::Stale;
        }
        let result = perform();
        self.executing.set(false);
        result
    }

    pub fn prepare(&self, scope: Scope, selection: &[Id], port: &mut Port<'_>) -> Receipt {
        use Step::*;
        self.exclusive(|| {
            let records = if scope == Scope::Selection {
                selection.to_vec()
            } else {
                let reply = port(
                    if scope == Scope::Clipboard {
                        CollectClipboard
                    } else {
                        Collect
                    },
                    None,
                );
                if reply.failed {
                    return Receipt::Failed;
                }
                reply.records
            };
            if records.is_empty() {
                return Receipt::Empty;
            }
            let summary = port(Summary, None);
            if summary.failed {
                return Receipt::Failed;
            }
            let sheet = port(if summary.flag { PresentQueue } else { Present }, None);
            if sheet.failed {
                return Receipt::Failed;
            }
            self.pending.replace(Some(Ticket {
                frozen: self.active.borrow().clone(),
                id: sheet.token,
                records,
                clipboard: scope == Scope::Clipboard,
            }));
            Receipt::Prepared
        })
    }

    pub fn confirm(
        &self,
        book: &DraftBook,
        records: &[Id],
        token: Option<Id>,
        visible: Option<Id>,
        port: &mut Port<'_>,
    ) -> Receipt {
        use Step::*;
        self.exclusive(|| {
            // A live catalog can only be changed through an explicit, frozen review.
            if self.owner.get().is_some() && (token.is_none() || token != visible) {
                return Receipt::Stale;
            }
            let running = port(Running, None);
            if running.failed {
                return Receipt::Failed;
            }
            let choice = {
                let state = self.pending.borrow();
                let ticket = state.as_ref();
                if ticket.map(|p| p.id) != visible {
                    return Receipt::Stale;
                }
                deletion(
                    records,
                    ticket.map(|p| p.records.as_slice()),
                    token.map(|id| Some(id) == visible),
                    running.flag,
                    ticket.is_some_and(|p| p.clipboard),
                )
            };
            if choice == Removal::Stale {
                return Receipt::Stale;
            }
            // Consume before publishing dismissal: stale confirmations,
            // including callbacks raised by dismissal itself, cannot replay.
            self.pending.take();
            if port(Close, None).failed {
                return Receipt::Failed;
            }
            if choice == Removal::Busy {
                return Receipt::Busy;
            }

            let Some(dirty) = affected(book, records) else {
                return Receipt::Failed;
            };
            for (id, failed) in dirty {
                if failed {
                    port(Blocked, Some(id));
                    return Receipt::Failed;
                }
                if port(Flush, Some(id)).failed {
                    return Receipt::Failed;
                }
                if book.note(uuid::Uuid::from_bytes(id)).is_some() {
                    port(Blocked, Some(id));
                    return Receipt::Failed;
                }
            }
            if port(PreservePins, None).failed {
                return Receipt::Failed;
            }
            // A nested editor callback may have created a draft since the
            // first pass. Never flush or discard that new text implicitly.
            let Some(after) = affected(book, records) else {
                return Receipt::Failed;
            };
            if let Some((id, _)) = after.first() {
                port(Blocked, Some(*id));
                return Receipt::Failed;
            }
            // Pin persistence and note flushes may synchronously notify other
            // observers. Do not delete an answer that just began streaming.
            let running = port(Running, None);
            if running.failed {
                return Receipt::Failed;
            }
            if running.flag {
                return Receipt::Busy;
            }
            let _clearing = if let Some(review) = self.active.borrow().as_ref() {
                match review.begin_removal() {
                    Ok(guard) => guard,
                    // The ticket is current, but a new copy invalidated its proof.
                    // Surface the changed history just like a failed transaction check.
                    Err(_) => return Receipt::Failed,
                }
            } else {
                None
            };
            // Invalidate all aliases between final confirmation and the
            // transaction outcome, including the clipboard clear route.
            let _deletion = if let Some(owner) = self.workspace.get() {
                let Some(owner) = owner.upgrade() else {
                    return Receipt::Stale;
                };
                let ids = records
                    .iter()
                    .copied()
                    .map(uuid::Uuid::from_bytes)
                    .collect::<Vec<_>>();
                match owner.before_delete(&ids) {
                    Ok(guard) => Some(guard),
                    Err(_) => return Receipt::Failed,
                }
            } else {
                None
            };
            if choice == Removal::Clipboard {
                if port(Clipboard, None).failed {
                    return Receipt::Failed;
                }
            } else if let Some(owner) = self.owner.get() {
                let Some(store) = owner.upgrade() else {
                    return Receipt::Stale;
                };
                let keys: Vec<_> = records
                    .iter()
                    .map(|id| uuid::Uuid::from_bytes(*id).to_string().to_uppercase())
                    .collect();
                let frozen = self.active.borrow().clone();
                if store
                    .publish_record(false, |repo| {
                        repo.remove_checked(&keys, |db| {
                            if let Some(review) = frozen {
                                review.verify(&db, repo)?;
                            }
                            Ok(())
                        })
                    })
                    .is_err()
                {
                    return Receipt::Failed;
                }
            } else if port(Records, None).failed {
                return Receipt::Failed;
            }

            drop(_clearing);
            drop(_deletion);
            // A projection error after commit must never turn a successful
            // store write into a retry, or skip invalidating old AI actions.
            for receipt in [Navigation, Inspector, Ai, Reload] {
                port(receipt, None);
            }
            Receipt::Committed
        })
    }
}

#[cfg(test)]
#[repr(C)]
pub struct Request {
    records: *const Id,
    count: usize,
    token: Id,
    visible: Id,
    scope: i32,
    explicit_token: bool,
    presented: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use Step::*;
    use andthen_core::browse::drafts::NoteResult;
    use uuid::Uuid;
    const A: Id = [1; 16];
    const B: Id = [2; 16];
    const SHEET: Id = [3; 16];

    fn open(tasks: &Removals, scope: Scope) {
        let mut steps = vec![];
        let result = tasks.prepare(scope, &[A, B], &mut |step, _| {
            steps.push(step);
            Reply {
                records: vec![A, B],
                flag: true,
                token: SHEET,
                failed: false,
            }
        });
        assert_eq!(result, Receipt::Prepared);
        let mut expected = match scope {
            Scope::Selection => vec![],
            Scope::Category => vec![Collect],
            Scope::Clipboard => vec![CollectClipboard],
        };
        expected.extend([Summary, PresentQueue]);
        assert_eq!(steps, expected);
    }

    #[test]
    fn live_deletion_needs_a_review_and_never_delegates_the_write() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let store = Live::open(&root, false, 1 << 30).unwrap();
        let app = crate::workspace::Application::new(store.clone());
        let id = crate::library::new_record_id();
        let rows = [Uuid::parse_str(&id).unwrap().into_bytes()];
        crate::library::Mutation::CreateNote { id: id.clone() }
            .publish(&store)
            .unwrap();
        let exists = || store.repository(|repo| repo.body(&id)).unwrap().is_some();
        let book = DraftBook::default();
        let mut port = |step: Step, _: Option<Id>| {
            assert_ne!(step, Records);
            Reply {
                token: SHEET,
                ..Reply::default()
            }
        };
        let confirm = |token| {
            app.removals
                .confirm(&book, &rows, token, token, &mut |step, _| {
                    assert_ne!(step, Records);
                    Reply::default()
                })
        };
        assert_eq!(confirm(None), Receipt::Stale);
        assert!(exists());
        assert_eq!(
            app.removals.prepare(Scope::Selection, &rows, &mut port),
            Receipt::Prepared
        );
        let review = app
            .removals
            .review(&Uuid::from_bytes(SHEET).to_string(), store.clone())
            .unwrap();
        assert_eq!(review.labels(0, 1, false).unwrap()[0].0, id);
        assert!(review.impact(true).is_ok());
        assert_eq!(confirm(Some(SHEET)), Receipt::Committed);
        assert!(!exists());
        assert_eq!(confirm(Some(SHEET)), Receipt::Stale);
        drop(review);
        drop(app);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_token_and_reordered_ids_cannot_consume_or_downgrade_a_clipboard_clear() {
        let tasks = Removals::default();
        let book = DraftBook::default();
        open(&tasks, Scope::Clipboard);
        for (rows, token) in [(&[B, A][..], SHEET), (&[A, B], A), (&[A], SHEET)] {
            assert_eq!(
                tasks.confirm(&book, rows, Some(token), Some(SHEET), &mut |step, _| {
                    assert_eq!(step, Running);
                    Reply::default()
                }),
                Receipt::Stale
            );
        }
        let mut steps = vec![];
        let result = tasks.confirm(&book, &[A, B], Some(SHEET), Some(SHEET), &mut |step, _| {
            steps.push(step);
            if step == Close {
                tasks.cancel(SHEET);
                assert_eq!(
                    tasks.confirm(&book, &[A, B], None, None, &mut |_, _| panic!()),
                    Receipt::Stale
                );
            }
            Reply::default()
        });
        assert_eq!(result, Receipt::Committed);
        assert_eq!(
            steps,
            [
                Running,
                Close,
                PreservePins,
                Running,
                Clipboard,
                Navigation,
                Inspector,
                Ai,
                Reload
            ]
        );
        assert_eq!(
            tasks.confirm(&book, &[A, B], Some(SHEET), None, &mut |_, _| {
                Reply::default()
            }),
            Receipt::Stale
        );
    }

    #[test]
    fn cancellation_and_empty_category_do_not_authorize_a_stale_confirmation() {
        let tasks = Removals::default();
        let book = DraftBook::default();
        open(&tasks, Scope::Category);
        tasks.cancel(SHEET);
        assert_eq!(
            tasks.prepare(Scope::Category, &[], &mut |step, _| {
                assert_eq!(step, Collect);
                Reply::default()
            }),
            Receipt::Empty
        );
        assert_eq!(
            tasks.confirm(&book, &[A, B], Some(SHEET), None, &mut |_, _| {
                Reply::default()
            }),
            Receipt::Stale
        );
    }

    #[test]
    fn failed_pin_flush_or_changed_clipboard_stops_before_any_completion() {
        for fail in [PreservePins, Clipboard] {
            let tasks = Removals::default();
            open(&tasks, Scope::Clipboard);
            let mut last = None;
            let result = tasks.confirm(
                &DraftBook::default(),
                &[A, B],
                None,
                Some(SHEET),
                &mut |step, _| {
                    last = Some(step);
                    Reply {
                        failed: step == fail,
                        ..Default::default()
                    }
                },
            );
            assert_eq!(result, Receipt::Failed);
            assert_eq!(last, Some(fail));
        }
    }

    #[test]
    fn active_ai_turn_blocks_deletion_even_if_it_started_during_pin_persistence() {
        for busy_at in [1, 2] {
            let tasks = Removals::default();
            open(&tasks, Scope::Selection);
            let mut n = 0;
            let result = tasks.confirm(
                &DraftBook::default(),
                &[A, B],
                None,
                Some(SHEET),
                &mut |step, _| {
                    match step {
                        Running => n += 1,
                        Close | PreservePins => (),
                        _ => panic!("destructive effect"),
                    }
                    Reply {
                        flag: n == busy_at,
                        ..Default::default()
                    }
                },
            );
            assert_eq!(result, Receipt::Busy);
        }
    }

    #[test]
    fn selected_notes_must_reach_durable_state_and_other_drafts_are_not_touched() {
        for save in [true, false] {
            let tasks = Removals::default();
            let book = DraftBook::default();
            let first = Uuid::from_bytes(A);
            let other = Uuid::from_bytes(B);
            book.edit(first, 1, "before", "after", true).unwrap();
            book.edit(other, 1, "before", "other", true).unwrap();
            let mut committed = false;
            let result = tasks.confirm(&book, &[A], None, None, &mut |step, note| {
                if step == Flush {
                    assert_eq!(note, Some(A));
                    let revision = book.reserve(first).unwrap().revision;
                    let baseline = if save { "before" } else { "elsewhere" };
                    let result =
                        crate::notes::write(&book, first, revision, 1, baseline, "after", |_| true);
                    assert!(matches!(
                        (save, result),
                        (true, crate::notes::Write::Written)
                            | (false, crate::notes::Write::Conflict)
                    ));
                    book.finish(
                        first,
                        revision,
                        if save {
                            NoteResult::Saved
                        } else {
                            NoteResult::Failed("conflict")
                        },
                    );
                }
                if step == Records {
                    committed = true;
                }
                Reply::default()
            });
            assert_eq!(
                result,
                if save {
                    Receipt::Committed
                } else {
                    Receipt::Failed
                }
            );
            assert_eq!(committed, save);
            assert_eq!(&*book.note(other).unwrap().text, "other");
            assert_eq!(book.note(first).is_none(), save);
        }
    }

    #[test]
    fn reentrant_edit_blocks_commit_but_post_commit_ui_failure_does_not_skip_receipts() {
        let tasks = Removals::default();
        let book = DraftBook::default();
        let mut last = None;
        let result = tasks.confirm(&book, &[A], None, None, &mut |step, _| {
            last = Some(step);
            if step == PreservePins {
                book.edit(Uuid::from_bytes(A), 1, "before", "newer", true)
                    .unwrap();
            }
            Reply::default()
        });
        assert_eq!((result, last), (Receipt::Failed, Some(Blocked)));
        let result = tasks.confirm(&book, &[B], None, None, &mut |step, _| {
            last = Some(step);
            Reply {
                failed: step == Navigation,
                ..Default::default()
            }
        });
        assert_eq!((result, last), (Receipt::Committed, Some(Reload)));
    }
}
