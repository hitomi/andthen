use super::*;
use serde_json::{Value, json};

pub(super) struct Root(pub(super) std::path::PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(super) fn setup() -> (Root, std::sync::Arc<Live>) {
    let root = Root(std::env::temp_dir().join(new_record_id()));
    let store = Live::open(&root.0, false, 4096).unwrap();
    (root, store)
}
pub(super) fn timeline(db: &Live, key: &str) -> Vec<Value> {
    let mut records = vec![];
    db.read(|db, _| {
        db.usage_page(key, None, 50, |id, row| {
            let parsed: Value = serde_json::from_slice(row).unwrap();
            assert_eq!(parsed["id"], std::str::from_utf8(id).unwrap());
            records.push(parsed);
            Ok(())
        })
    })
    .unwrap();
    records
}
fn mask(x: f64) -> Vec<u8> {
    let mut bytes = vec![];
    plist::to_writer_binary(
        &mut bytes,
        &json!({"version":1,"marks":[],"sealedMasks":[[[x,0.],[0.25,0.5]]]}),
    )
    .unwrap();
    bytes
}
#[test]
fn identical_text_does_not_mix_event_context() {
    let (_root, db) = setup();
    let mut owner = None;
    for (time, source, url) in [
        (1., "A", "https://one.example"),
        (2., "B", "https://two.example"),
    ] {
        let item = Content {
            text: "同一份内容",
            details: Details {
                source: Some(source.into()),
                url: Some(url.into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .save(&db, new_record_id(), REFERENCE + time)
        .unwrap();
        assert_eq!(owner.get_or_insert_with(|| item.clone()), &item);
    }
    let rows = timeline(&db, &owner.unwrap());
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["app"], "B");
    assert_eq!(rows[0]["url"], "https://two.example");
    assert_eq!(rows[1]["app"], "A");
    assert_eq!(rows[1]["url"], "https://one.example");
}

#[test]
fn dedicated_and_observed_copies_keep_each_source_and_stale_delivery_cannot_log() {
    let (_root, db) = setup();
    let contents = Content {
        text: "文字\0ＦＯＯ",
        rich: Some(b"native"),
        details: Details {
            source: Some("浏览器".into()),
            url: Some("https://example.org".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let first = new_record_id();
    let owner = contents.save(&db, first.clone(), REFERENCE + 1.).unwrap();
    let recent = Content {
        text: contents.text,
        ..Default::default()
    };
    let second = new_record_id();
    assert_eq!(
        recent.save(&db, second.clone(), REFERENCE + 2.).unwrap(),
        owner
    );
    let events = timeline(&db, &owner);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["id"], second);
    assert!(events[0].get("url").is_none() && events[0].get("app").is_none());
    assert_eq!(events[1]["id"], first);
    assert_eq!(events[1]["format"], "原格式");
    assert_eq!(events[1]["app"], "浏览器");
    assert_eq!(events[1]["url"], "https://example.org");
    let mut sent = Delivery {
        event: Some(uuid::Uuid::parse_str(&first).unwrap()),
        owner: &owner,
        version: 2,
        pasted: true,
        target: Some("编辑器"),
        format: "纯文本",
        rich: None,
    };
    assert!(sent.publish(&db).is_err());
    assert_eq!(db.revision(), 2);
    sent.version = 1;
    sent.publish(&db).unwrap();
    let events = timeline(&db, &owner);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["action"], "paste");
    assert_eq!(events[0]["app"], "编辑器");
    assert_ne!(
        Content {
            text: "文字\0FOO",
            ..Default::default()
        }
        .publish(&db)
        .unwrap(),
        owner
    );
}

#[test]
fn duplicate_files_update_summary_without_reordering_paths() {
    let (_root, db) = setup();
    let publish = |paths: Vec<String>, stamp: f64, preview: &[u8]| {
        Content {
            text: "甲\n乙",
            details: Details {
                files: paths,
                ..Default::default()
            },
            metadata: Some(preview),
            ..Default::default()
        }
        .save(&db, new_record_id(), stamp)
        .unwrap()
    };
    let files = vec!["/a/甲".into(), "/b/乙".into()];
    let owner = publish(files.clone(), 1., b"original");
    assert_eq!(publish(files.clone(), 3., b"updated"), owner);
    assert_eq!(publish(files.clone(), 2., b"late"), owner);
    assert_ne!(
        publish(files.into_iter().rev().collect(), 4., b"reversed"),
        owner
    );
    db.read(|db, _| {
        db.browse(&[owner], false, |_, row| {
            assert_eq!(row.metadata, Some(b"updated".as_slice()));
            assert_eq!(row.used, 3.);
            Ok(())
        })
    })
    .unwrap();
}

#[test]
fn copying_a_rich_library_entry_logs_the_selected_format_and_rejects_a_stale_version_before_writing()
 {
    use crate::{
        input::output::{Receipt, Write},
        pages::delivery::media::Output,
        preferences::Profile,
        workspace::Application,
    };
    let (root, db) = setup();
    let app = Application::new(db.clone());
    app.preferences
        .get_or_init(|| std::rc::Rc::new(Profile::open(&root.0.join("prefs"))))
        .remember(true);
    let sample = Content {
        text: "富文本",
        rich: Some(b"original"),
        ..Default::default()
    };
    let key = sample.publish(&db).unwrap();
    let history_event = db
        .read(|db, _| db.history_latest(uuid::Uuid::parse_str(&key).unwrap()))
        .unwrap();
    let output = |version| Output {
        id: uuid::Uuid::parse_str(&key).unwrap(),
        version,
        log_copy: true,
        history_event,
        text: Some(sample.text.into()),
        rich: Some(b"original".to_vec()),
        ..Default::default()
    };
    assert!(matches!(
        app.copy_library(output(2), |_| panic!("stale version touched pasteboard")),
        Receipt::Failed
    ));
    {
        let _rollback = app.tasks.before_delete(&[output(1).id]).unwrap();
        assert!(matches!(
            app.copy_library(output(1), |_| panic!("pending deletion touched pasteboard")),
            Receipt::Failed
        ));
    }
    let Receipt::Recording(rx) = app.copy_library(output(1), |value| {
        assert_eq!(value.rich.as_deref(), sample.rich);
        Write::Published {
            generation: 32,
            application: Some("dev.andthen".into()),
        }
    }) else {
        panic!("usage receipt expected");
    };
    assert_eq!(rx.recv_blocking(), Ok(true));
    let events = timeline(&db, &key);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e["format"] == "原格式"));
    assert!(events.iter().any(|e| e["app"] == "AndThen"));
}

#[test]
fn private_image_copy_has_temporary_protection_for_only_the_same_pixels_and_generation() {
    use crate::{
        input::output::{Receipt, Write},
        pages::delivery::media::Output,
        workspace::Application,
    };
    use andthen_storage::clipboard::index::match_key;
    let (_root, db) = setup();
    let app = Application::new(db.clone());
    let pixels = b"protected pixels";
    let initial = db.revision();
    let value = Output {
        composite: pixels.to_vec(),
        markup: Some(mask(0.25)),
        protected_key: Some(match_key("", Some(pixels), None).unwrap()),
        ..Default::default()
    };
    assert!(matches!(
        app.copy_library(value, |_| Write::Published {
            generation: 12,
            application: Some("dev.andthen".into())
        }),
        Receipt::Copied
    ));
    let monitor = app.clipboard(12);
    let read = |bytes: &str, generation| {
        use crate::input::{monitor::NativeSnapshot, output::Layout};
        let mut items = [NativeSnapshot::Image {
            data: std::sync::Arc::new(bytes.as_bytes().to_vec()),
            masks: None,
            preview: |_| None,
        }];
        let layout = if cfg!(windows) {
            Layout::Windows
        } else {
            Layout::Mac
        };
        let positions = layout.positions(&items).unwrap();
        monitor.protect_read(generation, &mut items, &positions)?;
        let [NativeSnapshot::Image { masks, .. }] = items else {
            unreachable!()
        };
        Ok::<_, i32>(masks)
    };
    assert_eq!(read("protected pixels", 12), Ok(Some(mask(0.25))));
    assert!(read("other pixels", 12).is_err());
    monitor.resume(13);
    assert_eq!(read("protected pixels", 13), Ok(None));
    assert_eq!(initial, db.revision());
}

#[test]
fn masks_are_bound_to_each_copy_before_ocr_and_corruption_fails_closed() {
    let (_root, db) = setup();
    let image = |masks: Option<&[u8]>| {
        Content {
            image: Some(b"pixels"),
            thumbnail: Some(b"preview"),
            masks,
            details: Details {
                dimensions: Some("100 × 200".into()),
                ..Default::default()
            },
            ..Default::default()
        }
        .publish(&db)
    };
    let owner = image(Some(&mask(0.))).unwrap();
    // A manual copy can be previewed before history is enabled. Its native
    // sample uses the current protection without adding a copy event.
    let preview = |markup: &[u8]| index::match_sample(&db, "", Some(b"pixels"), None, Some(markup));
    let (id, protection) = preview(&mask(0.5)).unwrap();
    assert_eq!(
        uuid::Uuid::from_bytes(id).to_string().to_ascii_uppercase(),
        owner
    );
    assert_eq!(protection, Some(mask(0.5)));
    assert!(preview(b"broken").is_err());
    assert_eq!(timeline(&db, &owner).len(), 1);
    db.write(|catalog| {
        catalog.edit_metadata(&owner, |old| {
            let mut v: Value = serde_json::from_slice(old).unwrap();
            v["tags"] = json!(["留存"]);
            v["favorite"] = json!(true);
            v["ocr"] = json!("之前");
            Ok(serde_json::to_vec(&v).unwrap())
        })
    })
    .unwrap();
    for masks in [Some(mask(0.5)), None, Some(mask(0.))] {
        assert_eq!(image(masks.as_deref()).unwrap(), owner);
    }
    assert!(image(Some(b"broken")).is_err());
    assert_eq!(timeline(&db, &owner).len(), 4);
    db.read(|db, _| {
        db.browse(&[owner], true, |_, row| {
            let v: Value = serde_json::from_slice(row.body).unwrap();
            assert_eq!(v["version"], 4);
            assert_eq!(v["favorite"], true);
            assert_eq!(v["tags"], json!(["留存"]));
            assert!(v.get("ocr").is_none());
            assert_eq!(v["searchTerms"], json!([]));
            assert_eq!(row.markup, Some(mask(0.).as_slice()));
            Ok(())
        })
    })
    .unwrap();
    assert!(
        db.repository(|repo| repo.pending_keys())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn passive_observer_checks_consent_owner_and_late_changes_before_journaling() {
    use crate::{
        input::monitor::{Board, Commit, Frontmost, Header, NativeSnapshot},
        preferences::Profile,
        workspace::DesktopWorkspace,
        workspace::jobs,
    };
    use andthen_storage::clipboard::index::match_key;
    use std::rc::Rc;

    struct MockBoard {
        count: i64,
        marker: &'static str,
        fail: bool,
        reads: usize,
    }
    const TEXT: &str = "\u{feff}中文\n👩‍💻";
    impl Board for MockBoard {
        fn generation(&self) -> i64 {
            self.count
        }
        fn changed(&mut self) {}
        fn source(&mut self) -> Frontmost {
            Frontmost {
                bundle: Some("org.test".into()),
                name: Some("Front".into()),
                secure: false,
            }
        }
        fn header(&self) -> Option<Header> {
            Some(Header {
                markers: [self.marker.to_owned()].into(),
                ..Default::default()
            })
        }
        fn read(&mut self) -> Option<bool> {
            self.reads += 1;
            Some(true)
        }
        fn resolve(&self, marker: &str) -> Option<String> {
            Some(marker.into())
        }
        fn matched_document(&mut self) -> Option<Option<String>> {
            if self.fail {
                self.count += 1;
            }
            Some(Some("https://example.org".into()))
        }
        fn readable(&self) -> bool {
            true
        }
        fn capture(&mut self) -> Option<NativeSnapshot> {
            Some(NativeSnapshot::plain(TEXT.into()))
        }
        fn hint(&self, _: i64) -> Option<async_channel::Sender<Vec<u8>>> {
            panic!("hint was not enabled");
        }
    }
    let (root, db) = setup();
    let _desktop = DesktopWorkspace::isolated(db.clone());
    let app = DesktopWorkspace::application().unwrap();
    let profile = app
        .preferences
        .get_or_init(|| Rc::new(Profile::open(&root.0.join("prefs"))));
    let monitor = app.clipboard(1);
    thread_local! { static COMMITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
    COMMITS.set(0);
    monitor.on_commit(Some(|result| {
        assert!(matches!(result, Commit::Saved { scan: Ok(None), .. }));
        COMMITS.set(COMMITS.get() + 1);
    }));
    let queue = jobs::bind();
    let mut sample = MockBoard {
        count: 2,
        marker: "org.test",
        reads: 0,
        fail: false,
    };
    assert!(!monitor.pending(2));
    profile.remember(true);
    monitor.observe(&mut sample);
    assert_eq!(sample.reads, 0, "no retroactive observation");
    sample.count = 3;
    sample.fail = true;
    monitor.observe(&mut sample);
    assert_eq!(sample.count, 4);
    assert!(queue.is_empty());
    sample.fail = false;
    monitor.observe(&mut sample);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert_eq!(
        monitor.identity(4),
        (Some("Front".into()), Some("https://example.org".into()))
    );
    sample.marker = "org.other";
    sample.count = 5;
    monitor.observe(&mut sample);
    jobs::drive(queue.try_recv().unwrap()).unwrap();
    assert_eq!(monitor.identity(4), (None, None));
    assert_eq!(monitor.identity(5), (Some("org.other".into()), None));
    let id = db
        .read(|catalog, _| {
            Ok(catalog
                .clipboard_match(&match_key(TEXT, None, None).unwrap())?
                .unwrap()
                .0)
        })
        .unwrap();
    let id = uuid::Uuid::from_bytes(id).to_string().to_ascii_uppercase();
    let events = timeline(&db, &id);
    assert_eq!(events.len(), 2);
    assert!(
        events
            .iter()
            .any(|e| e["app"] == "org.other" && e.get("url").is_none())
    );
    assert!(
        events
            .iter()
            .any(|e| e["app"] == "Front" && e["url"] == "https://example.org")
    );
    monitor.own_write(6);
    sample.count = 6;
    monitor.observe(&mut sample);
    assert!(queue.is_empty());
    assert_eq!(sample.reads, 3);
    assert_eq!(COMMITS.get(), 2);
    jobs::shutdown();
}

#[test]
fn browser_freezes_order_and_timeline_choices_without_exposing_rows_to_the_platform() {
    use crate::input::history::browser::{Browser, Effect};
    use crate::workspace::CatalogSession;
    let (_root, db) = setup();
    let session = CatalogSession::new(db.clone());
    let rich = Content {
        text: "首先",
        rich: Some(b"rtf"),
        ..Default::default()
    };
    let original = new_record_id();
    let owner = rich.save(&db, original.clone(), REFERENCE + 1.).unwrap();
    let owner = uuid::Uuid::parse_str(&owner).unwrap().into_bytes();
    for i in 2..=18 {
        Content {
            text: &format!("记录{i}"),
            ..Default::default()
        }
        .save(&db, new_record_id(), REFERENCE + i as f64)
        .unwrap();
    }
    let mut browser = Browser::new(session.token());
    browser.menu(false).unwrap();
    assert_eq!(browser.project().rows.len(), 12);
    let newer = new_record_id();
    Content {
        text: rich.text,
        ..Default::default()
    }
    .save(&db, newer.clone(), REFERENCE + 19.)
    .unwrap();
    assert_eq!(browser.perform("more", "", ""), Effect::Refresh);
    assert_eq!(browser.project().rows.len(), 6);
    assert!(browser.project().previous);
    assert!(
        browser
            .project()
            .rows
            .last()
            .unwrap()
            .key
            .starts_with(&uuid::Uuid::from_bytes(owner).to_string())
    );
    browser.history(Some(owner), None, false, false).unwrap();
    let selected = browser.project().preview.unwrap();
    assert!(!browser.active().unwrap().original);
    assert_eq!(
        browser.perform("event", &selected, &original),
        Effect::Refresh
    );
    assert_eq!(
        browser.perform("format", &selected, "plain"),
        Effect::Ignore
    );
    let selected = browser.project().preview.unwrap();
    assert!(browser.active().unwrap().original);
    assert_eq!(
        browser.perform("format", &selected, "plain"),
        Effect::Refresh
    );
    let selected = browser.project().active.unwrap();
    assert!(browser.active().unwrap().plain);
    assert_eq!(
        browser.perform("pick", &selected.key, "toggle"),
        Effect::Refresh
    );
    // Cmd-clicking the current single selection first deselects it.
    assert!(browser.project().queue.unwrap().is_empty());
    assert_eq!(
        browser.perform("pick", &selected.key, "toggle"),
        Effect::Refresh
    );
    let old = browser.project().queue.unwrap().remove(0);
    assert_eq!(old.format, "plain");
    let preview = browser.project().preview.unwrap();
    assert_eq!(browser.perform("event", &preview, &newer), Effect::Refresh);
    assert_eq!(browser.perform("batch", &old.drag, ""), Effect::Ignore);
    let updated = browser.project().queue.unwrap().remove(0);
    assert_eq!(updated.format, "");
    assert_eq!(browser.perform("batch", &updated.drag, ""), Effect::Batch);
    let token = browser.project().active.unwrap().frame.unwrap();
    drop(browser);
    assert!(crate::input::ClipboardFrame::get(token).is_none());
}

#[test]
fn browser_does_not_paste_a_replacement_when_the_requested_event_is_missing() {
    use crate::input::history::browser::{Browser, Effect};
    use crate::workspace::CatalogSession;
    let (_root, db) = setup();
    let session = CatalogSession::new(db.clone());
    let mut browser = Browser::new(session.token());
    let sample = Content {
        text: "abc",
        ..Default::default()
    };
    sample.save(&db, new_record_id(), REFERENCE + 1.).unwrap();
    let pending = uuid::Uuid::new_v4();
    browser
        .history(None, Some(pending.into_bytes()), true, false)
        .unwrap();
    assert!(browser.active().is_none());
    assert!(browser.project().pending);
    sample
        .save(
            &db,
            pending.to_string().to_ascii_uppercase(),
            REFERENCE + 2.,
        )
        .unwrap();
    browser.refresh(true).unwrap();
    assert_eq!(browser.active().unwrap().event, pending.into_bytes());
    let old = browser.project().active.unwrap();
    browser.perform("query", "0", "3:unmatched");
    assert_eq!(browser.perform("query", "0", "1:abc"), Effect::Ignore);
    assert_eq!(browser.perform("confirm", &old.key, ""), Effect::Ignore);
    assert!(browser.active().is_none());
    assert_eq!(
        browser.perform("category", "unexpected", ""),
        Effect::Ignore
    );
    assert_eq!(browser.perform("query", "0", "4:"), Effect::Refresh);
    assert!(browser.active().is_some());
}

#[test]
fn cycle_picker_wraps_only_the_frozen_five_and_retires_with_its_window() {
    use crate::{input::history::browser, workspace::DesktopWorkspace};

    let (_root, db) = setup();
    let add = |time| {
        Content {
            text: &format!("Item {time}"),
            ..Default::default()
        }
        .save(&db, new_record_id(), REFERENCE + time as f64)
        .unwrap()
    };
    for i in 1..=7 {
        add(i);
    }
    let _desktop = DesktopWorkspace::isolated(db.clone());
    assert_eq!(browser::quick(true).unwrap(), 5);
    let selected = || browser::current().unwrap().active.unwrap().key;
    let first = selected();
    add(8);
    for _ in 0..4 {
        browser::step().unwrap();
        assert_ne!(selected(), first);
    }
    browser::step().unwrap();
    assert_eq!(selected(), first);
    browser::close();
    assert!(browser::current().is_none());
}
