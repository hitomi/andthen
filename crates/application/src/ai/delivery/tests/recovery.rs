use super::*;
use crate::{
    ai::{archive::Reason, chat, runner::Runner},
    workspace::{Application, Probe, jobs},
};
use andthen_storage::content::{CommitFact, Query, TurnRecovery};

#[test]
fn original_with_continuous_authority_publishes_once_across_two_restarts() {
    restart(false);
}

#[test]
fn revoked_original_waits_across_two_restarts_then_publishes_only_on_explicit_retry() {
    restart(true);
}

fn restart(revoked: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = serve(listener.try_clone().unwrap(), 1, false);
    let (root, chat, turn, final_key, lease) = {
        let mut f = Fixture::new(&address);
        let (id, key) = f.checkpoint();
        let turn = Uuid::from_bytes(id.bytes);
        assert_eq!(server.join().unwrap().len(), 1);
        assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
        if revoked {
            let app = DesktopWorkspace::application().unwrap();
            app.tasks.set_library_writable(false).unwrap();
            app.tasks.set_library_writable(true).unwrap();
        }
        assert_eq!(f.io.store.commit_fact(key), Ok(CommitFact::Uncommitted));
        assert_eq!(
            f.io.store.read(|db, _| db.turn_recovery(turn)),
            Ok(if revoked {
                TurnRecovery::AwaitingAuthorization
            } else {
                TurnRecovery::Resume
            })
        );
        // Simulate process loss before the UI consumes any remaining stream events.
        (f._root, f.chat.id, turn, key, f.io.store.clone())
    };
    // Own the final drop so any in-flight transport releases the writer before reopening.
    let release = |lease: Arc<Live>| {
        for _ in 0..500 {
            if Arc::strong_count(&lease) == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(Arc::try_unwrap(lease).is_ok());
    };
    release(lease);
    listener.set_nonblocking(true).unwrap();
    for pass in 0..if revoked { 4 } else { 2 } {
        let pending = revoked && pass < 2;
        let store = Live::open(&root.0, true, 4096).unwrap();
        {
            let app = Rc::new(Application::new(store.clone()));
            let _desktop = DesktopWorkspace::adopt(
                app.clone(),
                root.0.clone(),
                false,
                |_, _| true,
                |op| op < Probe::Busy as i32,
            )
            .unwrap();
            let book = Book::desktop().unwrap();
            assert!(!book.recovery_failed());
            if revoked && pass <= 2 {
                let tickets = book.interruptions();
                assert_eq!(tickets.len(), 1);
                let ticket = tickets[0];
                assert_eq!(ticket.turn, turn);
                assert_eq!(ticket.reason, Reason::AwaitingAuthorization);
                assert!(store.receipt(final_key).unwrap().is_none());
                if pass == 2 {
                    let retry = || {
                        jobs::runtime()
                            .unwrap()
                            .block_on(book.retry_interruption(ticket, false))
                    };
                    assert!(retry());
                    assert!(!retry());
                }
            }
            assert_eq!(book.interruptions().len(), usize::from(pending));
            assert_eq!(
                store.commit_fact(final_key),
                Ok(if pending {
                    CommitFact::Uncommitted
                } else {
                    CommitFact::Committed
                })
            );
            let receipt = store.receipt(final_key).unwrap();
            store
                .read(|db, _| {
                    assert_eq!(db.finalization_key(turn)?, Some(final_key));
                    assert_eq!(
                        db.turn_recovery(turn)?,
                        if pending {
                            TurnRecovery::AwaitingAuthorization
                        } else {
                            TurnRecovery::Finished
                        }
                    );
                    let answer = db.current(turn)?;
                    if pending {
                        assert!(answer.is_none());
                    } else {
                        let reference = answer.unwrap();
                        assert_eq!(reference.version(), Some(1));
                        assert_eq!(receipt.as_ref().unwrap().outputs(), &[reference]);
                        assert_eq!(
                            db.read_revision(reference)?.unwrap().text.as_deref(),
                            Some("你好")
                        );
                    }
                    let result = db.search_content(
                        &Query {
                            text: "你好",
                            ..Default::default()
                        },
                        10,
                        0,
                    )?;
                    assert_eq!(result.total, usize::from(!pending));
                    Ok(())
                })
                .unwrap();
            assert!(
                directory::ArchiveRead::start(Uuid::from_bytes(chat.bytes), false)
                    .unwrap()
                    .load()
                    .install(1, |_| String::new())
            );
            let old = app.conversations.get(chat).unwrap();
            assert!(old.running.borrow().is_none());
            assert_eq!(
                old.recovery(),
                pending.then_some(TurnRecovery::AwaitingAuthorization)
            );
            let journal = old.journal.borrow().clone().unwrap();
            assert_eq!(journal.turns.len(), 1);
            assert_eq!(journal.turns[0].answer, "你好");
            assert_eq!(
                journal.turns[0].status,
                if pending {
                    Status::Running
                } else {
                    Status::Interrupted
                }
            );
            assert!(!old.transcript.access().refs[0].complete);
            assert_eq!(old.transcript.access().refs[0].has_answer, !pending);
            if pending {
                assert!(old.admit(&book, input(), false, || panic!()).is_err());
            }
            let (notify, _inbox) = mpsc::channel();
            let io = Arc::new(Adapter {
                store: store.clone(),
                notify,
                conversation: key(chat),
                lookups: AtomicUsize::new(0),
            });
            let runner = Runner::attach(&key(chat), false, false, io.clone()).unwrap();
            let mounted = app.conversations.activate(1, runner).unwrap();
            let frame = mounted.borrow().view().frame;
            let row = &frame.turns[0];
            let selected = chat::selection(frame.epoch, &frame.id, &row.id, &row.answer, None);
            assert_eq!(selected.is_some(), !pending);
            assert!(!app.conversations.blocks_switch());
            assert!(DesktopWorkspace::should_terminate());
            assert!(mounted.borrow_mut().close());
            directory::abandon(1);
            DesktopWorkspace::will_terminate();
            assert_eq!(io.lookups.load(Ordering::SeqCst), 0);
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
        release(store);
    }
}
