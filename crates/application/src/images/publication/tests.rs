use super::*;
use crate::library::new_record_id;
struct Root(std::path::PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn root() -> (Root, std::sync::Arc<Live>) {
    let dir = Root(std::env::temp_dir().join(new_record_id()));
    let live = Live::open(&dir.0, false, 4_294_967_296).unwrap();
    (dir, live)
}
fn photo<'a>(id: &str, data: &'a [u8], markup: Option<&'a [u8]>) -> Render<'a> {
    Render {
        origin: Origin::Screenshot,
        details: Details {
            id: id.to_string(),
            source: Some("App".into()),
            title: "截图".into(),
            dimensions: "20 × 50 px".into(),
            labels: vec!["label".into()],
            baseline: None,
            derivation: None,
        },
        image: data,
        original: b"original",
        thumbnail: Some(b"thumb"),
        markup,
        previous: None,
    }
}
#[test]
fn capture_reply_recovery_requires_the_same_authorized_key_and_frozen_layers() {
    let (_dir, live) = root();
    let id = new_record_id();
    let key = uuid::Uuid::new_v4();
    let frame = || photo(&id, b"visible", Some(b"markup"));
    let submit = |render: Render<'_>| render.publish_authorized(&live, Some(key), None, || true);
    let first = submit(frame()).unwrap();
    assert!(first.changed);
    let revision = live.revision();
    let recovered = submit(frame()).unwrap();
    assert!(!recovered.changed);
    assert_eq!(live.revision(), revision);
    assert_eq!(recovered.record.body, first.record.body);
    assert_eq!(recovered.record.attachments, first.record.attachments);
    assert!(
        frame()
            .publish_authorized(&live, Some(key), None, || false)
            .is_err()
    );
    assert!(
        frame()
            .publish_authorized(&live, Some(uuid::Uuid::new_v4()), None, || true)
            .is_err()
    );
    assert!(submit(photo(&new_record_id(), b"visible", Some(b"markup"))).is_err());
    assert!(submit(photo(&id, b"different", Some(b"markup"))).is_err());
    assert!(submit(photo(&id, b"visible", None)).is_err());
    let mut other = frame();
    other.details.source = None;
    assert!(submit(other).is_err());
    let mut other = frame();
    other.original = b"other original";
    assert!(submit(other).is_err());
    let mut edit = photo(&id, b"changed", Some(b"markup"));
    edit.details.baseline = Some(first.baseline);
    edit.previous = Some(b"markup");
    assert_eq!(edit.publish(&live).unwrap().record.version, 2);
    assert!(submit(frame()).is_err());
    live.publish_record(false, |repo| repo.remove(std::slice::from_ref(&id)))
        .unwrap();
    assert!(submit(frame()).is_err());
    assert!(live.repository(|repo| repo.body(&id)).unwrap().is_none());
}

#[test]
fn dual_layer_retry_and_stale_ocr_protect_the_current_edit() {
    let (_dir, live) = root();
    let id = new_record_id();
    let first = photo(&id, b"flattened", None).publish(&live).unwrap();
    let original = Layers::new(b"original", b"original").unwrap();
    assert!(first.changed);
    assert_eq!(first.record.references.len(), 2);
    assert_eq!(
        live.repository(|r| r.original(original.image()))
            .unwrap()
            .unwrap(),
        b"original"
    );
    let target = Target {
        id: id.clone(),
        version: 1,
        image: &first.record.digest,
        markup: None,
    };
    assert_eq!(target.inspect(&live), Ok(None));
    assert!(target.commit(&live, "识别结果").unwrap());
    assert!(!target.commit(&live, "识别结果").unwrap());
    let again = photo(&id, b"flattened", None).publish(&live).unwrap();
    assert!(!again.changed);
    assert_eq!(target.inspect(&live).unwrap().as_deref(), Some("识别结果"));
    let edit = || {
        let mut shot = photo(&id, b"flattened", Some(b"private mask"));
        shot.details.baseline = Some(Baseline {
            version: 1,
            source: Some("App".into()),
            image: Some(first.record.digest.clone()),
            original: Some(original.image().into()),
        });
        shot
    };
    let edited = edit().publish(&live).unwrap();
    assert!(edited.changed);
    assert_eq!(edited.record.version, 2);
    let doc: Value = serde_json::from_slice(&edited.record.body).unwrap();
    assert!(doc.get("ocr").is_none());
    assert_eq!(target.commit(&live, "prior"), Err(STALE));
    let wrong_masks = Target {
        version: 2,
        ..target
    };
    assert_eq!(wrong_masks.commit(&live, "old"), Err(STALE));
    assert_eq!(edit().publish(&live).err(), Some(STALE));
    let matching = Target {
        markup: Some(b"private mask"),
        ..wrong_masks
    };
    assert!(matching.commit(&live, "").unwrap());
    assert_eq!(matching.inspect(&live), Ok(Some(String::new())));
    assert!(live.repository(|r| r.pending_keys()).unwrap().is_empty());
}

#[test]
fn multi_layer_intent_waits_for_both_images_and_preserves_attachment() {
    let (_dir, live) = root();
    let (_other, staging) = root();
    let id = new_record_id();
    let published = photo(&id, b"visible", Some(b"markup"))
        .publish(&live)
        .unwrap();
    let body = serde_json::from_slice(&published.record.body).unwrap();
    let intent = intent(&published.record, &body).unwrap();
    staging
        .publish(|r| r.stage_image(&id, b"visible", 1., |_| Some(intent)))
        .unwrap();
    assert!(
        !staging
            .repository(crate::images::recover)
            .unwrap()
            .is_empty()
    );
    assert!(staging.repository(|r| r.body(&id)).unwrap().is_none());
    Render::import(
        new_record_id(),
        String::new(),
        "30 × 60 px".into(),
        b"original",
        b"thumb",
    )
    .publish(&staging)
    .unwrap();
    assert!(
        staging
            .repository(crate::images::recover)
            .unwrap()
            .is_empty()
    );
    let target = Target {
        id: id.clone(),
        version: 1,
        image: &published.record.digest,
        markup: Some(b"markup"),
    };
    assert_eq!(target.inspect(&staging), Ok(None));
    assert!(staging.repository(|r| r.pending(&id)).unwrap().is_none());
}

#[test]
fn clipboard_image_resumes_after_first_volume_creation_fails() {
    let (dir, live) = root();
    let blocker = dir.0.join("Images-0001.sqlite");
    std::fs::write(&blocker, b"unrelated file").unwrap();
    let image = b"clipboard image";
    let event = new_record_id();
    let copy = crate::input::archive::Content {
        image: Some(image),
        ..Default::default()
    };
    assert!(copy.save(&live, event.clone(), 123.).is_err());
    assert_eq!(std::fs::read(&blocker).unwrap(), b"unrelated file");
    let publication = uuid::Uuid::parse_str(&event).unwrap();
    assert_eq!(live.pending_publications().unwrap(), [publication]);
    assert!(live.receipt(publication).unwrap().is_none());
    assert!(
        live.read(|db, _| db.clipboard_owner(&event))
            .unwrap()
            .is_none()
    );
    assert!(live.backup(&dir.0.join("incomplete"), true).is_err());
    drop(live);
    std::fs::rename(&blocker, dir.0.join("unrelated")).unwrap();
    let layers = Layers::new(image, image).unwrap();
    let mut recovered = None;
    for cycle in 1..=2 {
        let live = Live::open(&dir.0, true, 1 << 30).unwrap();
        let report = crate::local::recover(&live).unwrap();
        assert!(report.images.is_empty());
        assert!(report.publications.is_empty());
        assert!(live.pending_publications().unwrap().is_empty());
        let receipt = live.receipt(publication).unwrap().unwrap();
        assert_eq!(receipt.event(), Some(publication));
        assert_eq!(live.image(layers.image()).unwrap().unwrap(), image);
        let (rows, _) = live
            .read(|db, _| db.clipboard_snapshot("", "all", true))
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].events, 1);
        let [member] = receipt.outputs() else {
            panic!("expected a single recovered image");
        };
        let owner = uuid::Uuid::from_bytes(rows[0].id);
        assert_ne!(member.id(), owner);
        assert_eq!(member.version(), Some(1));
        assert_eq!(rows[0].observations.len(), 1);
        assert_eq!(rows[0].observations[0].id, publication);
        assert_eq!(rows[0].observations[0].members, [*member]);
        let identity = (owner, *member);
        assert_eq!(*recovered.get_or_insert(identity), identity);
        live.read(|db, _| {
            assert!(db.current(owner)?.is_none());
            assert_eq!(db.current(member.id())?, Some(*member));
            let revision = db.read_revision(*member)?.unwrap();
            assert_eq!(revision.origin, Origin::Clipboard);
            assert_eq!(revision.rendered.as_deref(), Some(layers.image()));
            assert!(revision.original.is_none());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            live.read(|db, _| db.clipboard_owner(&event)).unwrap(),
            Some(rows[0].id)
        );
        live.backup(&dir.0.join(format!("full-{cycle}")), true)
            .unwrap();
    }
}

#[test]
fn interrupted_render_resumes_missing_layers_without_replacing_offline_copies() {
    let (dir, live) = root();
    live.capacity(1).unwrap();
    let id = new_record_id();
    let layers = Layers::new(b"composite", b"original").unwrap();
    // Each oversized layer seals its own volume. Block the second creation
    // after the first real append, without modifying the production writer.
    let first = dir.0.join("Images-0001.sqlite");
    let blocker = dir.0.join("Images-0002.sqlite");
    std::fs::write(&blocker, b"unrelated file").unwrap();
    assert!(
        photo(&id, b"composite", Some(b"markup"))
            .publish(&live)
            .is_err()
    );
    assert_eq!(std::fs::read(&blocker).unwrap(), b"unrelated file");
    assert_eq!(live.image(layers.image()).unwrap().unwrap(), b"composite");
    assert!(live.image(layers.original()).unwrap().is_none());
    assert!(live.repository(|r| r.body(&id)).unwrap().is_none());
    let pending = live.repository(|r| r.pending(&id)).unwrap().unwrap();
    assert!(photo(&id, b"different edit", None).publish(&live).is_err());
    assert_eq!(
        live.repository(|r| r.pending(&id)).unwrap().as_ref(),
        Some(&pending)
    );
    drop(live);
    std::fs::remove_file(&blocker).unwrap();
    let away = dir.0.join("offline");
    std::fs::rename(&first, &away).unwrap();
    {
        let live = Live::open(&dir.0, true, 1).unwrap();
        assert!(!live.repository(crate::images::recover).unwrap().is_empty());
        assert_eq!(live.repository(|r| r.pending(&id)).unwrap(), Some(pending));
        assert!(live.repository(|r| r.body(&id)).unwrap().is_none());
        assert!(live.backup(&dir.0.join("incomplete"), true).is_err());
    }
    std::fs::rename(&away, &first).unwrap();
    for cycle in 1..=2 {
        let live = Live::open(&dir.0, true, 1).unwrap();
        assert!(live.repository(crate::images::recover).unwrap().is_empty());
        assert!(live.repository(|r| r.pending_keys()).unwrap().is_empty());
        let target = Target {
            id: id.clone(),
            version: 1,
            image: layers.image(),
            markup: Some(b"markup"),
        };
        assert_eq!(target.inspect(&live), Ok(None));
        for (digest, expected) in [
            (layers.image(), &b"composite"[..]),
            (layers.original(), b"original"),
        ] {
            assert_eq!(live.image(digest).unwrap().unwrap(), expected);
            assert_eq!(
                live.read(|db, _| db.volume_locations(digest))
                    .unwrap()
                    .len(),
                1
            );
        }
        live.backup(&dir.0.join(format!("full-{cycle}")), true)
            .unwrap();
    }
}

#[test]
fn complete_layers_replay_once_and_a_late_receipt_cannot_resurrect_a_deleted_capture() {
    let (_source, source) = root();
    let (dir, live) = root();
    let id = new_record_id();
    let record = photo(&id, b"visible", Some(b"markup"))
        .publish(&source)
        .unwrap()
        .record;
    let pending = intent(&record, &serde_json::from_slice(&record.body).unwrap()).unwrap();
    live.publish(|r| r.stage_image(&id, b"visible", 1., |_| Some(pending.clone())))
        .unwrap();
    live.put_image(b"original", 2.).unwrap();
    assert!(live.repository(|r| r.body(&id)).unwrap().is_none());
    drop(live);
    let mut committed = None;
    for cycle in 1..=2 {
        let live = Live::open(&dir.0, true, 1 << 30).unwrap();
        assert!(live.publish(crate::images::recover).unwrap().is_empty());
        let body = live.repository(|r| r.body(&id)).unwrap().unwrap();
        assert_eq!(committed.get_or_insert(body.clone()), &body);
        assert!(live.repository(|r| r.pending_keys()).unwrap().is_empty());
        live.backup(&dir.0.join(format!("full-{cycle}")), true)
            .unwrap();
    }
    let live = Live::open(&dir.0, true, 1 << 30).unwrap();
    live.publish_record(false, |r| r.remove(std::slice::from_ref(&id)))
        .unwrap();
    assert!(live.publish(|r| r.resume_image(&record, &pending)).is_err());
    assert!(live.publish(crate::images::recover).unwrap().is_empty());
    assert!(live.repository(|r| r.body(&id)).unwrap().is_none());
}

#[test]
fn an_unknown_intent_cannot_be_overwritten_deleted_or_published() {
    let (_dir, live) = root();
    let id = new_record_id();
    let first = photo(&id, b"visible", None).publish(&live).unwrap();
    live.publish(|r| r.stage_image(&id, b"unrecognized", 1., |_| Some(vec![0])))
        .unwrap();
    assert!(!live.publish(crate::images::recover).unwrap().is_empty());
    assert!(photo(&id, b"new", None).publish(&live).is_err());
    assert!(
        live.publish_record(false, |r| r.remove(std::slice::from_ref(&id)))
            .is_err()
    );
    assert_eq!(
        live.repository(|r| r.body(&id)).unwrap(),
        Some(first.record.body)
    );
    assert_eq!(live.repository(|r| r.pending(&id)).unwrap(), Some(vec![0]));
}

#[test]
fn unchanged_capture_retries_its_exact_intent_and_duplicate_copies_still_add_events() {
    let (dir, live) = root();
    let id = new_record_id();
    let publish = || photo(&id, b"visible", None).publish(&live);
    let first = publish().unwrap();
    assert!(!publish().unwrap().changed);
    // Leave an authorized retry while both the original and a new volume
    // are unavailable. Reconnecting the original satisfies this intent.
    let volume = dir.0.join("Images-0001.sqlite");
    let offline = dir.0.join("offline");
    let blocker = dir.0.join("Images-0002.sqlite");
    std::fs::rename(&volume, &offline).unwrap();
    std::fs::write(&blocker, b"occupied").unwrap();
    assert!(publish().is_err());
    assert!(live.repository(|repo| repo.pending(&id)).unwrap().is_some());
    std::fs::rename(&offline, &volume).unwrap();
    let resumed = publish().unwrap();
    assert!(resumed.changed);
    assert_eq!(resumed.record.version, first.record.version);
    assert!(
        live.repository(|repo| repo.pending_keys())
            .unwrap()
            .is_empty()
    );
    assert!(!publish().unwrap().changed);

    let content = crate::input::archive::Content {
        image: Some(b"visible"),
        ..Default::default()
    };
    let copy = content.save(&live, new_record_id(), 10.).unwrap();
    assert_eq!(content.save(&live, new_record_id(), 11.).unwrap(), copy);
    let (rows, _) = live
        .read(|db, _| db.clipboard_snapshot("", "all", true))
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].events, 2);
    assert_eq!(
        live.read(|db, _| db.volume_locations(&first.record.digest))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn interrupted_publication_reuses_the_existing_render_and_stages_only_the_missing_original() {
    let (dir, live) = root();
    live.capacity(1).unwrap();
    let rendered = live.put_image(b"visible", 1.).unwrap();
    let blocker = dir.0.join("Images-0002.sqlite");
    std::fs::write(&blocker, b"occupied").unwrap();
    let id = new_record_id();
    assert!(photo(&id, b"visible", None).publish(&live).is_err());
    assert!(live.repository(|repo| repo.pending(&id)).unwrap().is_some());
    assert!(live.repository(|repo| repo.body(&id)).unwrap().is_none());
    assert_eq!(std::fs::read(&blocker).unwrap(), b"occupied");
    std::fs::remove_file(&blocker).unwrap();
    assert!(live.publish(crate::images::recover).unwrap().is_empty());
    assert!(live.repository(|repo| repo.body(&id)).unwrap().is_some());
    assert_eq!(
        live.read(|db, _| db.volume_locations(&rendered))
            .unwrap()
            .len(),
        1
    );
}
