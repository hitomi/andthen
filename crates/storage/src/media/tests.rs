use super::*;
use std::fs;

struct Root(PathBuf);
impl Root {
    fn catalog() -> (Self, Connection) {
        let path = std::env::temp_dir().join(format!("AndThen-图片-{}", new_id()));
        fs::create_dir(&path).unwrap();
        let path = path.canonicalize().unwrap();
        let db =
            Connection::open(&path.join("AndThen.sqlite"), File::Catalog, Mode::Create).unwrap();
        crate::schema::install(
            &db.0,
            &[Text("open"), Integer(1), Integer(100_000)],
            &Request::silent(),
        )
        .unwrap();
        (Self(path), db)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn chunked_image_round_trip_dedup_and_seal_at_original_limit() {
    let (root, db) = Root::catalog();
    let bytes = vec![0xab; andthen_core::volume::CHUNK_SIZE + 1];
    let id = db
        .put_image(&root.0, &bytes, bytes.len() as i64, 10.25)
        .unwrap();
    let first = root.0.join("Images-0001.sqlite");
    let file = Connection::open(&first, File::Volume, Mode::Read).unwrap();
    assert_eq!(file.0.scalar(c"SELECT count(*) FROM chunks", &[]), Ok(2));
    drop(file);
    assert_eq!(db.put_image(&root.0, &bytes, 1, 11.), Ok(id.clone()));
    assert_eq!(
        db.0.scalar(
            c"SELECT count(*) FROM volumes WHERE count=1 AND sealed=0 AND modified=10.25",
            &[]
        ),
        Ok(1)
    );
    db.put_image(&root.0, b"next", 2, 12.).unwrap();
    assert!(root.0.join("Images-0002.sqlite").is_file());
    assert_eq!(
        db.0.scalar(
            c"SELECT count(*) FROM volumes WHERE sealed AND version=2",
            &[]
        ),
        Ok(2)
    );
    assert_eq!(
        db.0.scalar(
            c"SELECT count(*) FROM volumes WHERE checksum=?",
            &[Text(&files::checksum(&first).unwrap())]
        ),
        Ok(1)
    );
    assert_eq!(db.image(&root.0, &id), Ok(Some(bytes)));
}

#[test]
fn image_discovery_checks_the_receipt_without_streaming_pixels() {
    use andthen_core::content::Availability;

    let (root, db) = Root::catalog();
    let digest = db.put_image(&root.0, b"original", 100_000, 1.).unwrap();
    let path = root.0.join("Images-0001.sqlite");
    let away = root.0.join("archive.sqlite");
    let status = || db.image_status(&root.0, &digest);
    assert_eq!(
        db.image_status(&root.0, &"00".repeat(32)),
        Ok(Availability::Missing)
    );
    assert_eq!(status(), Ok(Availability::Ready));
    fs::rename(&path, &away).unwrap();
    assert_eq!(status(), Ok(Availability::Offline));
    fs::rename(&away, &path).unwrap();
    let edit = |sql: &std::ffi::CStr| {
        let file = Connection::open(&path, File::Volume, Mode::Write).unwrap();
        file.0.run(sql, &[]).unwrap();
    };
    // A matching receipt permits discovery. Every pixel consumer still
    // rejects this copy because the bytes have changed under the digest.
    edit(c"UPDATE chunks SET bytes=zeroblob(8)");
    assert_eq!(status(), Ok(Availability::Ready));
    assert_eq!(db.original_available(&root.0, &digest), Ok(false));
    assert_eq!(db.image(&root.0, &digest), Err(DAMAGED_IMAGE));
    edit(c"UPDATE images SET size=0");
    assert_eq!(status(), Ok(Availability::Unreadable));
    edit(c"UPDATE manifest SET id='00000000-0000-0000-0000-000000000000'");
    assert_eq!(status(), Ok(Availability::Replaced));
}

#[test]
fn offline_then_new_copy_falls_back_to_reconnected_original() {
    let (root, db) = Root::catalog();
    let bytes = b"original";
    let id = db.put_image(&root.0, bytes, 100_000, 1.).unwrap();
    let path = root.0.join("Images-0001.sqlite");
    let away = root.0.join("archive.sqlite");
    fs::rename(&path, &away).unwrap();
    assert_eq!(db.image(&root.0, &id), Ok(None));
    assert_eq!(db.put_image(&root.0, bytes, 100_000, 2.), Ok(id.clone()));
    let second = root.0.join("Images-0002.sqlite");
    let file = Connection::open(&second, File::Volume, Mode::Write).unwrap();
    file.0
        .run(c"UPDATE chunks SET bytes=zeroblob(8)", &[])
        .unwrap();
    drop(file);
    assert_eq!(db.image(&root.0, &id), Err(DAMAGED_IMAGE));
    fs::rename(away, path).unwrap();
    assert_eq!(db.image(&root.0, &id), Ok(Some(bytes.to_vec())));
}

#[test]
fn recovery_checks_actual_receipt_and_replays_only_intended_location() {
    let (root, db) = Root::catalog();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .create(100_000, 1.)
        .unwrap();
    let bytes = b"pending";
    let digest = hex(&Sha256::digest(bytes));
    let args = [Text(&digest), Integer(bytes.len() as i64)];
    entry.stage(&db.0, "append", &args).unwrap();
    db.recover_media(&root.0).unwrap();
    assert_eq!(db.image(&root.0, &digest), Ok(None));
    let op = entry.stage(&db.0, "append", &args).unwrap();
    volume::append(
        &file.0,
        &[
            Text(&entry.id),
            Text(&digest),
            Text(&op),
            Blob(bytes),
            Real(2.),
        ],
        &Request::silent(),
    )
    .unwrap();
    file.0.run(c"UPDATE images SET size=99", &[]).unwrap();
    assert_eq!(db.recover_media(&root.0), Err(DAMAGED_IMAGE));
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(1));
    file.0.run(c"UPDATE images SET size=7", &[]).unwrap();
    db.recover_media(&root.0).unwrap();
    db.recover_media(&root.0).unwrap();
    assert_eq!(db.image(&root.0, &digest), Ok(Some(bytes.to_vec())));
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(0));
}

#[test]
fn never_replay_or_discard_a_stray_journal() {
    let (root, db) = Root::catalog();
    let path = root.0.join("Images-0001.sqlite");
    let journal = root.0.join("Images-0001.sqlite-wal");
    fs::write(&journal, b"foreign").unwrap();
    assert_eq!(db.put_image(&root.0, b"test", 100, 1.), Err(crate::JOURNAL));
    let args = [
        Text(&new_id()),
        Text(&new_id()),
        Text("create"),
        Integer(1),
        Text(path.to_str().unwrap()),
        Real(1.),
        Integer(100),
    ];
    db.0.transaction(|| lifecycle::stage(&db.0, &args, &Request::silent()))
        .unwrap();
    assert_eq!(db.recover_media(&root.0), Err(crate::JOURNAL));
    assert_eq!(fs::read(&journal).unwrap(), b"foreign");
    fs::remove_file(journal).unwrap();
    db.recover_media(&root.0).unwrap();
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM volumes", &[]), Ok(0));
}

#[test]
fn hard_linked_and_restored_volumes_never_become_writers() {
    let (root, db) = Root::catalog();
    let id = db.put_image(&root.0, b"one", 100_000, 1.).unwrap();
    let first = root.0.join("Images-0001.sqlite");
    let backup = root.0.join("backup");
    fs::hard_link(&first, &backup).unwrap();
    let initial = fs::read(&first).unwrap();
    db.put_image(&root.0, b"two", 100_000, 2.).unwrap();
    assert_eq!(fs::read(&first).unwrap(), initial);
    db.0.run(
        c"INSERT INTO properties SELECT 'restore-source:'||id,'awaiting' FROM volumes",
        &[],
    )
    .unwrap();
    assert_eq!(db.image(&root.0, &id), Ok(None));
    db.put_image(&root.0, b"three", 100_000, 3.).unwrap();
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM volumes", &[]), Ok(3));
}

#[test]
fn interrupted_seal_rolls_back_or_publishes_the_verified_revision() {
    let (root, db) = Root::catalog();
    let image = db.put_image(&root.0, b"first", 100_000, 1.).unwrap();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .active("next")
        .unwrap()
        .unwrap();
    entry.stage(&db.0, "seal", &[Null, Null]).unwrap();
    db.recover_media(&root.0).unwrap();
    assert_eq!(
        db.0.scalar(
            c"SELECT count(*) FROM volumes WHERE sealed=0 AND version=1",
            &[]
        ),
        Ok(1)
    );
    entry.stage(&db.0, "seal", &[Null, Null]).unwrap();
    volume::manifest(
        &file.0,
        &[Text("seal"), Text(&entry.id), Integer(1)],
        &Request::silent(),
    )
    .unwrap();
    drop(file);
    db.recover_media(&root.0).unwrap();
    assert_eq!(
        db.0.scalar(
            c"SELECT count(*) FROM volumes WHERE sealed=1 AND version=2 AND length(checksum)=64",
            &[]
        ),
        Ok(1)
    );
    assert_eq!(db.image(&root.0, &image), Ok(Some(b"first".to_vec())));
}

#[test]
fn a_relocated_volume_cannot_accept_a_stale_writer_or_receipt() {
    let (root, db) = Root::catalog();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .create(100_000, 1.)
        .unwrap();
    drop(file);
    db.0.run(
        c"UPDATE volumes SET path=?",
        &[Text(root.0.join("other.sqlite").to_str().unwrap())],
    )
    .unwrap();
    assert_eq!(
        entry.stage(&db.0, "append", &[Text("old"), Integer(3)]),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        files::modify(&entry.path, || {
            fs::rename(&entry.path, root.0.join("other.sqlite")).unwrap();
            fs::write(&entry.path, b"replacement").unwrap();
            Ok(())
        }),
        Err(VOLUME_STALE)
    );
}

#[test]
fn document_intent_precedes_any_volume_change_and_skips_existing_bytes() {
    let (root, db) = Root::catalog();
    let bytes = b"unpublished";
    let expected = hex(&Sha256::digest(bytes));
    assert_eq!(
        db.put_staged_image(&root.0, bytes, 100_000, 0., |id| {
            assert_eq!(id, expected);
            assert_eq!(db.0.scalar(c"SELECT count(*) FROM volumes", &[]), Ok(0));
            Err(crate::CANCELLED)
        }),
        Err(crate::CANCELLED)
    );
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(0));
    assert!(!root.0.join("Images-0001.sqlite").exists());
    db.put_image(&root.0, bytes, 100_000, 1.).unwrap();
    assert_eq!(
        db.put_staged_image(&root.0, bytes, 100_000, 2., |_| panic!(
            "no staging on reuse"
        )),
        Ok(expected)
    );
}

fn test_write(root: &Path, catalog: &Database, image: &[u8], reserved: &str) -> (i32, usize) {
    let reports = std::cell::Cell::new(0);
    let counter = |_: &Row| {
        reports.set(reports.get() + 1);
        Ok(())
    };
    let request = Request {
        row: Some(&counter),
    };
    let result = (|| {
        reservations(reserved)?;
        let mut writer = MediaWriter::new(catalog, root)?;
        writer.request = Some(&request);
        writer.reserved = reserved;
        writer.append(image, &hex(&Sha256::digest(image)), 100_000, 2.)
    })();
    (result.err().unwrap_or(0), reports.get())
}

#[test]
fn writer_honors_reservations_and_catalog_connection_local_triggers() {
    let (root, db) = Root::catalog();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .create(100_000, 1.)
        .unwrap();
    drop(file);
    let reservation = serde_json::to_string(&[&entry.id]).unwrap();
    assert_eq!(test_write(&root.0, &db.0, b"next", &reservation), (0, 0));
    assert_eq!(
        db.0.scalar(c"SELECT count FROM volumes WHERE number=1", &[]),
        Ok(0)
    );
    assert_eq!(
        db.0.scalar(c"SELECT count FROM volumes WHERE number=2", &[]),
        Ok(1)
    );
    db.0.run(c"CREATE TEMP TRIGGER replace_receipt AFTER INSERT ON operations WHEN NEW.action='append'
        BEGIN UPDATE operations SET id='00000000-0000-0000-0000-000000000001' WHERE volume=NEW.volume; END",&[]).unwrap();
    assert_eq!(
        test_write(&root.0, &db.0, b"interrupted", "[]"),
        (VOLUME_STALE, 0)
    );
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(1));
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM locations", &[]), Ok(1));
    assert_eq!(
        db.image(&root.0, &hex(&Sha256::digest(b"next"))),
        Ok(Some(b"next".to_vec()))
    );
}

#[test]
fn writer_reports_shared_files_and_rejects_untrusted_inputs() {
    let (root, db) = Root::catalog();
    let first = root.0.join("Images-0001.sqlite");
    fs::write(&first, b"unrelated").unwrap();
    assert_eq!(
        test_write(&root.0, &db.0, b"first", "[]"),
        (VOLUME_STALE, 1)
    );
    assert_eq!(fs::read(&first).unwrap(), b"unrelated");
    fs::remove_file(&first).unwrap();
    assert_eq!(
        test_write(&root.0, &db.0, b"first", "[1]"),
        (INVALID_ARGUMENT, 0)
    );
    assert_eq!(test_write(&root.0, &db.0, b"first", "[]"), (0, 0));
    let copy = root.0.join("copy.sqlite");
    fs::hard_link(&first, &copy).unwrap();
    let before = fs::read(&copy).unwrap();
    assert_eq!(test_write(&root.0, &db.0, b"another", "[]"), (0, 1));
    assert_eq!(fs::read(&copy).unwrap(), before);
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM volumes", &[]), Ok(2));
}

fn test_read(catalog: &Database, digest: &str, reserved: &str, mode: i64) -> (i32, Vec<i64>) {
    let keys = reservations(reserved).unwrap();
    let mut events = vec![];
    let result = find(catalog, digest, &keys, |row| {
        if mode == 0 {
            events.push(row.integer(0));
        }
        Ok(())
    });
    let status = match result {
        Ok(Lookup::Missing) => 0,
        Ok(Lookup::Verified) => {
            events.push(-1);
            0
        }
        Ok(Lookup::Unusable { .. }) if mode == 2 => {
            events.push(-3);
            0
        }
        Ok(Lookup::Unusable { code, .. }) => {
            events.push(-2);
            code
        }
        Err(code) => code,
    };
    (status, events)
}

#[test]
fn reader_restarts_on_part_zero_and_checks_without_transferring_pixels() {
    let (root, db) = Root::catalog();
    let bytes = vec![42_u8; andthen_core::volume::CHUNK_SIZE + 1];
    let digest = db.put_image(&root.0, &bytes, 10_000_000, 1.).unwrap();
    let file = root.0.join("Images-0001.sqlite");
    let archive = root.0.join("away.sqlite");
    fs::rename(&file, &archive).unwrap();
    assert_eq!(test_read(&db.0, &digest, "[]", 0), (0, vec![]));
    db.put_image(&root.0, &bytes, 10_000_000, 2.).unwrap();
    let second = Connection::open(
        &root.0.join("Images-0002.sqlite"),
        File::Volume,
        Mode::Write,
    )
    .unwrap();
    second
        .0
        .run(c"UPDATE chunks SET bytes=X'00' WHERE part=1", &[])
        .unwrap();
    drop(second);
    assert_eq!(
        test_read(&db.0, &digest, "[]", 0),
        (DAMAGED_IMAGE, vec![0, 1, -2])
    );
    assert_eq!(
        test_read(&db.0, &digest, "[]", 1),
        (DAMAGED_IMAGE, vec![-2])
    );
    assert_eq!(test_read(&db.0, &digest, "[]", 2), (0, vec![-3]));
    fs::rename(archive, file).unwrap();
    assert_eq!(
        test_read(&db.0, &digest, "[]", 0),
        (0, vec![0, 1, 0, 1, -1])
    );
    assert_eq!(test_read(&db.0, &digest, "[]", 1), (0, vec![-1]));
    assert_eq!(test_read(&db.0, &digest, "[]", 2), (0, vec![-1]));
    let mut calls = 0;
    assert_eq!(
        find(&db.0, &digest, &[], |_| {
            calls += 1;
            Err(crate::CANCELLED)
        }),
        Err(crate::CANCELLED)
    );
    assert_eq!(calls, 1);
}

#[test]
fn reader_accepts_only_one_pending_seal_revision_for_reserved_volumes() {
    use super::overview::Availability;
    let (root, db) = Root::catalog();
    let digest = db.put_image(&root.0, b"archive", 100_000, 1.).unwrap();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .active("fresh")
        .unwrap()
        .unwrap();
    let reserved = serde_json::to_string(&[&entry.id]).unwrap();
    let catalog = crate::documents::Catalog(&db.0);
    // Capture both catalog views before the file changes. The actual probe
    // runs later, when the page reader has released its database lease.
    let ordinary = catalog.volume_probe(&entry.id, false).unwrap();
    let sealing = catalog.volume_probe(&entry.id, true).unwrap();
    entry.stage(&db.0, "seal", &[Null, Null]).unwrap();
    volume::manifest(
        &file.0,
        &[Text("seal"), Text(&entry.id), Integer(1)],
        &Request::silent(),
    )
    .unwrap();
    assert_eq!(test_read(&db.0, &digest, "[]", 0), (VOLUME_STALE, vec![-2]));
    assert_eq!(test_read(&db.0, &digest, &reserved, 0), (0, vec![0, -1]));
    assert_eq!(ordinary.inspect(), (entry.number, Availability::Changed));
    assert_eq!(sealing.inspect(), (entry.number, Availability::Online));
    file.0.run(c"UPDATE manifest SET revision=3", &[]).unwrap();
    assert_eq!(sealing.inspect(), (entry.number, Availability::Changed));
    assert_eq!(
        test_read(&db.0, &digest, &reserved, 0),
        (VOLUME_STALE, vec![-2])
    );
}

#[test]
fn attached_unsealed_legacy_copy_supports_short_parts_without_becoming_a_writer() {
    let (root, db) = Root::catalog();
    let digest = db.put_image(&root.0, b"abc", 100_000, 1.).unwrap();
    let other = root.0.join("external");
    fs::create_dir(&other).unwrap();
    let path = other.join("new name.sqlite");
    fs::rename(root.0.join("Images-0001.sqlite"), &path).unwrap();
    let file = Connection::open(&path, File::Volume, Mode::Write).unwrap();
    file.0.run(c"UPDATE chunks SET bytes=X'61'", &[]).unwrap();
    file.0
        .run(c"INSERT INTO chunks VALUES(?,1,X'6263')", &[Text(&digest)])
        .unwrap();
    drop(file);
    db.0.run(
        c"UPDATE volumes SET path=?",
        &[Text(path.to_str().unwrap())],
    )
    .unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(db.image(&root.0, &digest), Ok(Some(b"abc".to_vec())));
    assert_eq!(test_read(&db.0, &digest, "[]", 0), (0, vec![0, 1, -1]));
    db.put_image(&root.0, b"new image", 100_000, 2.).unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    for (status, expected) in [
        ("awaiting", vec![]),
        ("rejected", vec![]),
        ("readonly", vec![0, 1, -1]),
    ] {
        db.0.run(c"INSERT OR REPLACE INTO properties SELECT 'restore-source:'||id,? FROM volumes WHERE number=1",&[Text(status)]).unwrap();
        assert_eq!(test_read(&db.0, &digest, "[]", 0), (0, expected));
    }
    let file = Connection::open(&path, File::Volume, Mode::Write).unwrap();
    file.0.run(c"PRAGMA user_version=99", &[]).unwrap();
    assert_eq!(
        test_read(&db.0, &digest, "[]", 0),
        (crate::INCOMPATIBLE, vec![-2])
    );
}

#[test]
fn replacing_a_pending_original_without_changing_count_invalidates_approval() {
    let (root, db) = Root::catalog();
    let catalog = crate::documents::Catalog(&db.0);
    let digest = db.put_image(&root.0, b"first", 1_000_000, 1.).unwrap();
    let other = db.put_image(&root.0, b"other", 1_000_000, 2.).unwrap();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .active("next")
        .unwrap()
        .unwrap();
    drop(file);
    let id = &entry.id;
    db.0.run(
        c"INSERT INTO pending_deletion VALUES(?,?)",
        &[Text(&digest), Text(id)],
    )
    .unwrap();
    let (count, proof) = catalog.plan_purge(id, None).unwrap().unwrap().review();
    assert_eq!(count, 1);
    assert!(catalog.reviewed_purge(id, &proof).is_ok());
    db.0.run(
        c"UPDATE pending_deletion SET digest=? WHERE volume=?",
        &[Text(&other), Text(id)],
    )
    .unwrap();
    assert!(matches!(
        catalog.reviewed_purge(id, &proof),
        Err(crate::PURGE_CHANGED)
    ));
}

#[test]
fn maintenance_binds_exact_purge_owners_and_preserves_an_independent_archive() {
    let (root, db) = Root::catalog();
    let catalog = crate::documents::Catalog(&db.0);
    let digest = db
        .put_image(&root.0, &vec![0x7a; 200_000], 1_000_000, 1.)
        .unwrap();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .active("next")
        .unwrap()
        .unwrap();
    drop(file);
    let id = &entry.id;
    let ticket = catalog.begin_seal(&root.0, id).unwrap();
    ticket.verify().unwrap().publish(&catalog).unwrap();
    let archive = root.0.join("previous.partial");
    fs::copy(&entry.path, &archive).unwrap();
    catalog.verify_volume(id, &archive).unwrap();
    db.0.run(
        c"INSERT INTO pending_deletion VALUES(?,?)",
        &[Text(&digest), Text(id)],
    )
    .unwrap();
    assert!(matches!(
        catalog.plan_purge(id, Some(&Default::default())),
        Err(crate::PURGE_CHANGED)
    ));
    let path = root.0.join("AndThen.sqlite");
    let reader = Connection::open(&path, File::Catalog, Mode::Read).unwrap();
    let check = || {
        catalog
            .plan_purge(id, None)
            .unwrap()
            .unwrap()
            .check(&crate::documents::Catalog(&reader.0))
            .unwrap()
    };
    let scanned = check();
    let other = Connection::open(&path, File::Catalog, Mode::Write).unwrap();
    other
        .0
        .run(c"INSERT INTO properties VALUES ('unrelated','1')", &[])
        .unwrap();
    drop(other);
    assert_eq!(
        scanned.apply(&catalog, &root.0, &[]),
        Err(crate::PURGE_CHANGED)
    );
    assert_eq!(
        check().apply(&catalog, &root.0, std::slice::from_ref(&digest)),
        Err(operations::PROVISIONAL)
    );
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(0));
    let stale = check();
    db.0.run(c"DELETE FROM pending_deletion", &[]).unwrap();
    assert_eq!(
        stale.apply(&catalog, &root.0, &[]),
        Err(crate::PURGE_CHANGED)
    );
    db.0.run(
        c"INSERT INTO pending_deletion VALUES(?,?)",
        &[Text(&digest), Text(id)],
    )
    .unwrap();
    assert_eq!(check().apply(&catalog, &root.0, &[]), Ok(1));
    assert_eq!(db.image(&root.0, &digest), Ok(None));
    assert!(catalog.compact_volume(&root.0, id).unwrap() > 0);
    catalog.verify_volume(id, &entry.path).unwrap();
    assert!(catalog.verify_volume(id, &archive).is_err());
    let old = Connection::open(&archive, File::Volume, Mode::Read).unwrap();
    assert_eq!(old.0.scalar(c"SELECT count(*) FROM images", &[]), Ok(1));
}

#[test]
fn abandoned_seal_ticket_survives_reservation_and_is_recovered_exactly_once() {
    let (root, db) = Root::catalog();
    let catalog = crate::documents::Catalog(&db.0);
    let digest = db.put_image(&root.0, b"rescue", 1_000_000, 1.).unwrap();
    let (entry, file) = MediaWriter::new(&db.0, &root.0)
        .unwrap()
        .active("next")
        .unwrap()
        .unwrap();
    drop(file);
    drop(catalog.begin_seal(&root.0, &entry.id).unwrap());
    operations::recover(
        &catalog,
        &root.0,
        std::slice::from_ref(&entry.id),
        || panic!("modern intent must not inspect unrelated pending writes"),
        true,
        |_, _| panic!("reserved volume"),
    )
    .unwrap();
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(1));
    db.recover_media(&root.0).unwrap();
    db.recover_media(&root.0).unwrap();
    assert_eq!(db.0.scalar(c"SELECT count(*) FROM operations", &[]), Ok(0));
    assert_eq!(
        db.0.scalar(c"SELECT version FROM volumes WHERE sealed", &[]),
        Ok(2)
    );
    assert_eq!(db.image(&root.0, &digest), Ok(Some(b"rescue".to_vec())));
}

#[test]
fn inventory_probes_offline_and_rejected_volumes_without_touching_the_original() {
    use super::overview::Availability;
    let (root, db) = Root::catalog();
    db.put_image(&root.0, b"photo", 100_000, 20.).unwrap();
    let catalog = crate::documents::Catalog(&db.0);
    let read = || {
        catalog
            .overview(&Default::default())
            .unwrap()
            .volumes
            .remove(0)
    };
    let live = read();
    assert_eq!(live.availability, Availability::Online);
    assert_eq!(live.images, 1);
    let probe = catalog.volume_probe(&live.id, false).unwrap();
    let offline = root.0.join("archive");
    fs::rename(&live.path, &offline).unwrap();
    assert_eq!(read().availability, Availability::Missing);
    assert_eq!(probe.inspect(), (live.number, Availability::Missing));
    fs::rename(&offline, &live.path).unwrap();
    assert_eq!(probe.inspect(), (live.number, Availability::Online));
    for (source, state) in [
        ("awaiting", Availability::Awaiting),
        ("rejected", Availability::Rejected),
        ("readonly", Availability::Online),
    ] {
        db.0.run(c"INSERT OR REPLACE INTO properties SELECT 'restore-source:'||id,? FROM volumes WHERE number=1",&[Text(source)]).unwrap();
        let v = read();
        assert!(v.external);
        assert_eq!(v.availability, state);
        assert_eq!(
            catalog.volume_probe(&v.id, false).unwrap().inspect(),
            (v.number, state)
        );
        assert_eq!(
            catalog.restoration(&Default::default()).unwrap().volumes[0].availability,
            state
        );
    }
    assert_eq!(
        fs::read_dir(&root.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("Images-"))
            .count(),
        1
    );
}
