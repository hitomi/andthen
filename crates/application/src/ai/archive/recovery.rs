//! An interrupted call is local history. Recovery can publish a verified
//! checkpoint, but has no credential, network, or request preparation path.
use super::*;
use crate::{
    ai::service::Book,
    workspace::{DesktopWorkspace, jobs},
};
use andthen_storage::live::Live;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    AwaitingAuthorization,
    Failed(i32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interruption {
    pub conversation: Uuid,
    pub turn: Uuid,
    pub reason: Reason,
    generation: Uuid,
}
#[derive(Default)]
pub(in crate::ai) struct Recovery {
    scan_failed: bool,
    items: Vec<Interruption>,
}

fn settle(
    db: &Catalog<'_>,
    conversation: Uuid,
    turn: Uuid,
    english: bool,
    grant: bool,
) -> Result<Option<Reason>, i32> {
    match db.turn_recovery(turn)? {
        TurnRecovery::Finished | TurnRecovery::Deleted | TurnRecovery::Snapshot => return Ok(None),
        TurnRecovery::AwaitingAuthorization if !grant => {
            return Ok(Some(Reason::AwaitingAuthorization));
        }
        TurnRecovery::AwaitingAuthorization | TurnRecovery::Resume => {}
    }
    let id = conversation.to_string().to_ascii_uppercase();
    let mut record = None;
    db.browse(std::slice::from_ref(&id), false, |_, row| {
        let journal = row
            .metadata
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .and_then(|text| Journal::parse(text, english))
            .ok_or(DAMAGED)?;
        if journal.id != id
            || journal.turns.last().is_none_or(|last| {
                last.status != Status::Running || Uuid::parse_str(&last.id) != Ok(turn)
            })
            || journal
                .turns
                .iter()
                .rev()
                .skip(1)
                .any(|row| row.status == Status::Running)
            || !journal.confirmed(db)?
        {
            return Err(DAMAGED);
        }
        record = Some(journal);
        Ok(())
    })?;
    let mut journal = record.ok_or(DAMAGED)?;
    if !journal.repair() {
        return Err(DAMAGED);
    }
    if grant {
        db.authorize_turn(turn)?;
    }
    journal.save(db, false)?;
    Ok(None)
}

pub(crate) fn recover_workspace(store: &Live, english: bool) -> Result<Vec<Interruption>, i32> {
    let turns = store.repository(|repo| repo.catalog().unfinished_chats())?;
    let mut items = Vec::new();
    for (conversation, turn) in turns {
        let result = store.write(|db| {
            store.check()?;
            match db.turn_recovery(turn)? {
                TurnRecovery::Resume => {
                    db.chat_transaction(|| settle(&db, conversation, turn, english, false))
                }
                TurnRecovery::AwaitingAuthorization => Ok(Some(Reason::AwaitingAuthorization)),
                TurnRecovery::Snapshot | TurnRecovery::Finished | TurnRecovery::Deleted => Ok(None),
            }
        });
        if let Some(reason) = result.unwrap_or_else(|code| Some(Reason::Failed(code))) {
            items.push(Interruption {
                conversation,
                turn,
                reason,
                generation: store.generation(),
            });
        }
    }
    Ok(items)
}

impl Book {
    pub(crate) fn install_recovery(&self, result: Result<Vec<Interruption>, i32>) {
        let report = match result {
            Ok(items) => Recovery {
                items,
                scan_failed: false,
            },
            Err(_) => Recovery {
                scan_failed: true,
                ..Default::default()
            },
        };
        self.recovery.replace(report);
    }

    pub fn recovery_failed(&self) -> bool {
        let report = self.recovery.borrow();
        report.scan_failed
            || report
                .items
                .iter()
                .any(|item| matches!(item.reason, Reason::Failed(_)))
    }

    pub fn interruptions(&self) -> Vec<Interruption> {
        self.recovery.borrow().items.clone()
    }

    pub(in crate::ai) fn settled(&self, conversation: Uuid) {
        self.recovery
            .borrow_mut()
            .items
            .retain(|row| row.conversation != conversation);
    }

    /// Only an explicit per-turn authorization can advance a retired grant.
    /// No operation on a copied library can inherit the original ticket.
    pub async fn retry_interruption(&self, item: Interruption, english: bool) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        let Some(store) = app.store() else {
            return false;
        };
        let Some(runtime) = jobs::runtime() else {
            return false;
        };
        if app.tasks.check_open().is_err()
            || store.generation() != item.generation
            || !Book::desktop().is_some_and(|book| std::ptr::eq(self, book.as_ref()))
            || !self.recovery.borrow().items.contains(&item)
            || app.conversations.settling.get().is_some()
            || app
                .conversations
                .get(TurnId {
                    bytes: item.conversation.into_bytes(),
                })
                .is_some()
        {
            return false;
        }
        struct InFlight<'a>(&'a std::cell::Cell<Option<Uuid>>);
        impl Drop for InFlight<'_> {
            fn drop(&mut self) {
                self.0.set(None)
            }
        }
        app.conversations.settling.set(Some(item.conversation));
        let _guard = InFlight(&app.conversations.settling);
        app.conversations.invalidate_read(item.conversation);
        let access = app.tasks.history_access();
        let result = runtime
            .spawn_blocking(move || {
                store.publish_record(false, |repo| {
                    let db = repo.catalog();
                    db.chat_transaction(|| {
                        if !access.valid() {
                            return Err(DAMAGED);
                        }
                        settle(
                            &db,
                            item.conversation,
                            item.turn,
                            english,
                            item.reason == Reason::AwaitingAuthorization,
                        )
                    })
                })
            })
            .await;
        if !Book::desktop().is_some_and(|book| std::ptr::eq(self, book.as_ref())) {
            return false;
        }
        let Ok(result) = result else { return false };
        let Some(reason) = result.unwrap_or_else(|code| Some(Reason::Failed(code))) else {
            app.conversations.invalidate_read(item.conversation);
            self.settled(item.conversation);
            return true;
        };
        if let Some(row) = self
            .recovery
            .borrow_mut()
            .items
            .iter_mut()
            .find(|row| **row == item)
        {
            row.reason = reason;
        }
        false
    }
}
