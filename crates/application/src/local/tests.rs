use super::*;
use crate::pages::{Frame, Library as Pages, Title};
use andthen_core::browse::navigation::{Mode, Section};
use std::fs;

pub(super) fn read(library: &Pages, db: &Library, mode: Mode) -> Arc<Frame> {
    fn calendar(_: i32, _: bool) -> f64 {
        20261218.
    }
    library.local_dates(|_| Default::default(), calendar);
    let result = library
        .request_page(db.store(), mode, false)
        .unwrap()
        .unwrap();
    let ticket = result.recv_blocking().unwrap();
    assert!(library.accept_page(ticket).unwrap().accepted);
    library.frame().unwrap()
}
impl Library {
    pub(super) fn page(&self, section: &str, query: &str) -> Arc<Frame> {
        let library = Pages::default();
        library.visit(Section::parse(section).unwrap(), None);
        library.reset_filter();
        library.set_query(query.into());
        read(&library, self, Mode::Refresh)
    }
}

pub(super) struct Root(pub(super) PathBuf);
impl Root {
    pub(super) fn new() -> Self {
        Self(std::env::temp_dir().join(format!("资料库-{}", new_record_id())))
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn png() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(420, 2)
        .write_to(&mut bytes, ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn dedup_search_and_metadata_survive_reopen() {
    let root = Root::new();
    let text = "文字\0ＦＯＯ e\u{301}nd";
    let copy = |db: &Library| db.save(ClipboardContent::Text(text.into())).unwrap();
    let db = Library::open(&root.0).unwrap();
    let id = copy(&db);
    db.favorite(id.clone()).unwrap();
    drop(db);
    let db = Library::open(&root.0).unwrap();
    assert_eq!(id, copy(&db));
    for needle in ["字", "文字", "foo", "ÉND"] {
        let items = &db.page("favorites", needle).cards;
        assert_eq!(items.len(), 1, "{needle}");
        assert_eq!(items[0].title, Title::Text(text.into()));
        assert!(items[0].favorite);
    }
    assert!(matches!(db.content(&id), Ok(ClipboardContent::Text(t)) if t==text));
    db.favorite(id.clone()).unwrap();
    assert!(db.page("favorites", "").cards.is_empty());
    db.remove(&[id]).unwrap();
    assert!(db.page("library", "").cards.is_empty());
}

#[test]
fn offline_capture_keeps_thumbnail_and_searchable_name() {
    let root = Root::new();
    let db = Library::open(&root.0).unwrap();
    let bytes = png();
    let id = {
        let _owner = crate::workspace::DesktopWorkspace::isolated(db.store());
        let mut batch = crate::pages::delivery::media::Import::begin(false).unwrap();
        let path = root.0.join("青花瓷.png");
        fs::write(&path, [0]).unwrap();
        assert!(batch.prepare(path.clone()).publish_png().is_err());
        assert!(matches!(
            db.save(ClipboardContent::Png(vec![0])),
            Err(Error::Invalid)
        ));
        fs::write(&path, &bytes).unwrap();
        let file = batch.prepare(path);
        let id = batch.accept(file.publish_png()).unwrap().id;
        assert_eq!(batch.finish().unwrap().0, Some(id));
        id.to_string().to_ascii_uppercase()
    };
    let copy = || db.save(ClipboardContent::Png(bytes.clone())).unwrap();
    assert_eq!(copy(), copy());
    assert_eq!(db.page("images", "").cards.len(), 2);
    drop(db);
    let file = root.0.join("Images-0001.sqlite");
    let away = root.0.join("offline");
    fs::rename(&file, &away).unwrap();
    let db = Library::open(&root.0).unwrap();
    let page = db.page("images", "青花");
    assert_eq!(page.cards.len(), 1);
    assert!(page.cards[0].thumbnail.is_some());
    assert!(matches!(db.content(&id), Err(Error::Offline)));
    fs::rename(&away, &file).unwrap();
    assert!(matches!(db.content(&id),Ok(ClipboardContent::Png(b)) if b==bytes));
}

#[test]
fn paging_and_selection_use_stable_keys() {
    let root = Root::new();
    let db = Library::open(&root.0).unwrap();
    const PAGE: usize = 100;
    for i in 0..=PAGE {
        db.save(ClipboardContent::Text(format!("条目{i}"))).unwrap();
    }
    let library = Pages::default();
    library.visit(Section::Clipboard, None);
    library.reset_filter();
    library.set_query("条目".into());
    let page = read(&library, &db, Mode::Refresh);
    assert_eq!(library.page_status(), (false, true, false));
    assert_eq!(page.cards.len(), PAGE);
    let last = read(&library, &db, Mode::Older);
    let extra: Vec<_> = last
        .cards
        .iter()
        .filter(|row| !page.cards.iter().any(|old| old.id == row.id))
        .collect();
    assert_eq!(extra.len(), 1);
    assert_eq!(last.cards.len(), 1);
    assert_eq!(library.page_status(), (false, false, true));
    let back = read(&library, &db, Mode::Newer);
    assert!(
        back.cards
            .iter()
            .map(|r| r.key)
            .eq(page.cards.iter().map(|r| r.key))
    );
    db.remove(std::slice::from_ref(&extra[0].id)).unwrap();
    let restored = read(&library, &db, Mode::Refresh);
    assert_eq!(restored.cards.len(), PAGE);
    assert!(restored.cards.iter().all(|row| row.id != extra[0].id));
    assert_eq!(library.page_status(), (false, false, false));
}

#[test]
fn missing_master_does_not_replace_a_volume() {
    let root = Root::new();
    fs::create_dir(&root.0).unwrap();
    let file = root.0.join("Images-0001.sqlite");
    fs::write(&file, b"preserved").unwrap();
    assert!(Library::open(&root.0).is_err());
    assert!(!root.0.join("AndThen.sqlite").exists());
    assert_eq!(fs::read(file).unwrap(), b"preserved");
}

#[test]
fn reindex_is_atomic_and_uses_the_same_fields_as_ingestion() {
    let root = Root::new();
    let library = Library::open(&root.0).unwrap();
    let first = library
        .save(ClipboardContent::Text("ｶﾞ中文 Ｓtraße".into()))
        .unwrap();
    let second = library
        .save(ClipboardContent::Text("全文 第二条".into()))
        .unwrap();
    let check = || {
        for (needle, id) in [("ガ中文", &first), ("STRASSE", &first), ("第二条", &second)] {
            let hits = &library.page("library", needle).cards;
            assert_eq!(hits.len(), 1);
            assert_eq!(&hits[0].id, id);
        }
        assert!(library.page("library", "未提交").cards.is_empty());
    };
    check();
    let mut visited = 0;
    let error = library.live.write(|db| {
        db.rebuild_search(|_| {
            visited += 1;
            if visited == 2 {
                return Err(-2);
            }
            Ok("未提交".as_bytes().to_owned())
        })
    });
    assert_eq!(error, Err(-2));
    assert_eq!(visited, 2);
    check();
    library
        .live
        .write(|db| db.rebuild_search(andthen_core::search::fields))
        .unwrap();
    check();
}

#[test]
fn shared_browser_reads_notes_and_movies_and_preserves_conflicted_text_as_a_copy() {
    use crate::{notes::DesktopNoteEvent, workspace::DesktopWorkspace};
    use uuid::Uuid;
    let root = Root::new();
    let db = Library::open(&root.0).unwrap();
    let app = std::rc::Rc::new(crate::workspace::Application::new(db.store()));
    let _desktop =
        DesktopWorkspace::adopt(app.clone(), root.0.clone(), false, |_, _| true, |_| false)
            .unwrap();
    thread_local! {static OPEN:std::cell::Cell<Option<(u64,Uuid)>>=const{std::cell::Cell::new(None)};}
    assert!(app.bind_notes(false, |token, event| {
        if let DesktopNoteEvent::Open(id) = event {
            OPEN.set(Some((token, id)));
        }
    }));
    assert!(!app.bind_notes(true, |_, _| {}));
    let record = new_record_id();
    let key = Uuid::parse_str(&record).unwrap();
    let write = app
        .commit_visible(Mutation::CreateNote { id: record.clone() })
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(app.library.transferring());
    assert_eq!(runtime.block_on(write.complete()), Ok(Some(key)));
    assert!(!app.library.transferring());
    let movie = root.0.join("录制测试.mp4");
    db.store()
        .write(|db| crate::recording::register::register(db, movie.to_str().unwrap(), None))
        .unwrap();
    let library = &app.library;
    library.visit(Section::Notes, Some(key));
    let original = read(library, &db, Mode::Refresh);
    assert_eq!(original.cards.len(), 1);
    library.edit_note(&record, 1, "".into(), "第一版".into());
    library.close_page();
    assert!(library.drafts().pending().is_empty());
    assert!(matches!(db.content(&record),Ok(ClipboardContent::Text(text)) if text=="第一版"));
    assert!(
        db.checked_content(&record, Some(&original.cards[0]))
            .is_err()
    );
    library.visit(Section::Recordings, None);
    let recording = read(library, &db, Mode::Refresh);
    assert_eq!(recording.cards.len(), 1);
    assert_eq!(recording.cards[0].kind, "recording");
    library.visit(Section::Notes, None);
    read(library, &db, Mode::Refresh);
    assert_eq!(library.selection().focus, Some(key));
    library.edit_note(&record, 1, "".into(), "另一窗口旧版草稿".into());
    assert!(!library.flush_notes());
    let pending = library.drafts().note(key).unwrap();
    assert!(pending.failure.is_some());
    assert_eq!(&*pending.text, "另一窗口旧版草稿");
    assert!(matches!(db.content(&record),Ok(ClipboardContent::Text(text)) if text=="第一版"));
    assert!(library.recover_note());
    let (token, opened) = OPEN.take().unwrap();
    assert_eq!(opened, key);
    assert!(library.note_observer(token).is_some());
    assert!(library.note_alert().is_some());
    library.handle_note(key, &crate::BrowserEffect::SaveCopy);
    assert!(library.flush_notes());
    let (token, copy) = OPEN.take().unwrap();
    assert!(library.note_observer(token).is_some());
    assert_ne!(copy, key);
    assert_eq!(db.page("notes", "另一窗口").cards[0].key, *copy.as_bytes());
    assert_eq!(db.page("library", "").cards.len(), 3);
    library.visit(Section::Library, None);
    library.removed(&[key]);
    library.visit(Section::Notes, None);
    assert_ne!(library.selection().focus, Some(key));
    let rebound = crate::workspace::Application::new(db.store());
    assert!(rebound.bind_notes(true, |_, _| {}));
    assert!(rebound.library.note_observer(token).is_none());
}

#[test]
fn library_intents_commit_independently_of_the_view_and_coalesce_reload() {
    use crate::{
        Command, Destination,
        library::{Effect, Work},
    };
    let root = Root::new();
    let db = Library::open(&root.0).unwrap();
    let app = crate::workspace::Application::new(db.store());
    let library = &app.library;
    let route = |work| app.resolve_library(work, false);
    let post = |edit| {
        let Some(Effect::Write(write)) = route(Work::Catalog(edit)) else {
            panic!("mutation was not admitted")
        };
        write
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let id = new_record_id();
    let favorite = || Mutation::ToggleFavorite { id: id.clone() };
    assert!(
        route(Work::Catalog(favorite())).is_none(),
        "no visible row yet"
    );
    let note = post(Mutation::CreateNote { id: id.clone() });
    assert!(matches!(
        route(Work::Visit(Section::Clipboard)),
        Some(Effect::Read(Mode::Refresh, false))
    ));
    assert_eq!(
        rt.block_on(note.complete()),
        Ok(None),
        "navigation after create wins"
    );
    assert_eq!(library.section(), "clipboard");
    assert!(matches!(
        route(Work::Visit(Section::Notes)),
        Some(Effect::Read(Mode::Refresh, false))
    ));
    let visible = read(library, &db, Mode::Refresh);
    assert_eq!(visible.cards[0].id, id);
    let toggle = post(favorite());
    let pin = post(Mutation::TogglePinned { id: id.clone() });
    // Dropping a view relinquishes its receipt, not the accepted write.
    drop(toggle);
    library.close_page();
    assert_eq!(rt.block_on(pin.complete()), Ok(None));
    assert!(db.page("notes", "").cards[0].favorite);
    assert!(!library.transferring());
    let search = Work::plan(
        Destination::Browser,
        Command {
            op: "search",
            id: "notes",
            value: "does-not-match",
        },
    )
    .unwrap();
    assert!(matches!(
        route(search),
        Some(Effect::Read(Mode::Filter, false))
    ));
    let pending = library
        .request_page(db.store(), Mode::Filter, false)
        .unwrap()
        .unwrap();
    assert!(route(Work::Reload).is_none());
    assert!(route(Work::Reload).is_none());
    assert!(!library.take_reload());
    assert!(
        library
            .accept_page(pending.recv_blocking().unwrap())
            .unwrap()
            .accepted
    );
    assert!(library.take_reload());
    assert!(!library.take_reload());
    assert!(library.frame().unwrap().cards.is_empty());
    assert!(
        route(Work::Catalog(favorite())).is_none(),
        "a stale row must not be edited"
    );
}

#[test]
fn retained_inputs_have_independent_identity_and_stable_search_after_reopen() {
    use crate::images::publication::Render;
    use std::time::Instant;
    let root = Root::new();
    let db = Library::open(&root.0).unwrap();
    let mut bytes = Cursor::new(Vec::new());
    let code = crate::qr::Artwork::encode("合成二维码", 2048).unwrap();
    let mut canvas = image::RgbaImage::from_pixel(2048, 2048, image::Rgba([255; 4]));
    image::imageops::overlay(&mut canvas, &code.preview(32), 32, 48);
    canvas.write_to(&mut bytes, ImageFormat::Png).unwrap();
    let bytes = bytes.into_inner();
    let (_, thumb) = preview(&decode(&bytes).unwrap()).unwrap();
    let mut ids = vec![];
    let started = Instant::now();
    use andthen_core::content::Origin;
    for (origin, source) in [(Origin::Screenshot, "截图"), (Origin::Import, "图片导入")] {
        let mut render = Render::import(
            new_record_id(),
            source.to_string(),
            "2048 × 2048 px".into(),
            &bytes,
            &thumb,
        );
        render.origin = origin;
        render.details.source = Some(source.into());
        let item = render.publish(&db.live).unwrap().record;
        ids.push((item.id, item.digest));
    }
    assert_ne!(ids[0].0, ids[1].0);
    assert_eq!(ids[0].1, ids[1].1);
    let images = started.elapsed();
    let started = Instant::now();
    for index in 0..125 {
        db.save(ClipboardContent::Text(format!("分页测试 {index:03}")))
            .unwrap();
    }
    let import = started.elapsed();
    drop(db);
    let db = Library::open_at(&root.0, true).unwrap();
    let started = Instant::now();
    for _ in 0..10 {
        assert_eq!(db.page("library", "分页测试").cards.len(), 100);
    }
    let search = started.elapsed();
    assert_eq!(db.page("images", "").cards.len(), 2);
    eprintln!("two images {images:?}, 125 copies {import:?}, ten first pages {search:?}");
}

#[test]
fn catalog_must_not_follow_a_link_or_recreate_a_missing_selection() {
    let root = Root::new();
    let missing = root.0.join("removed");
    assert!(Library::open_at(&missing, true).is_err());
    assert!(!missing.exists());
    fs::create_dir(&root.0).unwrap();
    #[cfg(unix)]
    {
        let other = root.0.join("other");
        fs::create_dir(&other).unwrap();
        let link = root.0.join("link");
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert!(Library::open(&link).is_err());
        assert!(!other.join("AndThen.sqlite").exists());
    }
    let master = root.0.join("AndThen.sqlite");
    fs::write(&master, b"not a content catalog").unwrap();
    assert!(Library::open(&root.0).is_err());
    assert_eq!(fs::read(&master).unwrap(), b"not a content catalog");
}
