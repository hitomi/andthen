use super::*;
use crate::{
    ai::{runner::Runner, session::LibraryInput},
    input::{
        incoming::{Imported, SourceGrant},
        monitor::NativeSnapshot,
        output::{ClipboardDevice, CopyIntent, Layout, NativeWrite, Write as BoardWrite},
    },
    platform::{ClipboardContent, ClipboardSource, ContentKind, ReadError, Sequence},
};
use std::cell::Cell;

#[derive(Default)]
struct Board {
    generation: Cell<u64>,
    reads: Cell<usize>,
    change: Cell<bool>,
    incomplete: Cell<bool>,
}

impl ClipboardDevice for Board {
    fn layout(&self) -> Layout {
        Layout::Mac
    }
    fn sequence(&self) -> Option<Sequence> {
        Some(Sequence(self.generation.get()))
    }
    fn write(&self, items: &[NativeSnapshot], _: CopyIntent) -> NativeWrite {
        assert_eq!(items[0].text(), Some("synthetic"));
        self.generation.set(self.generation.get() + 1);
        let mut positions = self.layout().positions(items).unwrap();
        if self.incomplete.get() {
            positions.clear();
        }
        NativeWrite::Written {
            generation: self.generation.get() as i64,
            application: None,
            positions,
        }
    }
}

impl ClipboardSource for Board {
    fn sequence(&self) -> Result<Sequence, ReadError> {
        Ok(Sequence(self.generation.get()))
    }
    fn read(&self, expected: Sequence, kind: ContentKind) -> Result<ClipboardContent, ReadError> {
        assert!(matches!(kind, ContentKind::PlainText));
        assert_eq!(expected.0, self.generation.get());
        self.reads.set(self.reads.get() + 1);
        if self.change.get() {
            self.generation.set(expected.0 + 1);
        }
        Ok(ClipboardContent::Text("synthetic".into()))
    }
}
impl Board {
    fn copy(&self) -> SourceGrant {
        let app = DesktopWorkspace::application().unwrap();
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        let received = app
            .begin_import(&grant, Uuid::new_v4())
            .unwrap()
            .with_copy(self)
            .unwrap()
            .read(|| Ok(Imported::Text("synthetic".into())))
            .unwrap();
        let result = received.copy(&app, self).unwrap();
        if self.incomplete.get() {
            assert!(matches!(result, BoardWrite::Unknown(_)));
        } else {
            assert!(matches!(result, BoardWrite::Published { .. }));
        }
        grant
    }
}

#[test]
fn clipboard_access_requires_an_explicit_and_valid_send() {
    let f = Fixture::new("http://127.0.0.1:1/v1");
    let request = || {
        let mut request = input();
        request.english = true;
        request.template["body"] = "{{clipboard}}{{input}}".into();
        request
    };
    let too_long = |result: Result<Option<Admission>, String>| {
        assert!(result.err().unwrap().contains("context is too long"));
    };
    f.chat.set_question(&"x".repeat(4096));
    too_long(f.chat.admit(&f.book, request(), false, || panic!()));
    f.chat.set_question("?");
    assert!(
        f.chat
            .admit(&f.book, request(), true, || panic!())
            .unwrap()
            .is_none()
    );
    let read = |count| {
        Some(Clipboard {
            text: Some("文".repeat(count)),
            app: None,
        })
    };
    too_long(f.chat.admit(&f.book, request(), false, || read(4096)));
    let plan = f
        .chat
        .admit(&f.book, request(), false, || read(4095))
        .unwrap()
        .unwrap();
    assert_eq!(plan.turn.prompt.before, format!("{}?", "文".repeat(4095)));
    assert!(
        f.chat
            .admit(&f.book, request(), false, || {
                f.chat.set_question("new question");
                read(1)
            })
            .is_err()
    );
    assert!(f.io.transcript().is_none());
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);
}

#[test]
fn template_reads_one_complete_generation_and_reuses_it_after_disconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut f = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
    let app = DesktopWorkspace::application().unwrap();
    let board = Board::default();
    let read = || app.ai_clipboard(&board);
    board.incomplete.set(true);
    board.copy();
    assert!(read().is_none());
    assert_eq!(board.reads.get(), 0);
    board.incomplete.set(false);
    board.generation.set(board.generation.get() + 1);
    assert!(read().is_some(), "same text from a new external copy");
    board.change.set(true);
    assert!(read().is_none());
    board.change.set(false);

    let grant = board.copy();
    let reads = board.reads.get();
    assert!(
        f.chat
            .admit(&f.book, input(), true, read)
            .unwrap()
            .is_none()
    );
    assert_eq!(board.reads.get(), reads);
    let plan = f
        .chat
        .admit(&f.book, input(), false, read)
        .unwrap()
        .unwrap();
    assert_eq!(board.reads.get(), reads + 1);
    grant.revoke();
    board.change.set(true);
    let server = serve_twice(listener);
    let id = f.submit(plan);
    f.drain(id);
    f.reopen();
    let mut retry = input();
    retry.retry = Some(Uuid::from_bytes(id.bytes));
    let plan = f.chat.admit(&f.book, retry, false, read).unwrap().unwrap();
    let retry = f.submit(plan);
    f.drain(retry);
    assert_eq!(board.reads.get(), reads + 1);
    let requests = server.join().unwrap();
    assert_eq!(requests[0]["messages"][0]["content"], "synthetic · 问题");
    assert_eq!(requests[0], requests[1]);
}

#[test]
fn losing_write_access_after_the_clipboard_read_stops_the_old_request() {
    for before_registration in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut f = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
        let app = DesktopWorkspace::application().unwrap();
        let board = Board::default();
        board.copy();
        let plan = f
            .chat
            .admit(&f.book, input(), false, || app.ai_clipboard(&board))
            .unwrap()
            .unwrap();
        let id = plan.id();
        if !before_registration {
            f.submit(plan);
            f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            f.chat.advance(id, Advance::Wake, 1., 0, &mut f.ui);
            f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
            app.tasks.set_library_writable(false).unwrap();
            app.tasks.set_library_writable(true).unwrap();
            f.chat.advance(id, Advance::Wake, 2., 0, &mut f.ui);
            assert!(f.chat.running.borrow().is_none());
        } else {
            app.tasks.set_library_writable(false).unwrap();
            app.tasks.set_library_writable(true).unwrap();
            assert!(!f.chat.submit(plan, f.io.clone(), 0., &mut f.ui));
            assert!(f.io.transcript().is_none());
            assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);
        }
        assert_eq!(board.reads.get(), 1);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn draft_paste_is_local_until_explicit_send_and_never_rereads_the_board() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let f = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
    let app = DesktopWorkspace::application().unwrap();
    f.chat.batch.replace(Some(LibraryInput::default()));
    let mut runner = Runner::attach(&f.io.conversation, false, false, f.io.clone()).unwrap();
    let board = Board::default();
    let grant = board.copy();
    let before = f.io.store.revision();
    let clip = app.ai_clipboard(&board);
    assert!(runner.command("chat.paste", "", move || clip));
    assert!(!runner.view().frame.can_paste && !runner.view().busy);
    assert!(f.io.transcript().is_none());
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);
    assert_eq!(f.io.store.revision(), before);
    grant.revoke();
    board.copy();
    board.change.set(true);
    let server = serve(listener, 1, false);
    assert!(runner.command("chat.send", "explain", || panic!("draft paste was reread")));
    assert!(runner.view().busy, "{}", runner.view().issue);
    while runner.view().busy {
        f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        runner.wake();
    }
    assert_eq!(board.reads.get(), 1);
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
    let request = server.join().unwrap();
    let actual = request[0]["messages"][0]["content"].as_str().unwrap();
    assert!(actual.contains("synthetic") && actual.contains("explain"));
    assert!(
        f.io.transcript().unwrap()["turns"][0]["prompt"]
            .to_string()
            .contains("synthetic")
    );
}
