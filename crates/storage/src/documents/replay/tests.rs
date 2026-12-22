use super::*;
use crate::{EVENT_CONFLICT, repository::Repository};
use std::path::PathBuf;
use uuid::Uuid;

const A: &str = "00000000-0000-4000-8000-00000000000A";
const B: &str = "00000000-0000-4000-8000-00000000000B";

struct Root(PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Root, Repository, String) {
    let temp = Root(std::env::temp_dir().join(Uuid::new_v4().to_string()));
    let repo = Repository::open(&temp.0).unwrap();
    let digest = repo
        .stage_image(A, b"test image", 10., |_| Some(vec![1]))
        .unwrap();
    (temp, repo, digest)
}

fn event(n: u8) -> ImageEvent {
    ImageEvent {
        id: Uuid::from_bytes([n; 16]).to_string().to_ascii_uppercase(),
        time: n as f64,
        body: br#"{"action":"copy"}"#.to_vec(),
        payload: Some(vec![n]),
    }
}
fn copy(id: &str, digest: &str, n: u8) -> ImageRecord {
    ImageRecord {
        origin: andthen_core::content::Origin::Clipboard,
        original: None,
        publication: None,
        derivation: None,
        id: id.into(),
        kind: "clipboard".into(),
        version: 1,
        created: 10.,
        used: 10.,
        pinned: Some(11.),
        body: serde_json::json!({"version":1,"imageID":digest,"tags":["saved"],"favorite":true})
            .to_string()
            .into_bytes(),
        fields: b"saved".to_vec(),
        digest: digest.into(),
        references: vec![digest.into()],
        attachments: [None, Some(vec![42]), Some(vec![n])],
        events: vec![event(n)],
    }
}
fn restage(db: &Catalog<'_>) {
    db.0.run(
        c"INSERT INTO pending_writes VALUES(?,?)",
        &[Text(B), Blob(&[2])],
    )
    .unwrap();
    db.stage_image_permit(B, &[2], Uuid::new_v4()).unwrap();
}

#[test]
fn replayed_copy_keeps_owner_and_event_identity_and_newest_preview() {
    let (_temp, repo, digest) = setup();
    let db = repo.catalog();
    db.publish_image(copy(A, &digest, 12), &[1]).unwrap();
    assert_eq!(
        db.publish_image(copy(A, &digest, 12), &[1]),
        Err(VOLUME_STALE)
    );
    for n in [16, 16, 13] {
        restage(&db);
        let mut replay = copy(B, &digest, n);
        replay.pinned = None;
        replay.body = b"{}".to_vec();
        db.publish_image(replay, &[2]).unwrap();
        assert!(repo.pending(B).unwrap().is_none());
    }
    assert!(repo.body(B).unwrap().is_none());
    assert_eq!(
        db.0.scalar(c"SELECT count(*) FROM events WHERE item=?", &[Text(A)])
            .unwrap(),
        3
    );
    assert_eq!(
        db.0.scalar(c"SELECT count(*) FROM formats", &[]).unwrap(),
        3
    );
    let mut seen = 0;
    db.browse(&[A.into()], false, |_, row| {
        seen += 1;
        assert_eq!(row.body, copy(A, &digest, 12).body);
        assert_eq!(row.pinned, Some(11.));
        assert_eq!(row.used, 16.);
        assert_eq!(row.markup, Some([42].as_slice()));
        assert_eq!(row.metadata, Some([16].as_slice()));
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, 1);
    let reference = db.history_event(event(12).id.parse().unwrap()).unwrap();
    assert_eq!(reference.len(), 1);
    assert_ne!(reference[0].id(), A.parse::<Uuid>().unwrap());
    for n in [13, 16] {
        assert_eq!(
            db.history_event(event(n).id.parse().unwrap()).unwrap(),
            reference
        );
    }
    assert!(db.current(A.parse().unwrap()).unwrap().is_none());
    let image = db.read_revision(reference[0]).unwrap().unwrap();
    assert_eq!(image.markup, Some(vec![42]));
    assert_eq!(image.rendered, Some(digest));
}

#[test]
fn conflicting_mask_or_replaced_intent_cannot_attach_a_copy() {
    let (_temp, repo, digest) = setup();
    let db = repo.catalog();
    db.publish_image(copy(A, &digest, 12), &[1]).unwrap();
    restage(&db);
    assert_eq!(
        db.publish_image(copy(B, &digest, 18), &[9]),
        Err(VOLUME_STALE)
    );
    let mut conflict = copy(B, &digest, 19);
    conflict.attachments[1] = Some(vec![43]);
    assert_eq!(db.publish_image(conflict, &[2]), Err(VOLUME_STALE));
    assert_eq!(repo.pending(B).unwrap(), Some(vec![2]));
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM events", &[]).unwrap(), 1);
    db.browse(&[A.into()], false, |_, row| {
        assert_eq!(row.markup, Some([42].as_slice()));
        assert_eq!(row.metadata, Some([12].as_slice()));
        assert_eq!(row.used, 12.);
        Ok(())
    })
    .unwrap();
}

#[test]
fn later_event_collision_rolls_back_record_attachments_index_and_prior_event() {
    let (_temp, repo, digest) = setup();
    let db = repo.catalog();
    db.publish_image(copy(A, &digest, 12), &[1]).unwrap();
    let other = repo
        .stage_image(B, b"other image", 20., |_| Some(vec![2]))
        .unwrap();
    let mut record = copy(B, &other, 12);
    record.events.push(event(11));
    assert_eq!(db.publish_image(record, &[2]), Err(EVENT_CONFLICT));
    assert_eq!(repo.pending(B).unwrap(), Some(vec![2]));
    assert!(repo.body(B).unwrap().is_none());
    for sql in [
        c"SELECT count(*) FROM events",
        c"SELECT count(*) FROM formats",
        c"SELECT count(*) FROM image_refs",
        c"SELECT count(*) FROM searchable s JOIN records r ON r.rowid=s.id WHERE r.kind='clipboard'",
        c"SELECT count(*) FROM ranking q JOIN records r ON r.id=q.item WHERE r.kind='clipboard'",
        c"SELECT count(*) FROM searchable s JOIN records r ON r.rowid=s.id WHERE r.kind='member'",
        c"SELECT count(*) FROM ranking q JOIN records r ON r.id=q.item WHERE r.kind='member'",
        c"SELECT count(*) FROM occurrences",
        c"SELECT count(*) FROM copy_details",
    ] {
        assert_eq!(db.0.scalar(sql, &[]).unwrap(), 1);
    }
    assert_eq!(
        db.0.scalar(c"SELECT count(*) FROM attachments WHERE item=?", &[Text(B)])
            .unwrap(),
        0
    );
    db.publish_image(copy(B, &other, 21), &[2]).unwrap();
    assert!(repo.pending(B).unwrap().is_none());
}
