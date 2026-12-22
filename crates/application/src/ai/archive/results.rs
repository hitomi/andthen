use super::*;
use andthen_core::{
    content::{ContentRef, Origin, Retention, Revision, Role, Selection},
    search::fields,
};
use andthen_storage::{
    VOLUME_STALE,
    content::{Output, Publication, Query},
    live::Live,
};

struct Root(std::path::PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn key(id: Uuid) -> String {
    id.to_string().to_ascii_uppercase()
}
fn call(chat: Uuid, turn: Uuid, question: &str) -> Journal {
    let encoded=json!({"id":key(chat),"origin":"test","template":{"id":FREE,"name":"ask","body":"{{input}}"},
        "turns":[{"id":key(turn),"created":3.5,"target":{"service":"local","model":{"name":"sample"}},
            "prompt":{"before":question,"after":"","images":[]},"status":"生成中","answer":"partial",
            "context":[],"sources":[]}]}).to_string();
    Journal::parse(&encoded, false).unwrap()
}
fn save(live: &Live, journal: &Journal, create: bool) -> Result<(), i32> {
    live.publish_record(false, |repo| {
        let db = repo.catalog();
        db.chat_transaction(|| journal.save(&db, create))
    })
}
fn q(text: &str) -> Query<'_> {
    Query {
        text,
        ..Default::default()
    }
}

#[test]
fn answer_hits_survive_restart_bind_the_used_range_and_never_revive_a_deleted_chat() {
    let root = Root(std::env::temp_dir().join(format!("AndThen-turns-{}", Uuid::new_v4())));
    let store = Live::open(&root.0, false, 4096).unwrap();
    let note = Uuid::new_v4();
    let source = ContentRef::new(note, 1).unwrap();
    store
        .write(|db| db.create_note(&key(note), 1., "unused:片段"))
        .unwrap();
    let chat = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let mut journal = call(chat, first, "question-one");
    let selected = Revision::note(source, Origin::Authored, "unused:片段", source)
        .select()
        .fragment(7..13)
        .unwrap();
    Arc::make_mut(&mut journal.turns[0]).positions = vec![0];
    Arc::make_mut(&mut journal.turns[0]).inputs = Some(Selection::new(vec![selected]).unwrap());
    save(&store, &journal, true).unwrap();
    assert_eq!(journal.reconcile(&store, Err(VOLUME_STALE)), Ok(true));
    let pending = journal.clone();
    store
        .read(|db, _| {
            assert_eq!(db.current(first)?, None);
            assert_eq!(db.search_content(&q("partial"), 10, 0)?.total, 0);
            Ok(())
        })
        .unwrap();
    assert!(journal.update(
        TurnId {
            bytes: *first.as_bytes()
        },
        Status::Complete,
        "answer-Ａ\0!",
        None
    ));
    save(&store, &journal, false).unwrap();
    save(&store, &journal, false).unwrap();
    assert_eq!(journal.reconcile(&store, Err(VOLUME_STALE)), Ok(true));
    assert_eq!(pending.reconcile(&store, Err(VOLUME_STALE)), Ok(false));
    assert_eq!(save(&store, &pending, false), Err(VOLUME_STALE));
    let mut next = call(chat, second, "question-two").turns.pop().unwrap();
    Arc::make_mut(&mut next).context.push(key(first));
    journal.turns.push(next);
    save(&store, &journal, false).unwrap();
    assert!(journal.update(
        TurnId {
            bytes: *second.as_bytes()
        },
        Status::Complete,
        "second-response",
        None
    ));
    save(&store, &journal, false).unwrap();
    drop(store);
    let store = Live::open(&root.0, true, 4096).unwrap();
    let a = ContentRef::new(first, 1).unwrap();
    let b = ContentRef::new(second, 1).unwrap();
    store
        .read(|db, _| {
            let page = db.search_content(&q("answer-a\0"), 10, 0)?;
            assert_eq!(page.total, 1);
            assert_eq!(page.hits[0].reference().unwrap(), a);
            assert_eq!(page.hits[0].turn, Some(first));
            assert_eq!(page.hits[0].field.as_deref(), Some("answer"));
            assert_eq!(
                db.read_revision(a)?.unwrap().text.as_deref(),
                Some("answer-Ａ\0!")
            );
            let result = db.search_content(&q("question-two"), 10, 0)?;
            assert_eq!(result.hits[0].turn, Some(second));
            assert_eq!(result.hits[0].field.as_deref(), Some("prompt"));
            assert_eq!(
                db.search_content(&q("question-one\nanswer"), 10, 0)?.total,
                0
            );
            assert_eq!(db.inputs(a)?, [source]);
            assert_eq!(db.input_details(a)?[0].range, Some(7..13));
            assert_eq!(db.inputs(b)?, [a]);
            assert_eq!(db.input_details(b)?[0].role, Role::Context);
            assert_eq!(db.conversation_for(b)?, Some(chat));
            db.rebuild_search(fields)?;
            assert_eq!(db.search_content(&q("answer-a\0"), 10, 0)?, page);
            Ok(())
        })
        .unwrap();
    let selected = Selection::one(Revision::text(
        b,
        Origin::Operation,
        Retention::Library,
        "second-response",
    ));
    let independent = store
        .publish_content(
            &Publication {
                key: Uuid::new_v4(),
                execution: Uuid::new_v4(),
                operation: "builtin.saveNote",
                frame_seconds: None,
                definition: 1,
                grant: andthen_core::content::access::Access::publish(
                    &selected,
                    andthen_core::content::access::Purpose::SaveNote,
                )
                .unwrap(),
                outputs: &[Output::Note {
                    id: Uuid::new_v4(),
                    text: "second-response",
                }],
                time: 12.,
            },
            || false,
        )
        .unwrap()
        .outputs()[0];
    assert!(
        store
            .publish_record(false, |repo| repo.remove(&[key(first)]))
            .is_err()
    );
    store
        .publish_record(false, |repo| repo.remove(&[key(chat)]))
        .unwrap();
    assert!(save(&store, &journal, false).is_err());
    store
        .read(|db, _| {
            assert_eq!(db.current(first)?, None);
            assert_eq!(db.current(second)?, None);
            assert_eq!(db.search_content(&q("answer-a"), 10, 0)?.total, 0);
            assert!(db.inputs(independent)?.is_empty());
            assert_eq!(
                db.read_revision(independent)?.unwrap().text.as_deref(),
                Some("second-response")
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn private_input_is_neither_serialized_nor_linked_when_a_partial_answer_is_recovered() {
    let root = Root(std::env::temp_dir().join(format!("AndThen-private-turn-{}", Uuid::new_v4())));
    let live = Live::open(&root.0, false, 4096).unwrap();
    let id = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let temporary = ContentRef::new(Uuid::new_v4(), 1).unwrap();
    let mut journal = call(id, turn, "approved prompt");
    Arc::make_mut(&mut journal.turns[0]).positions = vec![0];
    Arc::make_mut(&mut journal.turns[0]).inputs = Some(Selection::one(Revision::text(
        temporary,
        Origin::Selection,
        Retention::Session,
        "private outside request",
    )));
    save(&live, &journal, true).unwrap();
    drop(live);
    let live = Live::open(&root.0, true, 4096).unwrap();
    recover_workspace(&live, false).unwrap();
    recover_workspace(&live, false).unwrap();
    live.read(|db, _| {
        let page = db.search_content(&q("partial"), 5, 0)?;
        assert_eq!(page.total, 1);
        assert_eq!(page.hits[0].turn, Some(turn));
        assert!(db.inputs(page.hits[0].reference().unwrap())?.is_empty());
        db.browse(&[key(id)], false, |_, record| {
            let text = std::str::from_utf8(record.metadata.unwrap()).unwrap();
            assert!(!text.contains("private outside request"));
            assert!(!text.to_ascii_uppercase().contains(&key(temporary.id())));
            Ok(())
        })
    })
    .unwrap();
}

#[test]
fn revoked_checkpoint_requires_an_explicit_grant_and_the_restored_copy_stays_read_only() {
    use andthen_storage::{
        archive::Snapshot,
        content::{CommitFact, TurnRecovery},
    };
    let root = Root(std::env::temp_dir().join(format!("turn-grants-{}", Uuid::new_v4())));
    let path = root.0.join("source");
    std::fs::create_dir_all(&root.0).unwrap();
    let store = Live::open(&path, false, 4096).unwrap();
    let chat = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let journal = call(chat, turn, "before-backup");
    save(&store, &journal, true).unwrap();
    let id = store
        .read(|db, _| db.finalization_key(turn))
        .unwrap()
        .unwrap();
    let backup = root.0.join("snapshot");
    store.backup(&backup, false).unwrap();
    let restored = root.0.join("restored");
    Snapshot::inspect(&backup.join("AndThen.sqlite"))
        .unwrap()
        .restore(&restored)
        .unwrap();
    store.revoke_writes().unwrap();
    drop(store);
    for state in [TurnRecovery::AwaitingAuthorization, TurnRecovery::Snapshot] {
        let copy = state == TurnRecovery::Snapshot;
        for _ in 0..2 {
            let store = Live::open(if copy { &restored } else { &path }, true, 4096).unwrap();
            recover_workspace(&store, false).unwrap();
            let session = Session::new(TurnId {
                bytes: chat.into_bytes(),
            });
            assert!(session.reopen(&store, false, |_| String::new()));
            assert_eq!(session.recovery(), Some(state));
            assert!(session.running.borrow().is_none());
            assert!(!session.transcript.access().refs[0].has_answer);
            assert_eq!(
                session.transcript.access().rows[0].answer.as_str(),
                "partial"
            );
            assert!(session.save(&store).is_err());
            assert!(session.authorize_save(&store, || copy).is_err());
            store
                .read(|db, _| {
                    assert!(db.current(turn)?.is_none());
                    assert_eq!(db.search_content(&q("partial"), 10, 0)?.total, 0);
                    assert_eq!(db.turn_recovery(turn)?, state);
                    Ok(())
                })
                .unwrap();
        }
        if !copy {
            let store = Live::open(&path, true, 4096).unwrap();
            let session = Session::new(TurnId {
                bytes: chat.into_bytes(),
            });
            assert!(session.reopen(&store, false, |_| String::new()));
            session.authorize_save(&store, || true).unwrap();
            assert!(session.transcript.access().refs[0].has_answer);
            assert_eq!(session.recovery(), None);
            assert_eq!(store.commit_fact(id), Ok(CommitFact::Committed));
            assert_eq!(store.receipt(id).unwrap().unwrap().outputs().len(), 1);
            assert_eq!(
                session.journal.borrow().as_ref().unwrap().turns[0].status,
                Status::Interrupted
            );
            assert_eq!(save(&store, &journal, false), Err(VOLUME_STALE));
        } else {
            let store = Live::open(&restored, true, 4096).unwrap();
            let independent = call(Uuid::new_v4(), Uuid::new_v4(), "new call");
            save(&store, &independent, true).unwrap();
            recover_workspace(&store, false).unwrap();
            assert_eq!(
                store.read(|db, _| db.turn_recovery(turn)),
                Ok(TurnRecovery::Snapshot)
            );
            assert!(store.receipt(id).unwrap().is_none());
        }
    }
}

#[test]
fn damaged_checkpoint_is_localizable_and_does_not_rollback_its_neighbors() {
    use crate::{
        ai::{archive::Reason, service::Book},
        workspace::{Application, DesktopWorkspace, Probe, jobs},
    };
    use std::rc::Rc;
    let folder = Root(std::env::temp_dir().join(format!("turn-recovery-{}", Uuid::new_v4())));
    let store = Live::open(&folder.0, false, 4096).unwrap();
    let before = Uuid::from_u128(1);
    let broken = Uuid::from_u128(2);
    let after = Uuid::from_u128(3);
    let turn = Uuid::new_v4();
    let damaged = call(broken, turn, "corrupt checkpoint");
    let one = Uuid::new_v4();
    let three = Uuid::new_v4();
    save(&store, &call(before, one, "one"), true).unwrap();
    store
        .write(|db| {
            db.chat_transaction(|| {
                db.save_chat(&key(broken), true, |previous| {
                    let mut record = damaged.project(previous)?;
                    record.metadata = b"invalid metadata".to_vec();
                    Ok(record)
                })
            })
        })
        .unwrap();
    save(&store, &call(after, three, "three"), true).unwrap();
    let final_key = store
        .read(|db, _| db.finalization_key(turn))
        .unwrap()
        .unwrap();
    let app = Rc::new(Application::new(store.clone()));
    let _desktop = DesktopWorkspace::adopt(
        app.clone(),
        folder.0.clone(),
        false,
        |_, _| true,
        |op| op < Probe::Busy as i32,
    )
    .unwrap();
    let book = Book::desktop().unwrap();
    assert!(book.recovery_failed());
    let [issue] = book.interruptions()[..] else {
        panic!("one damaged chat")
    };
    assert_eq!(issue.turn, turn);
    assert_eq!(issue.conversation, broken);
    assert_eq!(issue.reason, Reason::Failed(DAMAGED));
    store
        .read(|db, _| {
            assert_eq!(db.turn_recovery(one)?, TurnRecovery::Finished);
            assert_eq!(db.turn_recovery(three)?, TurnRecovery::Finished);
            assert_eq!(db.turn_recovery(turn)?, TurnRecovery::Resume);
            assert_eq!(db.search_content(&q("partial"), 10, 0)?.total, 2);
            Ok(())
        })
        .unwrap();
    let retry = || {
        jobs::runtime()
            .unwrap()
            .block_on(book.retry_interruption(issue, false))
    };
    assert!(!retry());
    assert_eq!(book.interruptions(), [issue]);
    save(&store, &damaged, false).unwrap();
    assert!(retry());
    assert!(!retry());
    assert!(!book.recovery_failed());
    assert!(book.interruptions().is_empty());
    assert_eq!(
        store.receipt(final_key).unwrap().unwrap().outputs().len(),
        1
    );
    assert_eq!(
        store.read(|db, _| Ok(db.search_content(&q("partial"), 10, 0)?.total)),
        Ok(3)
    );
    assert!(DesktopWorkspace::should_terminate());
    DesktopWorkspace::will_terminate();
}

#[test]
fn restoring_settings_never_approves_other_pending_turns_or_a_stale_window() {
    use crate::{
        ai::service::Book,
        workspace::{Application, DesktopWorkspace, Probe, jobs},
    };
    use std::rc::Rc;
    let folder = Root(std::env::temp_dir().join(format!("turn-auth-{}", Uuid::new_v4())));
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let original = Live::open(&folder.0, false, 4096).unwrap();
    for turn in [first, second] {
        save(&original, &call(Uuid::new_v4(), turn, "pending"), true).unwrap();
    }
    original.revoke_writes().unwrap();
    drop(original);
    let mut stale = None;
    for attempt in 0..3 {
        let store = Live::open(&folder.0, true, 4096).unwrap();
        let app = Rc::new(Application::new(store.clone()));
        let _desktop = DesktopWorkspace::adopt(
            app.clone(),
            folder.0.clone(),
            false,
            |_, _| true,
            |op| op < Probe::Busy as i32,
        )
        .unwrap();
        let book = Book::desktop().unwrap();
        let items = book.interruptions();
        assert_eq!(items.len(), 2);
        assert!(
            items
                .iter()
                .all(|item| item.reason == Reason::AwaitingAuthorization)
        );
        assert!(!book.recovery_failed());
        assert!(!app.conversations.blocks_switch());
        let selected = *items.iter().find(|row| row.turn == first).unwrap();
        let retry = |ticket| {
            jobs::runtime()
                .unwrap()
                .block_on(book.retry_interruption(ticket, false))
        };
        if let Some(previous) = stale {
            assert!(!retry(previous))
        }
        stale = Some(selected);
        assert_eq!(
            store.read(|db, _| db.turn_recovery(first)),
            Ok(TurnRecovery::AwaitingAuthorization)
        );
        if attempt == 2 {
            assert!(retry(selected));
            assert!(!retry(selected));
            assert_eq!(
                store.read(|db, _| db.turn_recovery(first)),
                Ok(TurnRecovery::Finished)
            );
            assert_eq!(book.interruptions().len(), 1);
            assert_eq!(book.interruptions()[0].turn, second);
        }
        assert_eq!(
            store.read(|db, _| db.turn_recovery(second)),
            Ok(TurnRecovery::AwaitingAuthorization)
        );
        assert!(DesktopWorkspace::should_terminate());
        DesktopWorkspace::will_terminate();
    }
}
