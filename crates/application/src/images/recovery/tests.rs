use super::*;
use andthen_storage::repository::Repository;
use serde_json::json;
use uuid::Uuid;

const A: &str = "00000000-0000-4000-8000-00000000000A";
const B: &str = "00000000-0000-4000-8000-00000000000B";
const C: &str = "00000000-0000-4000-8000-00000000000C";
const D: &str = "00000000-0000-4000-8000-00000000000D";

fn data(id: &str, kind: &str, image: &str, original: &str) -> Vec<u8> {
    let mut item = plist::to_value(&json!({
        "id":id,"kind":kind,"version":3,"title":"图片","text":"",
        "imageID":image,"originalID":original,"favorite":false,"tags":[],"comment":"old",
        "events":[],"filePaths":[],"attachments":[image],"searchTerms":[]
    }))
    .unwrap()
    .into_dictionary()
    .unwrap();
    if kind == "capture" {
        item.insert("origin".into(), Value::String("screenshot".into()));
    }
    item.insert("markup".into(), Value::Data(vec![0, 7, 2]));
    item.insert("created".into(), Value::Date(UNIX_EPOCH.into()));
    item.insert("lastUsed".into(), Value::Date(UNIX_EPOCH.into()));
    item.insert("pinned".into(), Value::Date(UNIX_EPOCH.into()));
    let mut root = Dictionary::new();
    root.insert("item".into(), Value::Dictionary(item));
    root.insert("extension".into(), Value::Data(vec![3, 2, 1]));
    if kind == "clipboard" {
        let mut event = Dictionary::new();
        event.insert("id".into(), Value::String(D.into()));
        event.insert("action".into(), Value::String("copy".into()));
        event.insert("date".into(), Value::Date(UNIX_EPOCH.into()));
        event.insert("payload".into(), Value::Data(vec![0, 48, 0]));
        root.insert("event".into(), Value::Dictionary(event));
    }
    let mut bytes = vec![];
    Value::Dictionary(root)
        .to_writer_binary(&mut bytes)
        .unwrap();
    bytes
}

#[test]
fn restored_edit_merges_only_inspector_fields_and_preserves_originals() {
    let bytes = data(A, "capture", "a", "b");
    assert!(Intent::decode(B, &bytes).is_none());
    let mut write = Intent::decode(A, &bytes).unwrap();
    assert_eq!(write.references.len(), 2);
    let body = |version| {
        json!({"id":A,"kind":"capture","origin":"screenshot","version":version,"favorite":true,"tags":["中文"],"comment":"now"}).to_string()
    };
    assert!(write.merge(A, body(4).as_bytes(), None).is_err());
    for pin in [Some(1234.25), None] {
        let result = write.merge(A, body(2).as_bytes(), pin).unwrap();
        let read = Intent::decode(A, &result).unwrap();
        assert_eq!(write.references, read.references);
        let root = read.document.as_dictionary().unwrap();
        assert_eq!(root["extension"].as_data().unwrap(), [3, 2, 1]);
        let row = root["item"].as_dictionary().unwrap();
        assert_eq!(row["markup"].as_data().unwrap(), [0, 7, 2]);
        assert_eq!(row["favorite"].as_boolean(), Some(true));
        assert_eq!(row["comment"].as_string(), Some("now"));
        assert_eq!(row["tags"].as_array().unwrap()[0].as_string(), Some("中文"));
        assert_eq!(row.get("pinned").is_some(), pin.is_some());
    }
}

struct Directory(std::path::PathBuf);
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn clipboard_recovery_cannot_claim_another_available_original() {
    let root = Directory(std::env::temp_dir().join(format!("AndThen-{}", Uuid::new_v4())));
    let repo = Repository::open(&root.0).unwrap();
    let original = repo
        .stage_image(A, b"private", 1., |digest| {
            Some(data(A, "capture", digest, digest))
        })
        .unwrap();
    assert!(recover(&repo).unwrap().is_empty());
    repo.stage_image(B, b"visible", 2., |digest| {
        Some(data(B, "clipboard", digest, &original))
    })
    .unwrap();
    let pending = repo.pending(B).unwrap().unwrap();
    let publication = repo.catalog().image_publication_key(B).unwrap().unwrap();
    assert_eq!(recover(&repo).unwrap(), [DAMAGED]);
    assert_eq!(repo.pending(B).unwrap(), Some(pending));
    assert!(repo.catalog().read_receipt(publication).unwrap().is_none());
    assert!(repo.catalog().clipboard_owner(D).unwrap().is_none());
    assert!(repo.body(B).unwrap().is_none());
}

#[test]
fn replay_isolates_damaged_and_unavailable_intents_from_valid_copies_and_captures() {
    let root = Directory(std::env::temp_dir().join(format!("AndThen-{}", Uuid::new_v4())));
    let repo = Repository::open(&root.0).unwrap();
    repo.stage_image(A, b"bad", 1., |_| Some(vec![0])).unwrap();
    repo.stage_image(B, b"incomplete", 2., |hash| {
        Some(data(B, "capture", hash, "missing"))
    })
    .unwrap();
    repo.stage_image(C, b"copied", 3., |hash| {
        Some(data(C, "clipboard", hash, hash))
    })
    .unwrap();
    let publication = repo.catalog().image_publication_key(C).unwrap().unwrap();
    repo.stage_image(D, b"captured", 4., |hash| {
        Some(data(D, "capture", hash, hash))
    })
    .unwrap();
    assert!(protected(&repo.catalog()).is_err());
    for _ in 0..2 {
        assert_eq!(recover(&repo).unwrap().len(), 2);
        for key in [A, B] {
            assert!(repo.body(key).unwrap().is_none());
            assert!(repo.pending(key).unwrap().is_some());
        }
        for key in [C, D] {
            assert!(repo.body(key).unwrap().is_some());
            assert!(repo.pending(key).unwrap().is_none());
        }
        let (entries, _) = repo.catalog().clipboard_snapshot("", "all", true).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].events, 1);
        assert_eq!(entries[0].id, *Uuid::parse_str(C).unwrap().as_bytes());
        assert_eq!(
            repo.catalog().clipboard_owner(D).unwrap(),
            Some(entries[0].id)
        );
        let receipt = repo.catalog().read_receipt(publication).unwrap().unwrap();
        let event = Uuid::parse_str(D).unwrap();
        assert_eq!(receipt.member(0), Some((event, 0)));
        assert_eq!(
            repo.catalog().history_event(event).unwrap(),
            receipt.outputs()
        );
        assert_eq!(receipt.outputs().len(), 1);
        let member = receipt.outputs()[0];
        assert_ne!(member.id().into_bytes(), entries[0].id);
        let image = repo.catalog().read_revision(member).unwrap().unwrap();
        assert_eq!(image.origin, Origin::Clipboard);
        assert_eq!(image.markup, Some(vec![0, 7, 2]));
        assert!(image.original.is_none());
    }
}
