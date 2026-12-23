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
    fn copy(&self, denied: Option<Permission>) -> SourceGrant {
        let app = DesktopWorkspace::application().unwrap();
        let grant = app.authorize_import(Uuid::new_v4()).unwrap();
        if let Some(purpose) = denied {
            grant.revoke_use(purpose);
        }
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
fn template_reads_one_proven_generation_and_rechecks_both_uses_before_send() {
    for purpose in [Permission::Save, Permission::Model] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut f = Fixture::new(&format!("http://{}/v1", listener.local_addr().unwrap()));
        let app = DesktopWorkspace::application().unwrap();
        let board = Board::default();
        let read = || app.ai_clipboard(&board);
        board.copy(Some(purpose));
        assert!(
            f.chat
                .admit(&f.book, input(), false, read)
                .unwrap()
                .is_none()
        );
        assert_eq!(board.reads.get(), 0);
        board.incomplete.set(true);
        board.copy(None);
        assert!(read().is_none());
        board.incomplete.set(false);
        board.generation.set(board.generation.get() + 1);
        assert!(read().is_some(), "same text from a new external copy");
        board.change.set(true);
        assert!(read().is_none());
        board.change.set(false);

        let grant = board.copy(None);
        let plan = f
            .chat
            .admit(&f.book, input(), false, read)
            .unwrap()
            .unwrap();
        grant.revoke_use(purpose);
        let id = f.submit(plan);
        f.drain(id);
        assert!(f.io.transcript().is_none());
        assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);

        let grant = board.copy(None);
        let plan = f
            .chat
            .admit(&f.book, input(), false, read)
            .unwrap()
            .unwrap();
        let id = f.submit(plan);
        f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        f.chat.advance(id, Advance::Wake, 1., 0, &mut f.ui);
        f.inbox.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(f.io.lookups.load(Ordering::SeqCst), 1);
        grant.revoke_use(purpose);
        f.chat.advance(id, Advance::Wake, 2., 0, &mut f.ui);
        assert!(f.chat.running.borrow().is_none());
        assert_eq!(f.io.transcript().unwrap()["turns"][0]["status"], "失败");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn a_draft_paste_retains_its_own_grant_after_the_board_changes() {
    let f = Fixture::new("http://127.0.0.1:1/v1");
    let app = DesktopWorkspace::application().unwrap();
    f.chat.batch.replace(Some(LibraryInput::default()));
    let mut runner = Runner::attach(&f.io.conversation, false, false, f.io.clone()).unwrap();
    let board = Board::default();
    let grant = board.copy(None);
    let clip = app.ai_clipboard(&board);
    assert!(runner.command("chat.paste", "", move || clip));
    assert!(!runner.view().frame.can_paste);
    let _new = board.copy(None);
    let plan = f
        .chat
        .admit(&f.book, input(), false, || app.ai_clipboard(&board))
        .unwrap()
        .unwrap();
    grant.revoke_use(Permission::Model);
    assert!(!plan.guard.unwrap().authorized());
    assert!(runner.command("chat.submit", "", || panic!("draft paste was reread")));
    assert!(!runner.view().busy && !runner.view().issue.is_empty());
    assert!(f.io.transcript().is_none());
    assert_eq!(f.io.lookups.load(Ordering::SeqCst), 0);
}
