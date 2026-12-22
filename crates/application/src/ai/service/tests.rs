use super::*;
use serde_json::{Value, json};
use std::collections::HashMap;

const OLD: &str = "https://old.invalid/v1/chat/completions";
const NEW: &str = "https://new.invalid/v1/chat/completions";
const ORIGINAL: &str = "fixture-before";
const OTHER: &str = "fixture-after";

#[derive(Default)]
struct Fake {
    vault: HashMap<String, String>,
    journal: Vec<(String, Option<String>)>,
    reject: Option<String>,
    full: bool,
    refuse_restore: bool,
    restored: Vec<String>,
    settings: Vec<u8>,
}

impl Platform for Fake {
    fn write(&mut self, _: Uuid, url: &str, secret: Option<&str>) -> bool {
        if self.reject.as_deref() == Some(url) {
            return false;
        }
        self.journal.push((url.into(), self.vault.remove(url)));
        if let Some(secret) = secret {
            self.vault.insert(url.into(), secret.into());
        }
        true
    }
    fn restore_last(&mut self) -> bool {
        let (url, secret) = self.journal.pop().unwrap();
        self.restored.push(url.clone());
        if self.refuse_restore {
            return false;
        }
        self.vault.remove(&url);
        if let Some(secret) = secret {
            self.vault.insert(url, secret);
        }
        true
    }
    fn prepare(&mut self, bytes: &[u8]) -> bool {
        if self.full {
            return false;
        }
        self.settings = bytes.to_vec();
        self.journal.clear();
        true
    }
}

fn form(base: Value, url: &str, key: &str, name: &str) -> Value {
    let id = base["models"][0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    json!({"original":base,"name":"提供方","address":url,"endpoint":url,
        "removeKey":false,"key":key,"models":[{"id":id,"name":name,"contextCharacters":4096,"maxImages":2,"directAnswers":"textTools"}]})
}

fn create() -> (Book, Fake, Value) {
    let book = Book::load(br#"{"services":[],"language":"en","templates":[]}"#).unwrap();
    let mut port = Fake::default();
    book.apply(
        "save",
        form(Value::Null, OLD, ORIGINAL, "one")
            .to_string()
            .as_bytes(),
        &mut port,
    )
    .unwrap();
    let stored: Value = decode(&port.settings).unwrap();
    assert!(!stored.to_string().contains(ORIGINAL));
    assert_eq!(
        stored["defaultModelID"],
        stored["services"][0]["models"][0]["id"]
    );
    assert_eq!(port.vault[OLD], ORIGINAL);
    (book, port, stored["services"][0].clone())
}

#[test]
fn address_preview_and_request_share_the_same_authority() {
    for bad in [
        "https://foo.invalid:0",
        "https://foo.invalid:",
        "https://name@foo.invalid",
        "http://127.1",
        "http://localhost.invalid",
        "http://127.0.0.2",
        "http://127.0.0.1@host",
        "https://foo.invalid:-1",
        "https://foo.invalid:18446744073709551615",
        "http://127.0.0.1:65536",
        "https://foo.invalid/?secret=1",
        "https://foo.invalid/#anchor",
    ] {
        assert_eq!(endpoint(bad), None);
    }
    assert_eq!(
        endpoint(" HTTP://[::1]:1111/v1/// ").as_deref(),
        Some("http://[::1]:1111/v1/chat/completions")
    );
    for host in ["LOCALHOST", "127.0.0.1", "[::1]"] {
        assert!(endpoint(&format!("http://{host}:65535")).is_some());
    }
    let path = endpoint("https://EXAMPLE.invalid/服务/a%2Fb/").unwrap();
    assert!(path.ends_with("/a%2Fb/chat/completions"));
    assert_eq!(endpoint(&path), Some(path));
}

#[test]
fn failures_never_publish_the_edit_and_unwind_every_key_in_reverse() {
    let (book, mut port, base) = create();
    let input = form(base, NEW, OTHER, "renamed").to_string();
    let initial = port.settings.clone();
    port.vault.insert(NEW.into(), "leftover".into());
    let before = port.vault.clone();
    port.reject = Some(OLD.into());
    assert_eq!(
        book.apply("save", input.as_bytes(), &mut port),
        Err(Failure::Platform)
    );
    assert_eq!(port.settings, initial);
    assert_eq!(port.vault, before);
    assert_eq!(port.restored, [NEW]);
    port.reject = None;
    port.full = true;
    port.restored.clear();
    assert_eq!(
        book.apply("save", input.as_bytes(), &mut port),
        Err(Failure::Platform)
    );
    assert_eq!(port.restored, [OLD, NEW]);
    assert_eq!(port.settings, initial);
    assert_eq!(port.vault, before);
    port.restored.clear();
    port.refuse_restore = true;
    assert_eq!(
        book.apply("save", input.as_bytes(), &mut port),
        Err(Failure::Recovery)
    );
    assert_eq!(port.restored, [OLD, NEW]);
    assert_eq!(port.settings, initial);
}

#[test]
fn new_address_clears_orphaned_key_and_renamed_model_gets_new_identity() {
    let (book, mut port, base) = create();
    port.vault.insert(NEW.into(), "obsolete".into());
    book.apply("default", b"", &mut port).unwrap();
    let input = form(base.clone(), NEW, "", "renamed").to_string();
    book.apply("save", input.as_bytes(), &mut port).unwrap();
    assert!(port.vault.is_empty());
    let stored: Value = decode(&port.settings).unwrap();
    assert!(stored.get("defaultModelID").is_none());
    let next = &stored["services"][0];
    assert_eq!(next["id"], base["id"]);
    assert_ne!(next["models"][0]["id"], base["models"][0]["id"]);
    assert_eq!(next["models"][0]["directAnswers"], "textTools");
    assert_eq!(
        book.apply("delete", base.to_string().as_bytes(), &mut port),
        Err(Failure::Stale)
    );
    assert_eq!(
        book.apply("save", input.as_bytes(), &mut port),
        Err(Failure::Stale)
    );
    book.apply("delete", next.to_string().as_bytes(), &mut port)
        .unwrap();
    assert!(book.current.borrow().services.is_empty());
}

#[test]
fn invalid_editor_input_does_not_write_anything() {
    let (book, mut port, base) = create();
    let before = port.settings.clone();
    let mut edit = form(base, OLD, "bad\r\nheader", "one");
    assert_eq!(
        book.apply("save", edit.to_string().as_bytes(), &mut port),
        Err(Failure::Key)
    );
    edit["key"] = json!("");
    edit["models"][0]["id"] = json!(Uuid::new_v4());
    assert_eq!(
        book.apply("save", edit.to_string().as_bytes(), &mut port),
        Err(Failure::Stale)
    );
    assert_eq!(
        book.apply("language", " \u{200b}".as_bytes(), &mut port),
        Err(Failure::Language)
    );
    assert_eq!(port.settings, before);
    assert_eq!(port.vault[OLD], ORIGINAL);
    assert!(port.journal.is_empty());
}

#[test]
fn live_directory_reopens_without_secret_and_uses_the_workspace_catalog() {
    let root = std::env::temp_dir().join(format!("AndThen-service-{}", Uuid::new_v4()));
    let store = Live::open(&root, false, 4096).unwrap();
    let defaults = br#"{"services":[],"language":"en","templates":[]}"#;
    let expected = {
        let book = Book::open(store.clone(), defaults).unwrap();
        let mut port = Fake::default();
        book.apply(
            "save",
            form(Value::Null, OLD, ORIGINAL, "one")
                .to_string()
                .as_bytes(),
            &mut port,
        )
        .unwrap();
        book.apply("language", " 中文 ".as_bytes(), &mut port)
            .unwrap();
        let stored = store
            .read(|db, _| db.preference("ai", "settings"))
            .unwrap()
            .unwrap();
        assert_eq!(stored, book.projection().unwrap());
        assert!(!std::str::from_utf8(&stored).unwrap().contains(ORIGINAL));
        assert_eq!(store.revision(), 0);
        assert_eq!(
            book.apply("replace", defaults, &mut port),
            Err(Failure::Stale)
        );
        stored
    };
    drop(store);
    let reopened = Book::open(Live::open(&root, true, 4096).unwrap(), defaults).unwrap();
    assert_eq!(reopened.projection().unwrap(), expected);
    drop(reopened);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn typed_service_edits_own_the_workspace_models_and_native_port_only_handles_credentials() {
    use crate::ai::{archive::FREE, session::Session};
    use andthen_core::intelligence::TurnId;
    use profile::{Change, Edit, ModelRow};
    use std::rc::{Rc, Weak};
    struct Adapter {
        book: Weak<Book>,
        fake: Rc<RefCell<Fake>>,
        receipts: Rc<RefCell<Vec<bool>>>,
    }
    impl Platform for Adapter {
        fn write(&mut self, id: Uuid, url: &str, secret: Option<&str>) -> bool {
            // A system credential prompt may run a nested event loop.
            let book = self.book.upgrade().unwrap();
            assert_eq!(
                book.commit(Change::Language("nested".into())),
                Err(Failure::Stale)
            );
            self.fake.borrow_mut().write(id, url, secret)
        }
        fn restore_last(&mut self) -> bool {
            self.fake.borrow_mut().restore_last()
        }
        fn prepare(&mut self, _: &[u8]) -> bool {
            panic!("desktop commits cannot return a settings document to the platform")
        }
        fn finish(&mut self, committed: bool) {
            self.receipts.borrow_mut().push(committed);
            self.fake.borrow_mut().journal.clear();
        }
    }
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let fake = Rc::new(RefCell::new(Fake::default()));
    let receipts = Rc::new(RefCell::new(vec![]));
    let book = Rc::new(Book::open(Live::open(&root, false, 4096).unwrap(), &[]).unwrap());
    book.bind(Box::new(Adapter {
        book: Rc::downgrade(&book),
        fake: fake.clone(),
        receipts: receipts.clone(),
    }))
    .unwrap();
    let model = |name: &str| ModelRow {
        name: name.into(),
        ..Default::default()
    };
    let save = |url: &str, original, models| {
        Change::Save(Edit {
            original,
            name: "模型 🗂".into(),
            address: url.into(),
            endpoint: url.into(),
            key: ORIGINAL.into(),
            remove_key: false,
            models,
        })
    };
    book.commit(save(OLD, None, vec![model("一"), model("two")]))
        .unwrap();
    let old = book.profile().unwrap().services.remove(0);
    let models = book.targets(true);
    assert!(models[0].selected);
    assert_eq!(models[0].label, "模型 🗂 · 一");
    assert_eq!(book.profile().unwrap().language, "简体中文");
    let session = Session::new(TurnId::default());
    let template = Uuid::parse_str(FREE).unwrap();
    assert!(session.model_binding(&book, template, true).available);
    assert_eq!(session.target.get(), Some(models[0].id));
    assert!(!session.select_model(&book, Uuid::new_v4()));
    assert!(session.select_model(&book, models[1].id));
    assert_eq!(session.target.get(), Some(models[1].id));
    assert!(session.running.borrow().is_none());
    assert!(session.journal.borrow().is_none());
    book.commit(Change::Language(" French ".into())).unwrap();
    assert!(
        !session
            .model_binding(&book, template, false)
            .preferred_changed
    );
    assert_eq!(session.target.get(), Some(models[1].id));
    book.commit(Change::Default(models[1].id.to_string()))
        .unwrap();
    assert!(
        session
            .model_binding(&book, template, false)
            .preferred_changed
    );
    fake.borrow_mut().reject = Some(OLD.into());
    let change = save(NEW, Some(old.clone()), old.models.clone());
    assert_eq!(book.commit(change), Err(Failure::Platform));
    assert_eq!(book.profile().unwrap().services[0].address, OLD);
    assert_eq!(fake.borrow().restored, [NEW]);
    assert!(!fake.borrow().vault.contains_key(NEW));
    assert_eq!(fake.borrow().vault[OLD], ORIGINAL);
    fake.borrow_mut().reject = None;
    let mut changed = old.models.clone();
    changed[1].name = "different".into();
    book.commit(save(OLD, Some(old.clone()), changed)).unwrap();
    assert!(!session.model_binding(&book, template, false).available);
    assert!(!session.select_model(&book, models[1].id));
    assert_eq!(book.commit(Change::Delete(old)), Err(Failure::Stale));
    book.commit(Change::Delete(book.profile().unwrap().services.remove(0)))
        .unwrap();
    assert!(book.targets(true).is_empty());
    assert!(fake.borrow().vault.is_empty());
    assert_eq!(
        receipts.borrow().as_slice(),
        &[true, true, true, false, true, false, true]
    );
    assert_eq!(book.profile().unwrap().language, "French");
    drop(book);
    std::fs::remove_dir_all(root).unwrap();
}
