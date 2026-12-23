//! Exercise the real Live store and navigation inbox independently of the
//! queue scheduling tests. No host-backed database leases are available.
use super::*;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

const LIMIT: Duration = Duration::from_secs(5);
type Notice = (u64, bool);

struct Completion(Sender<Notice>, Option<u64>);
impl Drop for Completion {
    fn drop(&mut self) {
        let _ = self.0.send((self.1.unwrap_or_default(), self.1.is_some()));
    }
}

struct Fixture {
    root: std::path::PathBuf,
    live: Option<Arc<Live>>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("AndThen-browse-{}", Uuid::new_v4()));
        let live = Some(Live::open(&root, false, 1 << 20).unwrap());
        Self { root, live }
    }
    fn submit(&self, library: &Library, mode: &str, search: &str) -> Receiver<Notice> {
        submit(library, mode, search, self.live.clone())
    }

    fn insert(&self, first: u128, last: u128) {
        let live = self.live.as_ref().unwrap();
        for n in first..=last {
            let id = Uuid::from_u128(n).to_string().to_ascii_uppercase();
            live.publish::<_, i32>(|db| {
                crate::notes::create_note(
                    &db.catalog(),
                    &id,
                    n as f64,
                    &format!("测试 Ｌｉｖｅ-{n}"),
                )
            })
            .unwrap();
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.live.take();
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

fn submit(
    library: &Library,
    mode: &str,
    search: &str,
    store: Option<Arc<Live>>,
) -> Receiver<Notice> {
    submit_kind(library, mode, search, store, None)
}

fn submit_kind(
    library: &Library,
    mode: &str,
    search: &str,
    store: Option<Arc<Live>>,
    kind: Option<&str>,
) -> Receiver<Notice> {
    submit_with_source(library, mode, search, store, kind, "")
}
fn submit_with_source(
    library: &Library,
    mode: &str,
    search: &str,
    store: Option<Arc<Live>>,
    kind: Option<&str>,
    source: &str,
) -> Receiver<Notice> {
    let input = serde_json::json!({
        "mode":mode,"previewing":false,"drafts":[],
        "filter":{"kind":kind,"query":search,"source":source,"tag":"","starred":false,"byDate":false,"start":0,"end":0,"online":0}
    })
    .to_string();
    let (tx, rx) = mpsc::channel::<Notice>();
    let mut completion = Completion(tx, None);
    library
        .enqueue(
            serde_json::from_str(&input).unwrap(),
            store,
            LocalizeDate {
                format: |_| Default::default(),
                movie: |_| false,
            },
            move |id| {
                completion.1 = Some(id);
                drop(completion);
            },
        )
        .unwrap();
    rx
}

fn released(rx: Receiver<Notice>) -> Option<u64> {
    let (generation, ready) = rx.recv_timeout(LIMIT).expect("adapter was not released");
    assert_eq!(rx.recv_timeout(LIMIT), Err(RecvTimeoutError::Disconnected));
    assert_eq!(generation != 0, ready);
    ready.then_some(generation)
}

fn deliver(library: &Library, generation: u64) -> bool {
    let frame = library
        .pending
        .lock()
        .unwrap()
        .page
        .as_ref()
        .map(|p| p.frame.clone());
    let Some(receipt) = library.accept_page(generation) else {
        return false;
    };
    let Some(frame) = frame else { return false };
    if !receipt.accepted {
        return false;
    }
    assert!(Arc::ptr_eq(&frame, &library.frame().unwrap()));
    true
}

#[test]
fn screenshot_page_and_cleanup_exclude_other_origins_even_for_identical_pixels() {
    use crate::{
        images::publication::Render, input::archive::Content, removal::Applied,
        workspace::DesktopWorkspace,
    };
    use andthen_core::content::Origin;
    let fixture = Fixture::new();
    let live = fixture.live.as_ref().unwrap();
    let _desktop = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    let mut ids = Vec::new();
    let image = b"same pixels";
    for origin in [
        Origin::Screenshot,
        Origin::Import,
        Origin::Snapshot,
        Origin::Operation,
    ] {
        let id = crate::library::new_record_id();
        let mut render = Render::import(
            id.clone(),
            "截图".into(),
            "10 × 20 px".into(),
            image,
            b"thumb",
        );
        render.origin = origin;
        render.publish(live).unwrap();
        ids.push(id);
    }
    ids.push(
        Content {
            image: Some(image),
            thumbnail: Some(b"thumb"),
            ..Default::default()
        }
        .publish(live)
        .unwrap(),
    );
    let lib = &app.library;
    let generation = released(submit_kind(
        lib,
        "refresh",
        "",
        Some(live.clone()),
        Some("capture"),
    ))
    .unwrap();
    assert!(deliver(lib, generation));
    let frame = lib.frame().unwrap();
    assert_eq!(frame.cards.len(), 1);
    assert_eq!(frame.cards[0].id, ids[0]);
    assert!(matches!(
        app.removals.request(Some("capture")),
        Applied::Project
    ));
    let (sheet, _, _) = app.batch.current(&app.removals).unwrap();
    let (_, _, page) = app.batch.status(&sheet).unwrap();
    let page = page.unwrap();
    let review = app.removals.review(&sheet, live.clone()).unwrap();
    let labels = review.labels(page.start, page.end, true).unwrap();
    assert_eq!(labels.len(), 1);
    assert_eq!(labels[0].0, ids[0]);
    review.impact(true).unwrap();
    assert_eq!(app.batch.finish_page(page, true), Some(false));
    let decision = app
        .batch
        .perform("batch.delete", &sheet, String::new())
        .unwrap()
        .review
        .unwrap();
    assert!(matches!(app.removals.decide(decision), Applied::Changed(_)));
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(live.repository(|r| r.body(id)).unwrap().is_some(), i != 0);
    }
}

#[test]
fn deletion_review_rejects_a_new_capture_revision_for_selection_and_category() {
    use crate::{
        images::publication::{Details, Render},
        removal::{Applied, Issue},
        workspace::DesktopWorkspace,
    };
    for scope in [None, Some("capture")] {
        let fixture = Fixture::new();
        let live = fixture.live.as_ref().unwrap();
        let _desktop = DesktopWorkspace::isolated(live.clone());
        let app = DesktopWorkspace::application().unwrap();
        let id = crate::library::new_record_id();
        let photo = |image: &'static [u8], baseline| Render {
            origin: andthen_core::content::Origin::Screenshot,
            details: Details {
                id: id.clone(),
                title: "review".into(),
                dimensions: "10 × 20 px".into(),
                baseline,
                ..Default::default()
            },
            image,
            original: b"original",
            thumbnail: None,
            markup: None,
            previous: None,
        };
        let first = photo(b"v1", None).publish(live).unwrap();
        let lib = &app.library;
        assert!(deliver(
            lib,
            released(fixture.submit(lib, "refresh", "")).unwrap()
        ));
        lib.set_selection(andthen_core::browse::navigation::Selection::single(Some(
            id.parse().unwrap(),
        )));
        assert!(matches!(app.removals.request(scope), Applied::Project));
        let (sheet, _, _) = app.batch.current(&app.removals).unwrap();
        let (_, _, page) = app.batch.status(&sheet).unwrap();
        let review = app.removals.review(&sheet, live.clone()).unwrap();
        let page = page.unwrap();
        assert_eq!(review.labels(page.start, page.end, true).unwrap()[0].0, id);
        review.impact(true).unwrap();
        assert_eq!(app.batch.finish_page(page, true), Some(false));
        let second = photo(b"v2", Some(first.baseline)).publish(live).unwrap();
        assert_eq!(second.record.version, 2);
        lib.notify_commit();
        let decision = app
            .batch
            .perform("batch.delete", &sheet, String::new())
            .unwrap()
            .review
            .unwrap();
        assert!(matches!(
            app.removals.decide(decision),
            Applied::Failed(Issue::Changed)
        ));
        assert_eq!(
            live.repository(|r| r.body(&id)).unwrap(),
            Some(second.record.body)
        );
    }
}

#[test]
fn stale_or_duplicate_completions_cannot_install_or_consume_the_next_page() {
    let fixture = Fixture::new();
    let library = Library::default();
    let old = released(fixture.submit(&library, "refresh", "")).unwrap();
    fixture.insert(1, 1);
    let fresh = released(fixture.submit(&library, "refresh", "")).unwrap();
    assert_ne!(fresh, old);
    assert!(!deliver(&library, old));
    assert!(library.frame().is_none());
    assert!(deliver(&library, fresh));
    assert_eq!(library.visible.borrow().as_ref().unwrap().revision, 1);
    assert!(!deliver(&library, fresh));

    // A failed read wakes the host too, but must leave the last good page
    // visible. A new revision must not silently reuse the old candidates.
    let previous = library.frame().unwrap();
    let failed = released(submit(&library, "refresh", "", None)).unwrap();
    assert!(!deliver(&library, failed));
    assert!(Arc::ptr_eq(&previous, &library.frame().unwrap()));
}

#[test]
fn explicit_cancellation_rejects_an_already_queued_wakeup() {
    let fixture = Fixture::new();
    let library = Library::default();
    let generation = released(fixture.submit(&library, "refresh", "")).unwrap();
    library.cancel();
    library.state.borrow_mut().cancel();
    assert!(!deliver(&library, generation));
    assert!(library.frame().is_none());
    let restarted = released(fixture.submit(&library, "refresh", "")).unwrap();
    assert!(deliver(&library, restarted));
}

#[test]
fn closing_during_filter_delay_drops_ignored_and_pending_completions() {
    let fixture = Fixture::new();
    let library = Rc::new(Library::default());
    // Keep the worker busy so this test does not race the debounce clock.
    let (started, entered) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    assert!(library.queue.submit(Duration::ZERO, move |_| {
        let _ = started.send(());
        let _ = gate.recv_timeout(LIMIT);
    }));
    entered.recv_timeout(LIMIT).unwrap();
    let replaced = fixture.submit(&library, "filter", "");
    let delayed = fixture.submit(&library, "filter", "");
    assert_eq!(released(replaced), None);
    let inbox = library.pending.clone();
    let generation = inbox.lock().unwrap().generation.unwrap();
    assert_eq!(released(fixture.submit(&library, "older", "")), None);
    assert_eq!(inbox.lock().unwrap().generation, Some(generation));
    library.close_page();
    drop(library);
    assert_eq!(released(delayed), None);
    assert!(inbox.lock().unwrap().generation.is_none());
    resume.send(()).unwrap();
}

#[test]
fn escaped_limit_size_imports_page_in_both_directions_and_reopen_with_full_text() {
    use crate::{pages::delivery::ActiveSource, workspace::DesktopWorkspace};
    let mut fixture = Fixture::new();
    let path = fixture.root.join("sample.txt");
    let sample = |suffix: &str| format!("A\n{}", suffix.repeat(4 * 1024 * 1024 - 2));
    let plain = sample("!");
    let escaped = sample("\\");
    let import = |text: &str| {
        std::fs::write(&path, text).unwrap();
        let app = DesktopWorkspace::application().unwrap();
        let selection = app
            .tasks
            .reader()
            .unwrap()
            .import_confirmed_text_file(path.clone())
            .unwrap();
        let item = selection.single().unwrap();
        assert!(item.text() == Some(text));
        item.reference().id()
    };
    let check = |fixture: &Fixture, mode: &str, search: &str, id, text: &str, more, newer| {
        let library = DesktopWorkspace::library().unwrap();
        let generation = released(fixture.submit(&library, mode, search)).unwrap();
        assert!(deliver(&library, generation));
        let frame = library.frame().unwrap();
        assert_eq!(frame.cards.len(), 1);
        assert_eq!(Uuid::from_bytes(frame.cards[0].key), id);
        assert_eq!((frame.more, frame.newer), (more, newer));
        library.set_selection(Selection::single(Some(id)));
        let source = ActiveSource::selected(&library).unwrap();
        let selected = source.selection_job(None, None).unwrap()().unwrap();
        assert!(selected.single().unwrap().text() == Some(text));
    };
    let (first, middle, last) = {
        let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
        let last = import(&plain);
        let middle = import(&escaped);
        check(&fixture, "refresh", "", middle, &escaped, true, false);
        check(&fixture, "older", "", last, &plain, false, true);
        (import("first"), middle, last)
    };
    std::fs::remove_file(&path).unwrap();
    fixture.live.take();
    fixture.live = Some(Live::open(&fixture.root, false, 1 << 20).unwrap());
    let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
    check(&fixture, "refresh", "", first, "first", true, false);
    check(&fixture, "older", "", middle, &escaped, true, true);
    check(&fixture, "older", "", last, &plain, false, true);
    check(&fixture, "newer", "", middle, &escaped, true, true);
    check(&fixture, "newer", "", first, "first", true, false);
    check(&fixture, "filter", "A", middle, &escaped, true, false);
    check(&fixture, "older", "A", last, &plain, false, true);
}

#[test]
fn paging_uses_the_live_revision_and_rebuilds_after_writes() {
    let fixture = Fixture::new();
    let library = Library::default();
    fixture.insert(1, 102);
    let query = |mode| {
        let generation = released(fixture.submit(&library, mode, "  测试 live ")).unwrap();
        assert!(deliver(&library, generation));
        library.frame().unwrap()
    };
    let first = query("refresh");
    assert_eq!(first.cards.len(), 100);
    assert_eq!(library.page_status(), (false, true, false));
    let tail = query("older");
    assert_eq!(tail.cards.len(), 2);
    assert!(
        tail.cards
            .iter()
            .all(|card| !first.positions.contains_key(&card.key))
    );
    assert_eq!(library.page_status(), (false, false, true));
    let back = query("newer");
    assert!(
        back.cards
            .iter()
            .map(|c| c.key)
            .eq(first.cards.iter().map(|c| c.key))
    );
    assert_eq!(library.page_status(), (false, true, false));
    let _ = query("filter");
    fixture.insert(103, 103);
    let updated = query("older");
    assert_eq!(updated.cards.len(), 100);
    assert_eq!(updated.cards[0].key, *Uuid::from_u128(103).as_bytes());
}

#[test]
fn batch_freezes_visible_order_and_never_applies_late_work_to_a_new_sheet() {
    use crate::workspace::DesktopWorkspace;
    use andthen_core::browse::navigation::Selection;
    use serde_json::json;
    let fixture = Fixture::new();
    fixture.insert(1, 3);
    let store = fixture.live.clone().unwrap();
    let _owner = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let library = &app.library;
    assert!(deliver(
        library,
        released(fixture.submit(library, "refresh", "")).unwrap()
    ));
    let ids = library
        .frame()
        .unwrap()
        .cards
        .iter()
        .map(|c| Uuid::from_bytes(c.key))
        .collect::<Vec<_>>();
    let choose = |chosen| {
        library.set_selection(Selection {
            chosen,
            focus: None,
            anchor: None,
        })
    };
    let open = || app.batch.prepare(crate::BrowserBatch::Tag, false);
    choose(vec![ids[0], Uuid::new_v4()]);
    assert!(open().is_none());
    choose(vec![ids[2], ids[0]]);
    let id = open().unwrap();
    assert!(!id.contains("测试") && app.batch.menu(&id).is_none());
    assert_eq!(
        app.batch.current(&app.removals),
        Some((id.clone(), "tag".into(), false))
    );
    let records = app.batch.view(&id).unwrap().records.unwrap();
    assert_eq!(
        records
            .iter()
            .map(|r| Uuid::parse_str(&r.id).unwrap())
            .collect::<Vec<_>>(),
        [ids[0], ids[2]]
    );
    choose(vec![ids[1]]);
    let submit = json!({"ids":[ids[2],ids[0]],"revision":"1","separator":"\n","tags":["设计"]});
    let command = |id: &str| app.batch.perform("batch.tag", id, submit.to_string());
    let plan = command(&id).unwrap();
    assert!(plan.choose.is_none() && !plan.reload);
    let first = app.batch.take_work(&id).unwrap();
    assert!(app.batch.take_work(&id).is_none());
    let result = first.execute().unwrap();
    assert_eq!(app.batch.finish_work(result), Some(true));
    assert!(app.batch.view(&id).unwrap().errors.is_empty());
    let next = app.batch.take_work(&id).unwrap();
    let result = next.execute().unwrap();
    app.batch.close_window();
    choose(vec![ids[2], ids[0]]);
    let new_id = open().unwrap();
    assert_ne!(new_id, id);
    assert!(command(&id).is_none());
    let id = new_id;
    assert_eq!(app.batch.finish_work(result), None);
    assert!(app.batch.view(&id).unwrap().complete.is_empty());
    command(&id).unwrap();
    let queued = app.batch.take_work(&id).unwrap();
    app.batch.close_window();
    assert!(queued.execute().is_none());
    let keys = ids
        .iter()
        .map(|k| k.to_string().to_uppercase())
        .collect::<Vec<_>>();
    let mut tags = Vec::new();
    store
        .read(|db, _| {
            db.browse(&keys, false, |index, item| {
                let body: serde_json::Value = serde_json::from_slice(item.body).unwrap();
                if body["tags"] == json!(["设计"]) {
                    tags.push(index);
                }
                Ok(())
            })
        })
        .unwrap();
    tags.sort_unstable();
    assert_eq!(tags, [0, 2]);
}

#[test]
fn committed_note_edit_is_shared_and_cannot_retarget_after_selection_changes() {
    use crate::pages::delivery::ActiveSource;
    use crate::workspace::{CatalogSession, DesktopWorkspace};
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let live = fixture.live.clone().unwrap();
    let _owner = DesktopWorkspace::isolated(live.clone());
    let generation = CatalogSession::new(live);
    let library = DesktopWorkspace::library().unwrap();
    let _observer = library.observe_test_notes(generation.token());
    library
        .state
        .borrow_mut()
        .apply(br#"{"op":"visit","section":"notes"}"#, &[])
        .unwrap();
    let read = || {
        let token = released(fixture.submit(&library, "refresh", "")).unwrap();
        assert!(deliver(&library, token));
    };
    read();
    let id = Uuid::from_u128(1);
    let key = id.to_string().to_ascii_uppercase();
    library.set_selection(Selection::single(Some(id)));
    let detail = || {
        library
            .detail("notes", Some(library.drafts()), false)
            .0
            .unwrap()
            .text
    };
    let initial = detail();
    let original = ActiveSource::freeze().unwrap();
    let typed: Arc<str> = "内容".repeat(1024).into();
    library.edit_note(&key, 1, initial.clone(), typed.clone());
    assert!(!original.is_current());
    let draft = ActiveSource::freeze().unwrap();
    let copy = crate::pages::delivery::TextJob::plan(id, &crate::BrowserEffect::Copy)
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&typed, &detail()));
    library.set_selection(Selection::single(Some(Uuid::from_u128(2))));
    library.edit_note(&key, 1, typed.clone(), "late".into());
    assert!(Arc::ptr_eq(
        &typed,
        &library.drafts().note(id).unwrap().text
    ));
    library.handle_note(id, &crate::BrowserEffect::SaveNote);
    assert!(library.drafts().note(id).is_none());
    library.set_selection(Selection::single(Some(id)));
    assert!(Arc::ptr_eq(&typed, &detail()));
    assert!(!original.is_current() && !draft.is_current());
    assert!(draft.is_selected());
    // Autosave retired the draft. The original copy still owns the exact text.
    let result = crate::workspace::jobs::runtime()
        .unwrap()
        .block_on(copy.execute(
            || true,
            |text| {
                assert_eq!(text, typed.as_ref());
                crate::input::output::Write::Published {
                    generation: 82,
                    application: None,
                }
            },
        ));
    assert!(matches!(
        result,
        Ok(crate::pages::delivery::TextEffect::Copied(
            crate::input::output::Receipt::Copied
        ))
    ));
    let saved = ActiveSource::freeze().unwrap();
    // The page still contains v1. A script requested now must see v2.
    let script = crate::pages::delivery::TextJob::plan(id, &crate::BrowserEffect::Script)
        .unwrap()
        .unwrap();
    assert!(script.load().is_ok());
    read();
    assert!(saved.is_current());
    assert_eq!(detail(), typed);
}

#[test]
fn application_refresh_respects_the_live_query_and_never_replaces_a_running_read() {
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let live = fixture.live.clone().unwrap();
    let library = Library::default();
    let task = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let read = released(fixture.submit(&library, "refresh", "测试 live")).unwrap();
    assert!(deliver(&library, read));
    let old = library.frame().unwrap();
    let selected = Uuid::from_u128(1);
    library.set_selection(Selection::single(Some(selected)));
    fixture.insert(3, 3);
    crate::notes::save_note(&live, "other text").unwrap();
    assert!(task.block_on(library.refresh_committed(live.clone())));
    let page = library.frame().unwrap();
    assert_eq!(old.cards.len(), 2);
    assert_eq!(page.cards.len(), 3);
    assert_eq!(library.selection().focus, Some(selected));
    let snapshot = library
        .frame()
        .expect("the published frame is still available");
    assert!(Arc::ptr_eq(&page, &snapshot));
    let newer = fixture.submit(&library, "filter", "other");
    assert!(!task.block_on(library.refresh_committed(live)));
    assert!(deliver(&library, released(newer).unwrap()));
    assert_eq!(library.frame().unwrap().cards.len(), 1);
}

#[test]
fn library_ai_keeps_material_in_rust_and_revalidates_the_selection_after_enqueue() {
    use crate::{
        ai::{directory, presenter},
        editor::menu::Projection,
        pages::delivery::ActiveSource,
        workspace::DesktopWorkspace,
    };
    use andthen_core::browse::navigation::Selection;
    thread_local! {
        static OPEN:RefCell<Option<presenter::Request>>=const{RefCell::new(None)};
    }
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let model = Uuid::new_v4();
    let settings = serde_json::json!({
        "services":[{"id":Uuid::new_v4(),"name":"test","address":"http://127.0.0.1:1/v1",
            "models":[{"id":model,"name":"text","contextCharacters":4096,"maxImages":0}]}],
        "language":"简体中文",
        "templates":andthen_core::actions::library::builtin_prompts().into_iter().map(crate::editor::Entry::from).collect::<Vec<_>>(),
        "defaultModelID":model
    });
    fixture
        .live
        .as_ref()
        .unwrap()
        .write(|db| db.set_preference("ai", "settings", &serde_json::to_vec(&settings).unwrap()))
        .unwrap();
    let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
    let app = DesktopWorkspace::application().unwrap();
    let library = &app.library;
    assert!(deliver(
        library,
        released(fixture.submit(library, "refresh", "")).unwrap()
    ));
    let _editor = app.editor();
    Projection::refresh_local();
    let menu = Projection::text(None);
    let select = |number| library.set_selection(Selection::single(Some(Uuid::from_u128(number))));
    let jobs = crate::workspace::jobs::bind();
    presenter::install(Some(presenter::Present {
        dismiss: || {},
        open: |request| OPEN.replace(Some(request)).is_none(),
    }));
    let execute = || {
        crate::workspace::jobs::runtime()
            .unwrap()
            .block_on(jobs.try_recv().unwrap())
    };
    select(1);
    let source = ActiveSource::freeze().unwrap();
    let submit = || {
        let read = source.selection_job(Some(0..6), None).unwrap();
        let source = source.clone();
        crate::workspace::jobs::task(async move {
            let selection = crate::workspace::jobs::runtime()
                .unwrap()
                .spawn_blocking(read)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(selection.single().unwrap().text(), Some("测试"));
            match menu.shortcut(Some("0:2"), &selection, false, || source.is_current()) {
                Some(crate::editor::menu::Launch::Action(choice, arguments)) => {
                    let app = DesktopWorkspace::application().unwrap();
                    app.tasks
                        .invoke(Uuid::new_v4(), &choice, arguments)
                        .map(|_| ())
                        .map_err(|err| format!("{err:?}"))
                }
                _ => Err("stale".to_string()),
            }
        })
    };
    assert!(submit());
    select(2);
    assert!(execute().is_err());
    assert!(OPEN.take().is_none());
    select(1);
    assert!(submit());
    execute().unwrap();
    let open = OPEN.take().unwrap();
    presenter::install(None);
    crate::workspace::jobs::shutdown();
    assert_eq!(open.arguments.as_ref().unwrap()["language"], "日语");
    assert!(open.template.is_some() && !open.offer);
    let scene = directory::launch(
        71,
        &open.ticket.to_string(),
        false,
        open.template,
        open.arguments,
        open.offer,
    )
    .unwrap();
    assert!(scene.tip && scene.choices.is_empty());
    directory::abandon(71);
}

#[test]
fn direct_navigation_owns_query_filters_selection_paging_and_rejects_retired_scopes() {
    use andthen_core::browse::navigation::Section;
    fn calendar(day: i32, upper: bool) -> f64 {
        match (day, upper) {
            (0, _) => 20260308.,
            // The fixture stores Unix seconds 1..102. The calendar port
            // returns reference seconds and a deliberately short local day.
            (20260308, false) => 100. - 978_307_200.,
            (20260308, true) => 100. + 23. * 3600. - 978_307_200.,
            _ => f64::NAN,
        }
    }
    let fixture = Fixture::new();
    fixture.insert(1, 102);
    let library = Library::default();
    library.local_dates(|_| Default::default(), calendar);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let wait = |mode| {
        let ticket = library
            .request_page(fixture.live.clone().unwrap(), mode, false)
            .unwrap()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(LIMIT, ticket.recv())
                .await
                .unwrap()
                .unwrap()
        })
    };
    let read = |mode| {
        let generation = wait(mode);
        assert!(library.accept_page(generation).unwrap().accepted);
        assert!(library.accept_page(generation).is_none());
    };
    library.visit(Section::Notes, None);
    read(Mode::Refresh);
    assert_eq!(library.page_status(), (false, true, false));
    read(Mode::Older);
    assert_eq!(library.frame().unwrap().cards.len(), 2);
    assert_eq!(library.page_status(), (false, false, true));
    read(Mode::Newer);
    assert_eq!(library.frame().unwrap().cards.len(), 100);
    let selection = Selection::single(Some(Uuid::from_u128(101)));
    library.set_selection(selection.clone());
    library.set_query("测试 live".into());
    let seed = library.filter_seed();
    assert_eq!(seed.today, "2026-03-08");
    assert_eq!(seed.values.start, seed.today);
    let mut values = seed.values;
    values.by_date = true;
    assert!(library.commit_filter("notes", &seed.scope, 1, values.clone()));
    assert!(!library.commit_filter("notes", &seed.scope, 1, values.clone()));
    read(Mode::Filter);
    assert_eq!(library.frame().unwrap().cards.len(), 3);
    assert_eq!(library.selection(), selection);
    assert_eq!(
        library
            .visible
            .borrow()
            .as_ref()
            .unwrap()
            .filter
            .read(Mode::Filter, false)
            .query
            .upper,
        82900. - 978_307_200.
    );
    let stale = wait(Mode::Refresh);
    library.visit(Section::Favorites, None);
    assert!(library.accept_page(stale).is_none());
    assert_eq!(library.selection(), Selection::default());
    library.visit(Section::Notes, None);
    assert_eq!(library.query(), "测试 live");
    assert_eq!(library.selection(), selection);
    assert!(library.filter_seed().values.by_date);
    assert!(!library.commit_filter("notes", &seed.scope, 2, values));
    library.visit(Section::Notes, Some(Uuid::from_u128(1)));
    read(Mode::Refresh);
    assert!(!library.restricted());
    assert_eq!(library.selection().focus, Some(Uuid::from_u128(1)));
}

fn exercise_unknown_library_copy(
    mut fixture: Fixture,
    source: Uuid,
    copy: impl FnOnce(&crate::workspace::Application, &Fixture),
) {
    use crate::{
        delivery::Outcome, operations::Capabilities, operations::Delivery, workspace::Application,
        workspace::DesktopWorkspace, workspace::jobs,
    };
    fn verify(app: &Application, source: Uuid) {
        let [item] = app.tasks.pending()[..] else {
            panic!("expected one unresolved clipboard write")
        };
        assert!(item.is_unknown());
        assert!(!item.can_retry());
        let caps = Capabilities {
            clipboard_write: true,
            library: true,
            ..Default::default()
        };
        assert!(app.tasks.retry_delivery(item, &caps).is_err());
        assert!(app.tasks.retry(item).is_err());
        app.store()
            .unwrap()
            .read(|db, _| {
                let pending = db.pending_deliveries()?;
                assert_eq!(pending.len(), 1);
                let delivery = &pending[0];
                assert_eq!(delivery.op, Delivery::Copy);
                assert_eq!(delivery.materials.len(), 1);
                assert_eq!(delivery.materials[0].source.id(), source);
                assert_eq!(delivery.outcome, Outcome::Unknown);
                assert_eq!(delivery.attempt, 1);
                assert_eq!(
                    db.delivery_steps(delivery.intent, 0, 1)?,
                    vec![Some(Outcome::Unknown)]
                );
                Ok(())
            })
            .unwrap();
    }

    {
        let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
        let app = DesktopWorkspace::application().unwrap();
        let lib = &app.library;
        assert!(deliver(
            lib,
            released(fixture.submit(lib, "refresh", "")).unwrap()
        ));
        copy(&app, &fixture);
        let deadline = std::time::Instant::now() + LIMIT;
        while app.tasks.pending().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(3));
        }
        verify(&app, source);
    }
    fixture.live.take();
    for _ in 0..2 {
        let store = Live::open(&fixture.root, true, 1 << 20).unwrap();
        let _desktop = DesktopWorkspace::isolated(store);
        let app = DesktopWorkspace::application().unwrap();
        let queue = jobs::bind();
        app.tasks.listen(true);
        // pending() drains notices here instead of running the GUI event loop.
        let _listener = queue.try_recv().unwrap();
        jobs::drive(queue.try_recv().unwrap()).unwrap();
        jobs::shutdown();
        verify(&app, source);
    }
}

#[test]
fn unknown_library_copy_cannot_be_retried_even_after_reopening() {
    use crate::{
        BrowserEffect,
        input::{
            monitor::NativeSnapshot,
            output::{Layout, NativeWrite, Receipt, Write},
        },
        pages::delivery::{TextEffect, TextJob},
        workspace::jobs,
    };
    let fixture = Fixture::new();
    fixture.insert(1, 1);
    let mut writes = 0;
    exercise_unknown_library_copy(fixture, Uuid::from_u128(1), |_, _| {
        let job = TextJob::plan(Uuid::from_u128(1), &BrowserEffect::Copy)
            .unwrap()
            .unwrap();
        let effect = jobs::runtime().unwrap().block_on(job.execute(
            || true,
            |text| {
                writes += 1;
                let expected = Layout::Mac
                    .positions(&[NativeSnapshot::plain(text.to_owned())])
                    .unwrap();
                // writeObjects returned false after taking ownership of the board.
                let result = NativeWrite::Written {
                    generation: 105,
                    application: Some("org.example.test".into()),
                    positions: vec![],
                }
                .settle(&expected);
                assert!(matches!(result, Write::Unknown(105)));
                result
            },
        ));
        assert!(matches!(effect, Ok(TextEffect::Copied(Receipt::Unknown))));
    });
    assert_eq!(writes, 1);
}

#[test]
fn screenshot_card_copy_rechecks_deletion_and_repairs_only_the_unknown_receipt() {
    use crate::{
        BrowserEffect, content::Origin, content::Representation, images::publication::Render,
        input::output::Receipt, input::output::Write, operations::Capabilities,
        pages::delivery::media::Work, workspace::jobs,
    };
    let fixture = Fixture::new();
    let id = Uuid::new_v4();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(3, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let mut render = Render::import(
        id.to_string().to_ascii_uppercase(),
        "截图".into(),
        "3 × 4 px".into(),
        &png,
        &png,
    );
    render.origin = Origin::Screenshot;
    let saved = render
        .publish(fixture.live.as_ref().unwrap())
        .unwrap()
        .record;
    let mut writes = 0;
    exercise_unknown_library_copy(fixture, id, |app, fixture| {
        let ready = || {
            Work::plan(id, &BrowserEffect::Copy)
                .unwrap()
                .load(true, |_, _| unreachable!(), |_| unreachable!())
                .unwrap()
        };
        let runtime = jobs::runtime().unwrap();
        let stale = ready();
        let deleting = app.tasks.before_delete(&[id]).unwrap();
        assert!(
            runtime
                .block_on(stale.copy(true, |_| panic!("suspended screenshot reached clipboard")))
                .is_err()
        );
        assert!(app.tasks.pending().is_empty());
        drop(deleting);

        // Lose the library after the durable intent, before the receipt is saved.
        let away = fixture.root.with_extension("offline");
        let receipt = runtime.block_on(ready().copy(true, |item| {
            assert_eq!(item.composite, png);
            assert_eq!(item.version, saved.version);
            writes += 1;
            std::fs::rename(&fixture.root, &away).unwrap();
            Write::Unknown(5)
        }));
        let deadline = std::time::Instant::now() + LIMIT;
        while app.tasks.pending().is_empty() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(3));
        }
        std::fs::rename(away, &fixture.root).unwrap();
        assert!(matches!(receipt, Ok(Receipt::Unknown)));
        let [repair] = app.tasks.pending()[..] else {
            panic!("expected one outstanding receipt")
        };
        assert!(repair.is_receipt());
        let caps = Capabilities {
            clipboard_write: true,
            ..Default::default()
        };
        assert!(app.tasks.retry_delivery(repair, &caps).is_err());
        app.store()
            .unwrap()
            .read(|db, _| {
                let pending = db.pending_deliveries()?;
                let delivery = &pending[0];
                assert_eq!(
                    delivery.materials[0].representation,
                    Representation::RenderedImage
                );
                assert_eq!(db.delivery_steps(delivery.intent, 0, 1)?, vec![None]);
                Ok(())
            })
            .unwrap();
        assert!(app.tasks.retry(repair).unwrap().is_none());
    });
    assert_eq!(writes, 1);
}

#[test]
fn saved_file_card_copies_in_order_and_rejects_a_replaced_member() {
    use crate::{
        BrowserEffect, input::monitor::NativeSnapshot, input::output::Receipt,
        input::output::Write, operations::Builtin, operations::OperationId,
        pages::delivery::media::Work, workspace::DesktopWorkspace, workspace::jobs,
    };
    use std::fs;

    let fixture = Fixture::new();
    let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
    let app = DesktopWorkspace::application().unwrap();
    let paths = ["z.txt", "a.txt"].map(|name| {
        let path = fixture.root.join(name);
        fs::write(&path, name).unwrap();
        path.to_str().unwrap().to_owned()
    });
    let tasks = &app.tasks;
    let files = tasks
        .reader()
        .unwrap()
        .preview(NativeSnapshot::Files {
            paths: paths.to_vec(),
            describe: |_| None,
        })
        .unwrap();
    let save = tasks
        .menu(&files)
        .into_iter()
        .find(|c| c.offer.id == OperationId::Builtin(Builtin::SaveSelected))
        .unwrap();
    let queue = jobs::bind();
    let ticket = tasks
        .invoke(Uuid::new_v4(), &save, Default::default())
        .unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let runtime = jobs::runtime().unwrap();
    let saved = runtime.block_on(ticket.results()).unwrap();
    jobs::shutdown();
    let id = saved.single().unwrap().reference().id();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let frame = lib.frame().unwrap();
    let card = frame.lookup(id).unwrap();
    assert_eq!(card.kind, "content");
    assert!(card.files);
    let ready = || {
        Work::plan(id, &BrowserEffect::Copy)
            .unwrap()
            .load(true, |_, _| unreachable!(), |_| unreachable!())
            .unwrap()
    };
    let mut writes = 0;
    let copied = runtime.block_on(ready().copy(true, |item| {
        assert_eq!(item.files, paths);
        assert!(item.text.is_none());
        writes += 1;
        Write::Published {
            generation: 7,
            application: None,
        }
    }));
    assert!(matches!(copied, Ok(Receipt::Copied)));
    assert_eq!(writes, 1);

    let stale = ready();
    fs::rename(&paths[1], fixture.root.join("original")).unwrap();
    fs::write(&paths[1], b"replacement").unwrap();
    assert!(
        runtime
            .block_on(stale.copy(true, |_| panic!("replaced file reached clipboard")))
            .is_err()
    );
}

#[test]
fn library_keeps_plain_copies_qr_and_note_conversion_out_of_the_native_record_bridge() {
    use crate::{
        BrowserEffect,
        input::{archive::Content, output::Write, paste::native},
        pages::delivery::{HistoryCopy, TextEffect, TextJob},
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let owner = Content {
        text: " 复用原文🫠\n",
        rich: Some(b"native rtf"),
        ..Default::default()
    }
    .publish(&store)
    .unwrap();
    let id = Uuid::parse_str(&owner).unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let plan = |effect| TextJob::plan(id, &effect);
    assert!(
        plan(BrowserEffect::Copy).is_none(),
        "rich data must go to the native writer"
    );
    let load = |effect| plan(effect).unwrap().unwrap();
    let runtime = crate::workspace::jobs::runtime().unwrap();
    assert!(plan(BrowserEffect::CopyPlain).is_none());
    thread_local! { static COPIES: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
    native::install(native::Board {
        bitmap: None,
        png: |_| panic!(),
        generation: || 104,
        readable: |_| true,
        copied: || {},
        write: |output, _, _| {
            assert_eq!(output.text.as_deref(), Some(" 复用原文🫠\n"));
            assert!(output.rich.is_none() && output.app.is_none());
            COPIES.set(COPIES.get() + 1);
            Write::Published {
                generation: 105,
                application: None,
            }
        },
        group: |_, _, _| panic!(),
    });
    let replay = || HistoryCopy::plan(id, &BrowserEffect::CopyPlain, None).unwrap();
    runtime.block_on(replay().execute(|| true)).unwrap();
    assert_eq!(COPIES.get(), 1);
    assert!(
        matches!(runtime.block_on(load(BrowserEffect::Qr).execute(||true, |_|unreachable!())),Ok(TextEffect::Qr(text)) if text.single().unwrap().text()==Some(" 复用原文🫠\n"))
    );
    assert!(!lib.transferring());
    let write = plan(BrowserEffect::AsNote).unwrap().unwrap();
    assert!(lib.transferring());
    let jobs = crate::workspace::jobs::bind();
    let Ok(TextEffect::Saving(receipt)) =
        runtime.block_on(write.execute(|| false, |_| unreachable!()))
    else {
        panic!()
    };
    assert!(!lib.transferring());
    crate::workspace::jobs::runtime()
        .unwrap()
        .block_on(jobs.try_recv().unwrap())
        .unwrap();
    let result = crate::workspace::jobs::runtime()
        .unwrap()
        .block_on(receipt.results())
        .unwrap();
    assert!(result.single().unwrap().writable_note());
    crate::workspace::jobs::shutdown();
    let late = replay();
    lib.visit(andthen_core::browse::navigation::Section::Notes, None);
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let frame = lib.frame().unwrap();
    assert_eq!(frame.cards.len(), 1);
    assert_eq!(frame.cards[0].kind, "note");
    assert!(runtime.block_on(late.execute(|| true)).is_err());
    assert_eq!(COPIES.get(), 1);
}

#[test]
fn merge_only_uses_submitted_rows_and_the_selected_utf8_fragment() {
    use crate::{BrowserBatch, ai::presenter, workspace::DesktopWorkspace};
    use andthen_core::browse::{batch::Submission, navigation::Selection};
    let fixture = Fixture::new();
    fixture.insert(1, 3);
    let store = fixture.live.as_ref().unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let ids = [1, 2, 3].map(Uuid::from_u128);
    lib.set_selection(Selection {
        chosen: ids.to_vec(),
        focus: None,
        anchor: None,
    });
    let id = app.batch.prepare(BrowserBatch::Merge, false).unwrap();
    let payload = Submission {
        ids: ids[..2].to_vec(),
        revision: "1".into(),
        separator: "\n".into(),
        command: Some("ai".into()),
        ..Default::default()
    };
    // The first row is in the preview and the third has been removed.
    // Neither source is needed after the sheet has frozen its rows.
    store
        .publish_record(false, |repo| {
            repo.remove(&[ids[0], ids[2]].map(|id| id.to_string().to_uppercase()))
        })
        .unwrap();
    let preview = "测试 Ｌｉｖｅ-1\n测试 Ｌｉｖｅ-2";
    let submit = |op, text, range| {
        app.batch
            .submit(op, &id, Some(payload.clone()), Some((text, range)))
            .unwrap()
    };
    let input = submit("batch.copy", preview, 0..6).copy.unwrap();
    assert_eq!(input.single().unwrap().text(), Some("测试"));
    assert!(submit("batch.copy", preview, 1..6).copy.is_none());
    assert!(submit("batch.copy", "different", 0..6).copy.is_none());
    let mut wrong = payload.clone();
    wrong.ids.reverse();
    assert!(
        app.batch
            .submit("batch.copy", &id, Some(wrong), None)
            .is_none()
    );
    let mut stale = payload.clone();
    stale.revision = "0".into();
    assert!(
        app.batch
            .submit("batch.copy", &id, Some(stale), None)
            .is_none()
    );

    thread_local! {static ROUTED: RefCell<Option<String>> = const {RefCell::new(None)};}
    presenter::install(Some(presenter::Present {
        dismiss: || {},
        open: |request| {
            let staged = DesktopWorkspace::application()
                .unwrap()
                .conversations
                .take_staged_input(request.ticket)
                .unwrap();
            assert_eq!(
                staged.selection.unwrap().single().unwrap().text(),
                Some("测试")
            );
            ROUTED.replace(staged.text);
            true
        },
    }));
    assert!(!submit("batch.follow", preview, 1..6).closed);
    assert!(ROUTED.take().is_none());
    let accepted = submit("batch.follow", preview, 0..6);
    presenter::install(None);
    assert!(accepted.closed);
    assert_eq!(ROUTED.take().as_deref(), Some("测试"));
}

#[test]
fn merge_preserves_the_preview_order_and_revokes_replaced_action_menus() {
    use crate::{BrowserBatch, editor::menu::Projection, workspace::DesktopWorkspace};
    use andthen_core::browse::navigation::Selection;
    use serde_json::json;
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let _desktop = DesktopWorkspace::isolated(fixture.live.clone().unwrap());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
    lib.set_selection(Selection {
        chosen: ids.to_vec(),
        focus: None,
        anchor: None,
    });
    let editor = app.editor();
    assert!(editor.prepare_local(false));
    Projection::refresh_local();
    let id = app.batch.prepare(BrowserBatch::Merge, false).unwrap();
    let menu = app.batch.menu(&id).unwrap();
    let (_, option) = menu.selected("0:2").unwrap();
    assert_eq!(option.overrides.unwrap()["language"], "日语");
    for invalid in ["0", "0:99999", "0:1:2", "99999", "-1", ""] {
        assert!(menu.selected(invalid).is_none());
    }
    let send = |op| {
        app.batch
            .perform(
                op,
                &id,
                json!({"ids":ids,"revision":"1","separator":"\n","tags":[],"command":"0:2"})
                    .to_string(),
            )
            .unwrap()
    };
    let result = send("batch.copy");
    assert_eq!(
        result.copy.as_ref().and_then(|s| s.single()?.text()),
        Some("测试 Ｌｉｖｅ-1\n测试 Ｌｉｖｅ-2")
    );
    assert!(result.choose.is_none());
    let first = result.copy.unwrap();
    Projection::refresh_local();
    let Some(crate::editor::menu::Launch::Action(_, arguments)) =
        menu.shortcut(Some("0:2"), &first, false, || true)
    else {
        panic!("a refresh must keep the original translation option");
    };
    assert_eq!(arguments["language"], "日语");
    // No refresh yet. An unrelated write must not retire this exact preview.
    fixture.insert(3, 3);
    let repeated = send("batch.copy").copy.unwrap();
    assert!(first.same_instance(&repeated));
    lib.set_selection(Selection::single(Some(ids[1])));
    assert!(first.same_instance(&send("batch.copy").copy.unwrap()));
    editor.edit_local(
        crate::Command {
            op: "action.move",
            id: &editor.view().id,
            value: "down",
        },
        |_, _| panic!(),
    );
    assert!(menu.selected("0:2").is_none());
    let refused = send("batch.follow");
    assert!(refused.choose.is_none() && refused.copy.is_none());
    assert!(app.batch.view(&id).unwrap().message.contains("重新选择"));
    fixture
        .live
        .as_ref()
        .unwrap()
        .publish_record(false, |repo| {
            repo.remove(&[ids[0].to_string().to_ascii_uppercase()])
        })
        .unwrap();
    assert!(first.same_instance(&send("batch.copy").copy.unwrap()));
    let closed = send("batch.manage");
    assert!(closed.manage);
    assert!(app.batch.menu(&id).is_none());
}

#[test]
fn review_only_commits_the_frozen_selection_after_its_own_page_has_loaded() {
    use crate::{
        input::archive::Content,
        removal::{Applied, Issue},
        workspace::DesktopWorkspace,
    };
    use andthen_core::browse::navigation::Selection;
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let store = fixture.live.clone().unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    lib.set_selection(Selection::single(Some(first)));
    let id = app.present_removal(None);
    lib.set_selection(Selection::single(Some(second)));
    assert!(matches!(app.confirm_removal(&id), Applied::Changed(_)));
    assert_eq!(lib.selection().focus, Some(second));
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    assert_eq!(lib.chosen_ids(), Some(vec![second.into_bytes()]));
    assert_eq!(lib.frame().unwrap().positions.len(), 1);

    let copy = || {
        Content {
            text: "清空时的重复复制",
            ..Default::default()
        }
        .publish(&store)
        .unwrap()
    };
    let owner = copy();
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    lib.set_selection(Selection::single(Some(owner.parse().unwrap())));
    let stale_single = app.present_removal(None);
    assert_eq!(copy(), owner);
    assert!(matches!(
        app.confirm_removal(&stale_single),
        Applied::Failed(Issue::Changed)
    ));
    let stale = app.present_removal(Some("clipboard"));
    assert_eq!(copy(), owner);
    assert!(matches!(
        app.confirm_removal(&stale),
        Applied::Failed(Issue::Changed)
    ));
    let cancel = app.present_removal(Some("clipboard"));
    let decision = app
        .batch
        .perform("batch.cancel", &cancel, String::new())
        .unwrap()
        .review
        .unwrap();
    assert!(matches!(app.removals.decide(decision), Applied::Project));
    assert!(app.batch.current(&app.removals).is_none());
    let current = app.present_removal(Some("clipboard"));
    assert!(matches!(app.confirm_removal(&current), Applied::Changed(_)));
    assert!(matches!(
        app.removals.request(Some("clipboard")),
        Applied::Failed(Issue::Empty)
    ));
}

#[test]
fn inspector_owns_the_copy_cursor_and_pending_fields_across_selection_changes() {
    use crate::{
        input::archive::Content,
        inspector::Update,
        library::{Effect, Work},
        workspace::DesktopWorkspace,
    };
    use andthen_core::browse::drafts::InspectorField::{Comment, Tags};
    let fixture = Fixture::new();
    fixture.insert(1, 1);
    let store = fixture.live.clone().unwrap();
    let content = Content {
        text: "同一段文字",
        ..Default::default()
    };
    let first = crate::library::new_record_id();
    let id = content.save(&store, first.clone(), 10.).unwrap();
    assert_eq!(
        content
            .save(&store, crate::library::new_record_id(), 20.)
            .unwrap(),
        id
    );
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let lib = DesktopWorkspace::library().unwrap();
    let load = || {
        assert!(deliver(
            &lib,
            released(fixture.submit(&lib, "refresh", "")).unwrap()
        ))
    };
    load();
    let key = Uuid::parse_str(&id).unwrap();
    lib.reveal_inspector(key);
    assert!(lib.inspector_view(false).unwrap().controls.requested);
    let (tx, rx) = mpsc::channel();
    lib.read_inspector(&id, |d| format!("{d}"), move || tx.send(()).unwrap());
    rx.recv_timeout(LIMIT).unwrap();
    let controls = lib.inspector_view(false).unwrap().controls;
    assert_eq!(controls.events.len(), 2);
    assert_eq!(controls.events[1].id(), first);
    assert_eq!(lib.command_inspector("inspector.loaded", &id, "42"), None);
    assert_eq!(
        lib.command_inspector("inspector.select", &id, "forged"),
        None
    );
    assert_eq!(lib.command_inspector("inspector.more", &id, ""), None);
    assert_eq!(
        lib.command_inspector("inspector.select", &id, &first),
        Some(Update::Project)
    );
    assert_eq!(lib.inspection(None).unwrap().selected, first);
    let app = DesktopWorkspace::application().unwrap();
    let edit = |field, base: &str, text: &str| {
        app.resolve_library(
            Work::EditInspector {
                id: id.clone(),
                field,
                base: base.into(),
                text: text.into(),
            },
            false,
        )
    };
    assert!(matches!(edit(Comment, "", "保留"), Some(Effect::Project)));
    assert!(matches!(
        edit(Comment, "保留", "保留草稿"),
        Some(Effect::Project)
    ));
    assert!(edit(Comment, "保留", "迟到").is_none());
    assert!(matches!(edit(Tags, "", "甲,乙"), Some(Effect::Project)));
    assert!(lib.inspection(Some(lib.drafts())).unwrap().dirty);
    lib.reveal_inspector(Uuid::from_u128(1));
    assert!(edit(Comment, "保留草稿", "迟到").is_none());
    assert!(lib.inspector_view(true).is_some());
    assert_eq!(lib.command_inspector("inspector.save", &id, ""), None);
    lib.reveal_inspector(key);
    assert!(lib.inspector_view(false).is_some());
    assert_eq!(
        lib.inspection(Some(lib.drafts())).unwrap().comment,
        "保留草稿"
    );
    assert_eq!(lib.inspection(Some(lib.drafts())).unwrap().tags, "甲,乙");
    assert_eq!(
        lib.command_inspector("inspector.save", &id, ""),
        Some(Update::Reload)
    );
    load();
    assert_eq!(lib.inspection(None).unwrap().comment, "保留草稿");
    assert_eq!(lib.inspection(None).unwrap().tags, "甲，乙");
    assert!(!lib.inspection(Some(lib.drafts())).unwrap().dirty);
    assert!(lib.inspector_view(false).is_some());
    assert!(matches!(
        edit(Comment, "保留草稿", ""),
        Some(Effect::Project)
    ));
    assert_eq!(lib.inspection(Some(lib.drafts())).unwrap().comment, "");
    assert!(matches!(
        edit(Comment, "", "保留草稿"),
        Some(Effect::Project)
    ));
    assert!(!lib.inspection(Some(lib.drafts())).unwrap().dirty);
    content
        .save(&store, crate::library::new_record_id(), 30.)
        .unwrap();
    load();
    assert_eq!(lib.command_inspector("inspector.reset", &id, ""), None);
    assert!(lib.inspector_view(false).unwrap().controls.requested);
    assert_eq!(
        lib.command_inspector("inspector.reset", &id, ""),
        Some(Update::Project)
    );
    assert_eq!(
        lib.command_inspector("inspector.close", &id, ""),
        Some(Update::Project)
    );
    assert!(edit(Tags, "甲，乙", "迟到").is_none());
    assert!(!lib.inspection(Some(lib.drafts())).unwrap().dirty);
}

#[test]
fn inspector_requires_an_online_picture_before_starting_recognition() {
    use crate::{
        images::publication::Render, inspector::Update, pages::delivery::ActiveSource,
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let id = crate::library::new_record_id();
    let key = id.parse().unwrap();
    Render::import(
        id.clone(),
        "sample".into(),
        "1 × 1 px".into(),
        b"pixels",
        b"thumb",
    )
    .publish(&store)
    .unwrap();
    let _desktop = DesktopWorkspace::isolated(store);
    let lib = DesktopWorkspace::library().unwrap();
    let load = || {
        assert!(deliver(
            &lib,
            released(fixture.submit(&lib, "refresh", "")).unwrap()
        ));
        lib.reveal_inspector(key);
        assert!(ActiveSource::toolbar(&lib).is_none());
        lib.inspector_view(true).unwrap()
    };
    assert!(load().offline.is_empty());
    assert_eq!(
        lib.command_inspector("inspector.recognize", &id, ""),
        Some(Update::Recognize(key))
    );
    let volume = fixture.root.join("Images-0001.sqlite");
    let away = fixture.root.join("detached.sqlite");
    std::fs::rename(&volume, &away).unwrap();
    assert!(!load().offline.is_empty());
    assert_eq!(lib.command_inspector("inspector.recognize", &id, ""), None);
    std::fs::rename(&away, &volume).unwrap();
    assert!(load().offline.is_empty());
}

#[test]
fn gallery_only_delivers_the_live_frame_and_never_reuses_pixels_from_an_old_selection() {
    use crate::{
        images::publication::Render,
        pages::preview::{Effect, Pixels},
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let ids = [
        crate::library::new_record_id(),
        crate::library::new_record_id(),
    ];
    for (i, id) in ids.iter().enumerate() {
        Render::import(
            id.clone(),
            "预览.png".into(),
            "1×1".into(),
            &[i as u8],
            b"preview",
        )
        .publish(&store)
        .unwrap();
    }
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let lib = DesktopWorkspace::library().unwrap();
    assert!(deliver(
        &lib,
        released(fixture.submit(&lib, "refresh", "")).unwrap()
    ));
    let decode = |bytes: &[u8], limit: u32, original: bool| {
        assert_eq!(limit, 2048);
        assert!(original);
        Some(Pixels {
            width: 1,
            height: 1,
            bgra: vec![bytes[0], 0, 0, 255],
        })
    };
    let show = |id: &str| {
        let (tx, rx) = mpsc::channel();
        let waiting = lib
            .display_preview(id, 1700., decode, move || tx.send(()).unwrap())
            .unwrap();
        assert!(waiting.started && waiting.loading && waiting.pixels.is_none());
        assert!(lib.preview_action("preview.pin", id, "0").is_none());
        rx.recv_timeout(LIMIT).unwrap();
        lib.display_preview(id, 1700., decode, || panic!("unexpected second decode"))
            .unwrap()
    };
    lib.open_preview(ids[0].parse().unwrap());
    use crate::pages::probe::Hint;
    let Hint::Inspect(ticket) = lib.code_hint() else {
        panic!("missing scan request")
    };
    let input = lib.probe_reader(ticket).unwrap()().unwrap();
    input
        .recognize(|pixels, markup| {
            assert_eq!(pixels.as_ref(), &[0]);
            assert!(markup.is_none());
        })
        .unwrap();
    assert!(input.validate());
    assert!(matches!(lib.code_hint(), Hint::Idle));
    let first = show(&ids[0]);
    assert_eq!(first.pixels.unwrap().bgra, [0, 0, 0, 255]);
    let receipt = first.frame.to_string();
    assert_eq!(
        lib.preview_action("preview.export", &ids[0], &receipt),
        Some(Effect::Export)
    );
    assert_eq!(
        lib.preview_action("preview.next", &ids[0], &receipt),
        Some(Effect::Project)
    );
    assert_eq!(lib.preview_card().unwrap().id, ids[1]);
    assert!(input.recognize(|_, _| panic!("stale image")).is_none());
    assert!(!lib.mark_code(input));
    let Hint::Inspect(next) = lib.code_hint() else {
        panic!("no scan after navigating")
    };
    assert!(lib.mark_code(lib.probe_reader(next).unwrap()().unwrap()));
    assert!(matches!(lib.code_hint(), Hint::Detected(id) if id == ids[1]));
    let second = show(&ids[1]);
    assert_ne!(first.frame, second.frame);
    assert_eq!(second.pixels.unwrap().bgra, [1, 0, 0, 255]);
    assert!(
        lib.preview_action("preview.copy", &ids[1], &receipt)
            .is_none()
    );
    assert!(
        lib.preview_action("preview.copy", &ids[0], &receipt)
            .is_none()
    );
    lib.close_page();
    assert!(!lib.probe_active(next));
    assert!(lib.preview_card().is_none());
}

#[test]
fn library_code_probe_uses_the_selected_copy_seal_and_rechecks_before_dispatch() {
    use crate::{
        capture::recognition::Still,
        input::archive::{Content, encode_seal},
        pages::{delivery::media::Work, probe::Hint},
        workspace::DesktopWorkspace,
    };
    use andthen_core::browse::navigation::{CopyRef, DateBits};
    let fixture = Fixture::new();
    let live = fixture.live.as_ref().unwrap();
    let _desktop = DesktopWorkspace::isolated(live.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    let [left, right] =
        [0., 0.6].map(|x| encode_seal(&[andthen_core::Rect::new(x, 0., 0.3, 0.4)]).unwrap());
    let save = |seal: &[u8], stamp| {
        let event = Uuid::new_v4();
        let owner = Content {
            image: Some(b"same pixels"),
            masks: Some(seal),
            ..Default::default()
        }
        .save(live, event.to_string().to_ascii_uppercase(), stamp)
        .unwrap();
        (owner.parse::<Uuid>().unwrap(), event)
    };
    let (owner, first) = save(&left, 1_000_000_000.);
    assert_eq!(save(&right, 1_000_000_001.).0, owner);
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    lib.reveal_inspector(owner);
    let probe = || {
        let Hint::Inspect(token) = lib.code_hint() else {
            panic!("missing probe")
        };
        lib.probe_reader(token).unwrap()().unwrap()
    };
    let latest = probe();
    latest
        .recognize(|_, seal| assert_eq!(seal.as_deref(), Some(right.as_slice())))
        .unwrap();
    lib.choose_event(
        owner,
        Some(CopyRef {
            id: owner,
            event: first,
            date: DateBits((1_000_000_000_f64 - 978_307_200.).to_bits()),
            app: None,
            url: None,
            format: Some("图片".into()),
        }),
    );
    assert!(latest.recognize(|_, _| panic!("changed event")).is_none());
    assert!(!lib.mark_code(latest));
    let earlier = probe();
    let output = Work::plan(owner, &crate::BrowserEffect::Qr)
        .unwrap()
        .load(true, |_, marks| Some(marks.to_vec()), |_| unreachable!())
        .unwrap()
        .finish(true)
        .unwrap();
    let manual = Still::library(output).unwrap();
    {
        let _pending = app.tasks.before_delete(&[owner]).unwrap();
        assert!(
            earlier
                .recognize(|_, _| panic!("pending deletion"))
                .is_none()
        );
        assert!(
            manual
                .recognize(|_, _| panic!("pending deletion"))
                .is_none()
        );
    }
    let check = |bytes: Arc<[u8]>, seal: Option<Arc<[u8]>>| {
        assert_eq!(bytes.as_ref(), b"same pixels");
        assert_eq!(seal.as_deref(), Some(left.as_slice()));
    };
    earlier.recognize(check).unwrap();
    manual.recognize(check).unwrap();
    assert!(earlier.validate());
    lib.choose_event(owner, None);
    assert!(earlier.recognize(|_, _| panic!("changed event")).is_none());
    assert!(!lib.mark_code(earlier));
    assert!(lib.mark_code(probe()));
    assert!(matches!(lib.code_hint(), Hint::Detected(_)));
    lib.set_selection(Selection::single(None));
    assert!(matches!(lib.code_hint(), Hint::Cancel));
}

#[test]
fn typed_batch_picker_rejects_stale_answers_and_replaced_export_directories() {
    use crate::{BrowserBatch, images::publication::Render, workspace::DesktopWorkspace};
    use andthen_core::browse::navigation::Selection;
    use image::ImageEncoder;
    use std::fs;
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for (i, id) in ids.iter().enumerate() {
        let mut png = vec![];
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[i as u8, 2, 3, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        Render::import(
            id.to_string().to_ascii_uppercase(),
            "image.png".into(),
            "1×1".into(),
            &png,
            b"thumbnail",
        )
        .publish(&store)
        .unwrap();
    }
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    lib.set_selection(Selection {
        chosen: ids.to_vec(),
        focus: None,
        anchor: None,
    });
    let id = app.batch.prepare(BrowserBatch::Export, false).unwrap();
    let perform = |op| {
        let confirmation = app.batch.view(&id).unwrap().confirmation;
        app.batch
            .perform(
                op,
                &id,
                serde_json::json!({"confirmation":confirmation,"ids": ids,"revision":"1","separator":"\n","tags":[]})
                    .to_string(),
            )
            .unwrap()
    };
    let drive = || {
        let mut work = app.batch.take_work(&id).unwrap();
        while app.batch.finish_work(work.execute().unwrap()).unwrap() {
            work = app.batch.take_work(&id).unwrap();
        }
        perform("batch.finished");
    };
    drive();
    let ticket = perform("batch.export").choose.unwrap();
    let target = fixture.root.join("out");
    fs::create_dir(&target).unwrap();
    let target = target.canonicalize().unwrap();
    assert!(
        app.batch
            .choose(&id, ticket + 1, Some(target.clone()))
            .is_none()
    );
    assert!(
        app.batch
            .choose(&id, ticket, Some(target.clone()))
            .is_some()
    );
    drive();
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    assert_eq!(app.batch.view(&id).unwrap().targets.len(), 2);
    perform("batch.confirm");
    drive();
    assert_eq!(fs::read_dir(&target).unwrap().count(), 2);
    assert_eq!(perform("batch.directory").directory.as_ref(), Some(&target));
    fs::rename(&target, fixture.root.join("replaced")).unwrap();
    fs::create_dir(&target).unwrap();
    assert!(perform("batch.directory").directory.is_none());
    app.batch.close_window();
}

#[test]
fn imported_media_keeps_originals_and_rechecks_the_source_after_conversion() {
    use crate::{
        BrowserEffect,
        pages::delivery::media::{Image, Import, Work},
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let lib = DesktopWorkspace::library().unwrap();
    let mut batch = Import::begin(false).unwrap();
    assert!(lib.transferring());
    let path = fixture.root.join("参考.HEIC");
    std::fs::write(&path, b"profile and orientation").unwrap();
    let bad = batch.prepare(path.clone()).publish(|_| {
        Some(Image {
            width: 10_000,
            height: 10_000,
            thumbnail: vec![1],
        })
    });
    assert!(batch.accept(bad).is_none());
    let result = batch.prepare(path).publish(|bytes| {
        assert_eq!(bytes, b"profile and orientation");
        Some(Image {
            width: 3,
            height: 4,
            thumbnail: vec![1],
        })
    });
    let inserted = batch.accept(result).unwrap();
    let (first, ok, summary) = batch.finish().unwrap();
    assert_eq!(first, Some(inserted.id));
    assert!(!ok && summary.contains("参考.HEIC"));
    assert!(!lib.transferring());
    assert!(deliver(
        &lib,
        released(fixture.submit(&lib, "refresh", "")).unwrap()
    ));
    let job = Work::plan(inserted.id, &BrowserEffect::Edit).unwrap();
    let p = job
        .load(false, |_, _| panic!(), |_| panic!())
        .unwrap()
        .finish(false)
        .unwrap();
    assert!(p.edit_existing && p.base.is_none());
    assert_eq!(p.composite, b"profile and orientation");
    assert_eq!(p.image.as_deref(), Some(inserted.digest.as_str()));
    let export = Work::plan(inserted.id, &BrowserEffect::Export)
        .unwrap()
        .load(
            false,
            |_, _| panic!(),
            |bytes| {
                assert_eq!(bytes, b"profile and orientation");
                Some(b"converted".to_vec())
            },
        )
        .unwrap();
    let p = export.finish(false).unwrap();
    assert!(p.title.as_deref() == Some("参考.HEIC"));
    assert_eq!(p.composite, b"converted");
    // The save panel keeps this exact selection while it waits for a URL.
    let input = p.selected_image.unwrap();
    let app = DesktopWorkspace::application().unwrap();
    assert_eq!(input.single().unwrap().reference().id(), inserted.id);
    assert!(app.tasks.owns(&input));
    assert!(
        !crate::workspace::Application::new(store.clone())
            .tasks
            .owns(&input)
    );
    {
        let _pending = app.tasks.before_delete(&[inserted.id]).unwrap();
        assert!(!app.tasks.owns(&input));
    }
    assert!(app.tasks.owns(&input));
    let stale = Work::plan(inserted.id, &BrowserEffect::Export)
        .unwrap()
        .load(
            false,
            |_, _| panic!(),
            |_| {
                crate::images::publication::Render::import(
                    inserted.id.to_string().to_ascii_uppercase(),
                    "updated".into(),
                    "4×3".into(),
                    b"changed pixels",
                    b"thumbnail",
                )
                .publish(&store)
                .unwrap();
                Some(b"converted".to_vec())
            },
        );
    assert!(stale.is_err());
    let pending = app.tasks.before_delete(&[inserted.id]).unwrap();
    store
        .publish_record(false, |repo| {
            repo.remove(&[inserted.id.to_string().to_ascii_uppercase()])
        })
        .unwrap();
    drop(pending);
    assert!(!input.valid());
    assert!(!app.tasks.owns(&input));
}

#[test]
fn only_editing_can_receive_underlying_unmasked_pixels() {
    use crate::{
        BrowserEffect, images::publication::Render, pages::delivery::media::Work,
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let id = Uuid::new_v4();
    let mut render = Render::import(
        id.to_string().to_ascii_uppercase(),
        "masked.png".into(),
        "5 × 6".into(),
        b"masked",
        b"thumbnail",
    );
    render.original = b"private";
    render.markup = Some(b"layers");
    render.publish(&store).unwrap();
    let _desktop = DesktopWorkspace::isolated(store);
    let lib = DesktopWorkspace::library().unwrap();
    assert!(deliver(
        &lib,
        released(fixture.submit(&lib, "refresh", "")).unwrap()
    ));
    for effect in [BrowserEffect::Qr, BrowserEffect::Copy, BrowserEffect::Edit] {
        let output = Work::plan(id, &effect)
            .unwrap()
            .load(
                true,
                |pixels, marks| {
                    assert_eq!(pixels, b"masked");
                    assert_eq!(marks, b"layers");
                    Some(b"sealed".to_vec())
                },
                |pixels| {
                    // The clipboard needs PNG. The encoder must only ever
                    // see the redacted composite, including on transcoding.
                    assert!(matches!(effect, BrowserEffect::Copy));
                    assert_eq!(pixels, b"masked");
                    Some(b"masked-png".to_vec())
                },
            )
            .unwrap()
            .finish(true)
            .unwrap();
        if effect == BrowserEffect::Copy {
            assert_eq!(output.composite, b"masked-png");
            assert!(output.text.is_none() && output.rich.is_none());
        } else {
            assert_eq!(output.composite, b"masked");
        }
        if effect == BrowserEffect::Edit {
            assert_eq!(output.base.unwrap(), b"private");
            assert_eq!(output.markup.unwrap(), b"layers");
        } else {
            assert!(output.base.is_none() && output.original.is_none());
            assert_eq!(output.markup.unwrap(), b"sealed");
            assert_eq!(
                output.revision,
                (effect == BrowserEffect::Qr).then(|| b"layers".to_vec())
            );
        }
    }
}

#[test]
fn video_lease_rechecks_the_file_and_active_row_before_relink_and_pin() {
    use crate::{
        library::Work,
        recording::{
            media::playback::{Access, Action, Decode, Job, Lease, Player, Sample},
            register::register,
        },
        workspace::DesktopWorkspace,
    };
    use andthen_core::browse::{drafts::InspectorField, navigation::Selection};
    use std::fs;
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let source = fixture.root.join("源.mp4");
    let target = fixture.root.join("目标.mp4");
    fs::write(&source, b"source").unwrap();
    fs::write(&target, b"target").unwrap();
    store
        .write(|db| register(db, source.to_str().unwrap(), Some(b"before")))
        .unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let lib = DesktopWorkspace::library().unwrap();
    assert!(deliver(
        &lib,
        released(fixture.submit(&lib, "refresh", "")).unwrap()
    ));
    let id = Uuid::from_bytes(lib.frame().unwrap().cards[0].key);
    lib.reveal_inspector(id);
    assert!(!lib.inspector_view(true).unwrap().controls.editable);
    let recording = id.to_string().to_ascii_uppercase();
    let app = DesktopWorkspace::application().unwrap();
    for field in [InspectorField::Tags, InspectorField::Comment] {
        let edit = Work::EditInspector {
            id: recording.clone(),
            field,
            base: "".into(),
            text: "禁止写入".into(),
        };
        assert!(app.resolve_library(edit, true).is_none());
    }
    assert!(lib.drafts().inspector(id).is_none());
    for op in ["inspector.save", "inspector.discard"] {
        assert_eq!(lib.command_inspector(op, &recording, ""), None);
    }
    assert!(lib.player_target(id, "player.play"));
    let lease = Lease::acquire(id).unwrap();
    assert!(lease.current());
    let mut player = Player::new(lease.clone());
    assert!(matches!(
        player.command("player.pin", "", Sample::default(), true),
        Action::None
    ));
    let fake = |_: &str, _: Duration, cover: bool| {
        Some(Decode {
            width: 1920.,
            height: 1080.,
            cover: if cover { b"after".to_vec() } else { vec![] },
        })
    };
    let movie = Job::preview(lease.clone(), true)
        .inspect(fake)
        .unwrap()
        .file()
        .unwrap();
    let (file, pending) = player.loaded(Ok(movie)).unwrap();
    assert!(pending);
    assert_eq!(file, source.to_str().unwrap());
    let Action::Access(Access::Pin, reader) =
        player.command("player.pin", "", Sample::default(), true)
    else {
        panic!()
    };
    fs::write(&source, b"changed since playback").unwrap();
    assert!(reader.inspect(|_, _, _| panic!()).is_err());
    let transaction = || {
        Job::relink(lease.clone(), target.to_str().unwrap().into(), true)
            .inspect(fake)
            .unwrap()
    };
    let version = store.revision();
    let runtime = crate::workspace::jobs::runtime().unwrap();
    let stale = transaction();
    lib.set_selection(Selection::single(None));
    assert!(runtime.block_on(stale.commit()).is_err());
    assert!(lib.player_target(id, "player.play"));
    let replaced = transaction();
    fs::write(&target, b"replaced target").unwrap();
    assert!(runtime.block_on(replaced.commit()).is_err());
    assert_eq!(store.revision(), version);
    let relink = transaction();
    let duplicate = transaction();
    let retry = store
        .read(|_, _| {
            Ok(runtime
                .block_on(relink.commit())
                .unwrap()
                .expect("busy writer returns the original ticket"))
        })
        .unwrap();
    assert!(runtime.block_on(retry.commit()).unwrap().is_none());
    assert!(runtime.block_on(duplicate.commit()).is_err());
    assert_eq!(store.revision(), version + 1);
    assert!(
        Job::preview(lease.clone(), true)
            .inspect(|_, _, _| panic!())
            .is_err()
    );
    assert!(deliver(
        &lib,
        released(fixture.submit(&lib, "refresh", "")).unwrap()
    ));
    assert!(!lease.on_page());
    assert!(lib.player_target(id, "player.play"));
    assert_eq!(
        lib.playback(id).unwrap().source.path,
        target.to_str().unwrap()
    );
}

#[test]
fn concurrent_libraries_use_their_own_formatters() {
    let fixture = Fixture::new();
    fixture.insert(1, 1);
    let a = Library::default();
    let b = Library::default();
    a.local_dates(|_| ("今天".into(), "上午".into()), |_, _| 20260301.);
    b.local_dates(|_| ("Today".into(), "AM".into()), |_, _| 20260302.);
    let request = |library: &Library| {
        library.visit(andthen_core::browse::navigation::Section::Notes, None);
        library
            .request_page(fixture.live.clone().unwrap(), Mode::Refresh, false)
            .unwrap()
            .unwrap()
    };
    let left = request(&a);
    let right = request(&b);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    for (library, ticket, day, time) in [(&a, left, "今天", "上午"), (&b, right, "Today", "AM")]
    {
        let generation = runtime.block_on(async {
            tokio::time::timeout(LIMIT, ticket.recv())
                .await
                .unwrap()
                .unwrap()
        });
        assert!(library.accept_page(generation).unwrap().accepted);
        let frame = library.frame().unwrap();
        assert_eq!(frame.cards.len(), 1);
        assert_eq!(frame.cards[0].day, day);
        assert_eq!(frame.cards[0].time, time);
    }
}

#[test]
fn import_picker_retirement_cannot_release_another_window() {
    let library = Library::default();
    let old = library.reserve_import_picker().unwrap();
    assert!(library.reserve_import_picker().is_none());
    library.close_page();
    let current = library.reserve_import_picker().unwrap();
    drop(old);
    assert!(library.reserve_import_picker().is_none());
    drop(current);
    assert!(library.reserve_import_picker().is_some());
}

#[test]
fn mixed_batch_rejects_group_ai_then_confirms_and_retries_only_the_failed_export() {
    use crate::{BrowserBatch, images::publication::Render, workspace::DesktopWorkspace};
    use andthen_core::browse::navigation::Selection;
    use andthen_storage::content::delivery::Outcome;
    use image::ImageEncoder;
    use std::fs;
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let import = |name: &str, color: u8| {
        let mut bytes = vec![];
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[color, 1, 2, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let id = Uuid::new_v4();
        Render::import(
            id.to_string().to_uppercase(),
            name.into(),
            "1 × 1".into(),
            &bytes,
            b"thumbnail",
        )
        .publish(&store)
        .unwrap();
        (id, bytes)
    };
    let (b, second) = import("beta.png", 2);
    let note = Uuid::new_v4();
    store
        .publish::<_, i32>(|repo| {
            crate::notes::create_note(
                &repo.catalog(),
                &note.to_string().to_uppercase(),
                crate::input::archive::now(),
                "plain text",
            )
        })
        .unwrap();
    let (a, first) = import("alpha.png", 1);
    let ids = [a, note, b];
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    lib.set_selection(Selection {
        chosen: ids.to_vec(),
        focus: None,
        anchor: None,
    });
    assert_eq!(lib.chosen_ids().unwrap(), ids.map(Uuid::into_bytes));
    let payload = |token: Option<Uuid>| {
        serde_json::json!({"ids":ids,"revision":"1","separator":"\n","tags":[],"confirmation":token}).to_string()
    };
    let run = |id: &str| {
        let mut stages = 0;
        loop {
            let work = app.batch.take_work(id).unwrap();
            stages += 1;
            let result = work.execute().unwrap();
            if !app.batch.finish_work(result).unwrap() {
                break;
            }
        }
        app.batch
            .perform("batch.finished", id, String::new())
            .unwrap();
        stages
    };
    let chat = app.batch.prepare(BrowserBatch::Ai, true).unwrap();
    let records = app.batch.view(&chat).unwrap().records.unwrap();
    assert_eq!(records[1].problem, "Not an image");
    assert_eq!(run(&chat), 1);
    assert!(
        app.batch
            .perform("batch.ai", &chat, payload(None))
            .is_none()
    );
    assert!(app.batch.take_work(&chat).is_none());
    assert!(
        store
            .read(|db, _| db.unfinished_chats())
            .unwrap()
            .is_empty()
    );
    app.batch.close_window();

    let choose = |folder: &std::path::Path| {
        let id = app.batch.prepare(BrowserBatch::Export, true).unwrap();
        assert_eq!(run(&id), 1);
        let ticket = app
            .batch
            .perform("batch.export", &id, payload(None))
            .unwrap()
            .choose
            .unwrap();
        app.batch
            .choose(&id, ticket, Some(folder.to_path_buf()))
            .unwrap();
        assert_eq!(run(&id), 1);
        let view = app.batch.view(&id).unwrap();
        assert_eq!(view.ineligible, [note.to_string().to_uppercase()]);
        assert_eq!(view.targets.len(), 2);
        assert_eq!(
            view.targets[&a.to_string().to_uppercase()],
            folder.join("alpha.png").display().to_string()
        );
        assert_eq!(
            view.targets[&b.to_string().to_uppercase()],
            folder.join("beta.png").display().to_string()
        );
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        (id, view.confirmation.unwrap())
    };
    let target = fixture.root.join("exports");
    fs::create_dir(&target).unwrap();
    let (id, token) = choose(&target);
    assert!(
        app.batch
            .perform("batch.confirm", &id, payload(Some(Uuid::new_v4())))
            .is_none()
    );
    app.batch
        .perform("batch.confirm", &id, payload(Some(token)))
        .unwrap();
    // Another writer wins the exact second name after confirmation.
    fs::write(target.join("beta.png"), b"foreign").unwrap();
    assert_eq!(run(&id), 3);
    assert_eq!(fs::read(target.join("alpha.png")).unwrap(), first);
    assert_eq!(fs::read(target.join("beta.png")).unwrap(), b"foreign");
    let view = app.batch.view(&id).unwrap();
    assert_eq!(view.complete.len(), 1);
    assert_eq!(view.errors.len(), 1);
    let pending = store.read(|db, _| db.pending_deliveries()).unwrap();
    let [failure] = pending.as_slice() else {
        panic!("expected a single failure")
    };
    assert_eq!(failure.item_index, 2);
    assert_eq!(failure.attempt, 1);
    assert_eq!(failure.outcome, Outcome::Failed);
    assert_ne!(view.confirmation, Some(token));
    assert!(
        app.batch
            .perform("batch.confirm", &id, payload(Some(token)))
            .is_none()
    );
    fs::remove_file(target.join("beta.png")).unwrap();
    // Removing the first file makes even an accidental retry observable.
    fs::remove_file(target.join("alpha.png")).unwrap();
    app.batch
        .perform("batch.confirm", &id, payload(view.confirmation))
        .unwrap();
    assert_eq!(run(&id), 2);
    assert_eq!(fs::read(target.join("beta.png")).unwrap(), second);
    assert!(!target.join("alpha.png").exists());
    let view = app.batch.view(&id).unwrap();
    assert_eq!(view.complete.len(), 2);
    assert!(view.errors.is_empty());
    store
        .read(|db, _| {
            assert!(db.pending_deliveries()?.is_empty());
            assert_eq!(
                db.delivery_steps(failure.intent, 2, 1)?,
                [Some(Outcome::Failed)]
            );
            assert_eq!(
                db.delivery_steps(failure.intent, 2, 2)?,
                [Some(Outcome::Confirmed)]
            );
            Ok(())
        })
        .unwrap();
    app.batch.close_window();

    let next = fixture.root.join("stale");
    fs::create_dir(&next).unwrap();
    let (id, token) = choose(&next);
    store
        .publish_record(false, |repo| {
            repo.remove(&[note.to_string().to_uppercase()])
        })
        .unwrap();
    app.batch
        .perform("batch.confirm", &id, payload(Some(token)))
        .unwrap();
    assert_eq!(run(&id), 1);
    assert!(app.batch.view(&id).unwrap().blocked);
    assert_eq!(fs::read_dir(next).unwrap().count(), 0);
    app.batch.close_window();
}

#[test]
fn search_combines_source_and_literal_on_one_copy_before_paging() {
    use crate::{
        input::archive::{Content, Details},
        workspace::DesktopWorkspace,
    };
    let fixture = Fixture::new();
    let store = fixture.live.clone().unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let library = DesktopWorkspace::library().unwrap();
    let mut group = None;
    let first = Uuid::new_v4();
    for (n, event, app, path) in [
        (1., first, "Browser A", "旧页"),
        (2., Uuid::new_v4(), "Browser B", "新页"),
    ] {
        let key = Content {
            text: "同文",
            details: Details {
                source: Some(app.into()),
                url: Some(format!("https://example.org/{path}")),
                ..Default::default()
            },
            ..Default::default()
        }
        .save(&store, event.to_string().to_uppercase(), n)
        .unwrap();
        if let Some(id) = group {
            assert_eq!(id, key)
        }
        group = Some(key);
    }
    library.visit(andthen_core::browse::navigation::Section::Clipboard, None);
    let read = |source, query| {
        let token = released(submit_with_source(
            &library,
            "refresh",
            query,
            Some(store.clone()),
            Some("clipboard"),
            source,
        ))
        .unwrap();
        assert!(deliver(&library, token));
        library.frame().unwrap()
    };
    assert!(read("Browser B", "旧页").cards.is_empty());
    let page = read("Browser A", "旧页");
    assert_eq!(page.cards.len(), 1);
    let id = Uuid::parse_str(&group.unwrap()).unwrap();
    library.set_selection(Selection::single(Some(id)));
    let detail = library.detail("clipboard", None, false).0.unwrap();
    assert_eq!(detail.hits.len(), 1);
    let hit = &detail.hits[0];
    assert_eq!(hit.event(), Some(first));
    assert_eq!(hit.field.as_deref(), Some("url"));
    let start = "https://example.org/".len();
    assert_eq!(hit.range, Some(start..start + "旧页".len()));
    assert_eq!(library.copy_id(&page.cards[0]), Some(first));
    let mut choices = crate::pages::delivery::ActiveSource::matches(&library);
    let selected = choices.pop().unwrap();
    let input = selected.selection_job(None, None).unwrap()().unwrap();
    assert_eq!(input.single().unwrap().event(), Some(first));
    assert_eq!(input.single().unwrap().text(), Some("同文"));
    assert_eq!(input.single().unwrap().range(), None);
    read("Browser A", "旧页");
    assert!(selected.is_current());
    read("Browser A", "旧");
    assert_eq!(library.active_card().unwrap().key, *id.as_bytes());
    assert!(!selected.is_current());
    read("Browser B", "旧页");
    assert!(selected.selection_job(None, None).is_err());
}

#[test]
fn merge_saves_the_frozen_preview_once_even_when_retried_from_pending() {
    use crate::{content::Retention, workspace::DesktopWorkspace, workspace::jobs};
    use andthen_core::browse::navigation::Selection;
    let fixture = Fixture::new();
    fixture.insert(1, 2);
    let store = fixture.live.clone().unwrap();
    let _desktop = DesktopWorkspace::isolated(store.clone());
    let app = DesktopWorkspace::application().unwrap();
    let queue = jobs::bind();
    let lib = &app.library;
    assert!(deliver(
        lib,
        released(fixture.submit(lib, "refresh", "")).unwrap()
    ));
    let chosen = vec![Uuid::from_u128(1), Uuid::from_u128(2)];
    lib.set_selection(Selection {
        chosen: chosen.clone(),
        focus: None,
        anchor: None,
    });
    let _editor = app.editor();
    crate::editor::menu::Projection::refresh_local();
    let id = app.batch.prepare(crate::BrowserBatch::Merge, true).unwrap();
    let run = |op| {
        app.batch.perform(
            op,
            &id,
            serde_json::json!({
                "ids": chosen, "revision":"1", "separator":"\n", "tags":[]
            })
            .to_string(),
        )
    };
    let copy = run("batch.copy").unwrap().copy.unwrap();
    assert_eq!(copy.retention(), Retention::Session);
    let text = "测试 Ｌｉｖｅ-1\n测试 Ｌｉｖｅ-2";
    assert_eq!(copy.single().unwrap().text(), Some(text));
    lib.set_selection(Selection::single(None));
    store
        .publish_record(false, |repo| {
            repo.remove(&[chosen[0].to_string().to_uppercase()])
        })
        .unwrap();
    run("batch.note").unwrap();
    let save = app.batch.take_save(&id).unwrap();
    assert!(app.batch.take_save(&id).is_none());
    let offline = fixture.root.with_extension("offline");
    std::fs::rename(&fixture.root, &offline).unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    std::fs::rename(offline, &fixture.root).unwrap();
    let rt = jobs::runtime().unwrap();
    assert_eq!(app.batch.finish_work(rt.block_on(save)), Some(false));
    run("batch.finished").unwrap();
    assert!(app.batch.view(&id).unwrap().saved.is_empty());
    let pending = app.tasks.pending()[0];
    let retry = app.tasks.retry(pending).unwrap().unwrap();
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    let results = rt.block_on(retry.results()).unwrap();
    let note = results.single().unwrap();
    assert!(note.writable_note());
    assert_eq!(note.text(), Some(text));
    run("batch.note").unwrap();
    let save = app.batch.take_save(&id).unwrap();
    assert!(queue.is_empty());
    assert_eq!(app.batch.finish_work(rt.block_on(save)), Some(false));
    assert!(run("batch.finished").unwrap().reload);
    assert_eq!(app.batch.view(&id).unwrap().saved, "1");
    assert!(run("batch.note").is_none());
    assert!(
        store
            .read(|db, _| db.inputs(note.reference()))
            .unwrap()
            .is_empty()
    );
    jobs::shutdown();
}

#[test]
fn expanded_groups_remain_bounded_and_worker_results_are_rechecked_on_accept() {
    use crate::input::archive::Content;
    let fixture = Fixture::new();
    let live = fixture.live.as_ref().unwrap();
    let library = Library::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut owners = vec![];
    for i in 1..=6 {
        let text = format!("{i} {}", "needle ".repeat(41));
        let owner = Content {
            text: &text,
            ..Default::default()
        }
        .save(live, Uuid::new_v4().to_string().to_uppercase(), i as f64)
        .unwrap();
        owners.push(owner);
    }
    let token = released(fixture.submit(&library, "refresh", "needle")).unwrap();
    assert!(deliver(&library, token));
    let frame = library.frame().unwrap();
    assert!(frame.expanded.is_empty());
    for id in &owners {
        let owner = Uuid::parse_str(id).unwrap();
        let key = owner.as_bytes();
        library.set_selection(Selection::single(Some(owner)));
        assert_eq!(library.frame().unwrap().hits(key).len(), 1);
        let read = |back| runtime.block_on(library.read_matches(id, back));
        assert!(read(false));
        let first = library.frame().unwrap().hits(key).to_vec();
        assert_eq!(first.len(), 20);
        assert_eq!(library.match_status(), Some((false, true)));
        assert!(read(false));
        assert_eq!(library.match_status(), Some((true, true)));
        assert_eq!(library.frame().unwrap().hits(key).len(), 20);
        assert!(read(false));
        assert_eq!(library.match_status(), Some((true, false)));
        assert_eq!(library.frame().unwrap().hits(key).len(), 1);
        assert!(read(true) && read(true));
        assert_eq!(library.frame().unwrap().hits(key), first);
    }
    assert_eq!(library.frame().unwrap().expanded.len(), 5);
    assert!(frame.expanded.is_empty());
    let prior = library.frame().unwrap();
    let selection = library.selection();
    let stale = released(fixture.submit(&library, "refresh", "needle")).unwrap();
    fixture.insert(101, 101);
    assert!(!deliver(&library, stale));
    assert!(Arc::ptr_eq(&prior, &library.frame().unwrap()));
    assert_eq!(library.selection(), selection);
}
