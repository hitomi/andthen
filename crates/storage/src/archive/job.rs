//! The reader is a locked-in-time read-only connection, not the writer.
//! Only receipts for our own seal operations may cross the snapshot boundary.
use super::{
    files::{self, Checked, Cleanup},
    mark_private,
    plan::{self, Action, Volume},
    prepare, snapshot_kind,
};
use crate::{
    DAMAGED_IMAGE, VOLUME_STALE,
    connection::{Connection, File, Mode},
    database,
    documents::Catalog,
    lifecycle,
    media::files::{io_code, vacant},
    sqlite::{Database, Result, Value::*},
};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub trait Adapter {
    /// Access the already reserved live volume via its original store.
    fn available(&mut self, id: &str) -> bool;
    fn seal(&mut self, id: &str) -> Result<()>;
    /// Injected volume codecs can check a private copy before publication.
    fn verify(&mut self, id: &str, path: &Path) -> Option<Result<()>>;
    fn report(&mut self, id: &str, outcome: Outcome);
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Missing = 1,
    Rejected,
    Copied,
    Unsealed,
}

struct Entry {
    id: String,
    number: i64,
    source: PathBuf,
    volume: Volume,
    version: i64,
    bytes: i64,
    reusable: i64,
    target: i64,
    checksum: String,
    created: f64,
    modified: f64,
}

impl Entry {
    fn name(&self) -> String {
        format!("Images-{:04}.sqlite", self.number)
    }
}

fn entries(db: &Database) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    lifecycle::directory(db, "volumes", &[], |row| {
        let mut text = |col| {
            std::str::from_utf8(row.bytes(col)?)
                .map(str::to_owned)
                .map_err(|_| DAMAGED_IMAGE)
        };
        let id = text(0)?;
        let source = PathBuf::from(text(2)?);
        let checksum = text(9)?;
        let external = !text(13)?.is_empty();
        if !andthen_core::storage::valid_uuid(id.as_bytes()) || row.integer(1) <= 0 {
            return Err(DAMAGED_IMAGE);
        }
        entries.push(Entry {
            id,
            source,
            number: row.integer(1),
            volume: Volume {
                count: row.integer(4),
                sealed: row.integer(3) != 0,
                checksum: !checksum.is_empty(),
                external,
                ..Volume::default()
            },
            version: row.integer(8),
            bytes: row.integer(5),
            reusable: row.integer(6),
            target: row.integer(7),
            checksum,
            created: row.real(10),
            modified: row.real(11),
        });
        Ok(())
    })?;
    Ok(entries)
}

fn stage<'a>(source: &Database, path: &'a Path) -> Result<Cleanup<'a>> {
    if !vacant(path)? {
        return Err(VOLUME_STALE);
    }
    let output = Connection::open_file(path, Mode::Create).map_err(|e| e.code)?;
    let cleanup = Cleanup::new(path)?;
    output.0.run(c"PRAGMA locking_mode=EXCLUSIVE", &[])?;
    source.snapshot(&output.0)?;
    drop(output);
    cleanup.check()?;
    Ok(cleanup)
}

fn open_stage(path: &Path) -> Result<Connection> {
    Connection::open(path, File::Catalog, Mode::PrepareSnapshot).map_err(|e| e.code)
}

fn catalog_path(folder: &Path) -> Result<PathBuf> {
    let file = folder.join("AndThen.sqlite");
    if !vacant(&file)? {
        return Err(-24);
    }
    Ok(file)
}

/// Standalone platform callers can lend their own private catalog reader.
/// SQLite pins its view before we enumerate any volumes.
impl Connection {
    pub fn backup(&mut self, folder: &Path, full: bool, adapter: &mut impl Adapter) -> Result<()> {
        if !self.0.read_only() {
            return Err(crate::READ_ONLY);
        }
        self.0.run(c"BEGIN", &[])?;
        let result = Catalog(&self.0).backup(folder, full, adapter);
        if result.is_err() {
            let _ = self.0.run(c"ROLLBACK", &[]);
        }
        result
    }
}

impl Catalog<'_> {
    /// The caller holds reservations until return but no long-lived writer lock.
    /// Always end the reader transaction before sealing a volume.
    pub fn backup(&self, folder: &Path, full: bool, adapter: &mut impl Adapter) -> Result<()> {
        let target = catalog_path(folder)?;
        let temp = files::temporary(folder, "sqlite");
        let mut volumes = if full {
            if self.0.scalar(
                c"SELECT EXISTS(SELECT 1 FROM operations) OR EXISTS(SELECT 1 FROM pending_writes)
                    OR EXISTS(SELECT 1 FROM publish_jobs JOIN commits USING(publication)
                    WHERE instance=(SELECT value FROM properties WHERE name='instance'))",
                &[],
            )? != 0
            {
                return Err(-22);
            }
            if self.0.scalar(
                c"SELECT EXISTS(SELECT 1 FROM volumes v WHERE v.count<=0
                  AND EXISTS(SELECT 1 FROM locations WHERE volume=v.id))",
                &[],
            )? != 0
            {
                return Err(-23);
            }
            entries(self.0)?
        } else {
            vec![]
        };
        for entry in &mut volumes {
            entry.volume.available = adapter.available(&entry.id);
        }
        let (status, steps) = plan::backup(&volumes.iter().map(|v| v.volume).collect::<Vec<_>>());
        if status != 0 {
            for step in steps {
                adapter.report(&volumes[step.index].id, Outcome::Missing);
            }
            return Err(status);
        }

        let mut cleanup = None;
        let mut frozen = None;
        let mut prepared = None;
        let mut sealed = vec![];
        let mut checked = HashMap::new();
        for step in steps {
            let i = step.index;
            match step.action {
                Action::Freeze => {
                    cleanup = Some(stage(self.0, &temp)?);
                    self.0.run(c"ROLLBACK", &[])?;
                    frozen = Some(Checked::new(&temp)?);
                }
                Action::Seal => {
                    adapter.seal(&volumes[i].id)?;
                    sealed.push(i);
                }
                Action::Prepare => {
                    frozen.as_ref().ok_or(VOLUME_STALE)?.check()?;
                    if !sealed.is_empty() {
                        let live: HashMap<_, _> = entries(self.0)?
                            .into_iter()
                            .map(|v| (v.id.clone(), v))
                            .collect();
                        // Never import catalog, usage or reference edits made during sealing.
                        for &index in &sealed {
                            let v = &mut volumes[index];
                            let newer = live.get(&v.id).ok_or(VOLUME_STALE)?;
                            if !newer.volume.sealed
                                || !newer.volume.checksum
                                || v.source != newer.source
                                || v.number != newer.number
                                || v.version.checked_add(1) != Some(newer.version)
                                || v.volume.count != newer.volume.count
                                || v.target != newer.target
                            {
                                return Err(VOLUME_STALE);
                            }
                            v.version = newer.version;
                            v.bytes = newer.bytes;
                            v.reusable = newer.reusable;
                            v.created = newer.created;
                            v.modified = newer.modified;
                            v.checksum.clone_from(&newer.checksum);
                        }
                    }
                    let mut args = vec![
                        Text(if full { "full" } else { "catalog" }),
                        Text(folder.to_str().ok_or(VOLUME_STALE)?),
                    ];
                    for &index in &sealed {
                        let v = &volumes[index];
                        args.extend([
                            Integer(v.version),
                            Integer(v.bytes),
                            Integer(v.reusable),
                            Real(v.created),
                            Real(v.modified),
                            Text(&v.checksum),
                            Text(&v.id),
                            Integer(v.volume.count),
                            Integer(v.target),
                        ]);
                    }
                    let staged = open_stage(&temp)?;
                    prepare(&staged.0, &args)?;
                    drop(staged);
                    cleanup.as_ref().ok_or(VOLUME_STALE)?.check()?;
                    prepared = Some(Checked::new(&temp)?);
                }
                Action::Copy => {
                    let v = &volumes[i];
                    let copy = files::copy(&v.source, &folder.join(v.name()), true, |path| {
                        if let Some(result) = adapter.verify(&v.id, path) {
                            return result;
                        }
                        let staged = Connection::open(&temp, File::Catalog, Mode::Read)
                            .map_err(|e| e.code)?;
                        Catalog(&staged.0).verify_volume(&v.id, path)
                    })?;
                    checked.insert(i, copy);
                }
                Action::Recheck => {
                    checked.remove(&i).ok_or(VOLUME_STALE)?.check()?;
                }
                Action::Publish => {
                    if !checked.is_empty() {
                        return Err(VOLUME_STALE);
                    }
                    prepared.take().ok_or(VOLUME_STALE)?.publish(&target)?;
                    return Ok(());
                }
                _ => return Err(DAMAGED_IMAGE),
            }
        }
        Err(DAMAGED_IMAGE)
    }
}
/// Bound to exactly the main file and WAL seen at approval. The original
/// SQLite connection is never kept open across a native confirmation sheet.
pub struct Snapshot {
    source: PathBuf,
    versions: (
        crate::media::files::Stamp,
        Option<crate::media::files::Stamp>,
    ),
    pub full: bool,
    pub count: i64,
    pub records: i64,
}

impl Snapshot {
    pub fn inspect(source: &Path) -> Result<Self> {
        use std::io::Read;
        let versions = files::versions(source)?;
        let mut header = [0; 20];
        fs::File::open(source)
            .and_then(|mut f| f.read_exact(&mut header))
            .map_err(io_code)?;
        if &header[..16] != b"SQLite format 3\0" {
            return Err(crate::INVALID_SNAPSHOT);
        }
        // Standalone backups use DELETE. Only legacy WAL snapshots need
        // a private scratch copy before the user chooses to restore.
        let read = |db: &Database| {
            if files::versions(source)? != versions {
                return Err(VOLUME_STALE);
            }
            Ok(Self {
                source: source.to_owned(),
                full: snapshot_kind(db)?,
                count: db.scalar(c"SELECT coalesce(sum(count),0) FROM volumes", &[])?,
                records: db.scalar(c"SELECT count(*) FROM records", &[])?,
                versions,
            })
        };
        let standalone =
            header[18..] == [1, 1] && crate::media::files::journals(source, false).is_ok();
        if standalone {
            let reader = Connection::open(source, File::Catalog, Mode::Read).map_err(|e| e.code)?;
            read(&reader.0)
        } else {
            let temp = files::temporary(&std::env::temp_dir(), "sqlite");
            let wal = crate::media::files::sidecar(&temp, "-wal");
            let _files = files::snapshot(source, &temp, &wal)?;
            let staged = open_stage(&temp)?;
            read(&staged.0)
        }
    }

    pub fn restore(self, folder: &Path) -> Result<()> {
        restore_from(&self.source, folder, true, Some(&self), |_, _| {})
    }
}

/// The compatibility adapter also needs a per-volume report.
pub fn restore(
    snapshot: &Path,
    folder: &Path,
    existing_parent: bool,
    adapter: &mut impl Adapter,
) -> Result<()> {
    restore_from(snapshot, folder, existing_parent, None, |id, outcome| {
        adapter.report(id, outcome)
    })
}

/// Restore to an independent, empty destination. A corrupt image file is
/// quarantined per volume. Invalid input never creates the destination.
fn restore_from(
    snapshot: &Path,
    folder: &Path,
    existing_parent: bool,
    approved: Option<&Snapshot>,
    mut report: impl FnMut(&str, Outcome),
) -> Result<()> {
    let source = snapshot.parent().ok_or(VOLUME_STALE)?;
    let exists = folder.try_exists().map_err(io_code)?;
    if exists && fs::read_dir(folder).map_err(io_code)?.next().is_some() {
        return Err(-25);
    }
    let mut parent = folder;
    if !exists {
        parent = folder.parent().ok_or(VOLUME_STALE)?;
        if !existing_parent {
            while !parent.try_exists().map_err(io_code)? {
                parent = parent.parent().ok_or(VOLUME_STALE)?;
            }
        }
    }
    let temp = files::temporary(parent, "sqlite");
    let wal = crate::media::files::sidecar(&temp, "-wal");
    let (cleanup, _log) = files::snapshot(snapshot, &temp, &wal)?;
    if let Some(expected) = approved
        && expected.versions != files::versions(snapshot)?
    {
        return Err(VOLUME_STALE);
    }
    let staged = open_stage(&temp)?;
    let db = &staged.0;
    let full = snapshot_kind(db)?;
    database::integrity(db)?;
    if !exists {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(!existing_parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(folder).map_err(io_code)?;
        if fs::read_dir(folder).map_err(io_code)?.next().is_some() {
            return Err(-25);
        }
    }
    let target = catalog_path(folder)?;
    prepare(
        db,
        &[Text("restore"), Text(folder.to_str().ok_or(VOLUME_STALE)?)],
    )?;
    let mut volumes = entries(db)?;
    for v in &mut volumes {
        v.volume.available = full && source.join(v.name()).exists();
    }
    let steps = plan::restore(full, &volumes.iter().map(|v| v.volume).collect::<Vec<_>>());
    let mut restored = vec![];
    for step in steps {
        let v = &volumes[step.index];
        let outcome = match step.action {
            Action::Missing => Outcome::Missing,
            Action::Rejected => Outcome::Unsealed,
            Action::Restore => {
                let name = v.name();
                match files::copy(&source.join(&name), &folder.join(&name), false, |p| {
                    Catalog(db).verify_volume(&v.id, p)
                }) {
                    Ok(copy) => {
                        restored.push((step.index, copy));
                        continue;
                    }
                    Err(_) => Outcome::Rejected,
                }
            }
            _ => return Err(DAMAGED_IMAGE),
        };
        if outcome != Outcome::Missing {
            reject(db, &v.id)?;
        }
        report(&v.id, outcome);
    }
    // Keep all successful receipts in a single private transaction;
    // one unreadable neighbor is never an authorization for another.
    db.transaction(|| {
        for (index, copy) in restored {
            let id = &volumes[index].id;
            let outcome = if copy.check().is_ok() {
                mark_private(db, Text(id))?;
                Outcome::Copied
            } else {
                reject(db, id)?;
                Outcome::Rejected
            };
            report(id, outcome);
        }
        Ok(())
    })?;
    database::integrity(db)?;
    crate::content::authority::provision(db, &temp, folder)?;
    drop(staged);
    cleanup.check()?;
    Checked::new(&temp)?.publish(&target)?;
    Ok(())
}
fn reject(db: &Database, id: &str) -> Result<()> {
    db.run(
        c"UPDATE properties SET value='rejected' WHERE name='restore-source:'||?",
        &[Text(id)],
    )?;
    lifecycle::changed_one(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
        outcomes: Vec<Outcome>,
    }
    impl Fixture {
        fn new() -> (Self, Connection) {
            let root = std::env::temp_dir().join(format!("AndThen-备份-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let db = Connection::open(&root.join("AndThen.sqlite"), File::Catalog, Mode::Create)
                .unwrap();
            crate::schema::install(
                &db.0,
                &[Text("open"), Integer(1), Integer(4096)],
                &crate::Request::silent(),
            )
            .unwrap();
            (
                Self {
                    root,
                    outcomes: vec![],
                },
                db,
            )
        }
        fn backup(&mut self, full: bool) -> Result<Connection> {
            let folder = self.root.join("backup");
            fs::create_dir_all(&folder).unwrap();
            let mut reader =
                Connection::open(&self.root.join("AndThen.sqlite"), File::Catalog, Mode::Read)
                    .unwrap();
            reader.backup(&folder, full, self)?;
            Connection::open(&folder.join("AndThen.sqlite"), File::Catalog, Mode::Read)
                .map_err(|e| e.code)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }
    impl Adapter for Fixture {
        fn available(&mut self, _: &str) -> bool {
            true
        }
        fn seal(&mut self, _: &str) -> Result<()> {
            panic!("already sealed")
        }
        fn verify(&mut self, _: &str, _: &Path) -> Option<Result<()>> {
            None
        }
        fn report(&mut self, _: &str, outcome: Outcome) {
            self.outcomes.push(outcome);
        }
    }

    #[test]
    fn changed_stage_is_never_published_or_left_with_its_own_sidecars() {
        let (fixture, writer) = Fixture::new();
        let folder = fixture.root.join("backup");
        fs::create_dir(&folder).unwrap();
        let path = files::temporary(&folder, "sqlite");
        let cleanup = stage(&writer.0, &path).unwrap();
        let frozen = Checked::new(&path).unwrap();
        {
            let other = Connection::open(&path, File::Catalog, Mode::PrepareSnapshot).unwrap();
            other.0.run(c"DELETE FROM records", &[]).unwrap();
            other.0.run(c"PRAGMA journal_mode=DELETE", &[]).unwrap();
        }
        assert!(frozen.check().is_err());
        drop(cleanup);
        let leftovers: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn restore_replays_wal_without_creating_a_source_index() {
        let (mut fixture, _db) = Fixture::new();
        fixture.backup(false).unwrap();
        let source = fixture.root.join("backup/AndThen.sqlite");
        let writer = open_stage(&source).unwrap();
        writer
            .0
            .run(
                c"INSERT INTO properties(name,value) VALUES('check-wal','kept')",
                &[],
            )
            .unwrap();
        let wal = crate::media::files::sidecar(&source, "-wal");
        let shm = crate::media::files::sidecar(&source, "-shm");
        let before = fs::read(&wal).unwrap();
        assert!(!before.is_empty() && !shm.exists());
        let output = fixture.root.join("restored");
        let preview = Snapshot::inspect(&source).unwrap();
        assert!(!preview.full);
        preview.restore(&output).unwrap();
        assert!(!shm.exists());
        assert_eq!(fs::read(&wal).unwrap(), before);
        let db =
            Connection::open(&output.join("AndThen.sqlite"), File::Catalog, Mode::Read).unwrap();
        assert_eq!(
            db.0.scalar(
                c"SELECT count(*) FROM properties WHERE name='check-wal' AND value='kept'",
                &[]
            ),
            Ok(1)
        );
    }

    #[test]
    fn replacing_only_the_wal_after_approval_prevents_restore() {
        let (mut fixture, _db) = Fixture::new();
        fixture.backup(false).unwrap();
        let source = fixture.root.join("backup/AndThen.sqlite");
        let writer = open_stage(&source).unwrap();
        let preview = Snapshot::inspect(&source).unwrap();
        writer
            .0
            .run(
                c"INSERT INTO properties(name,value) VALUES('new','value')",
                &[],
            )
            .unwrap();
        let output = fixture.root.join("restored");
        assert_eq!(preview.restore(&output), Err(VOLUME_STALE));
        assert!(!output.exists());
    }

    #[test]
    fn full_restore_keeps_verified_neighbors_and_never_rewrites_the_snapshot() {
        let (mut fixture, db) = Fixture::new();
        db.put_image(&fixture.root, b"first", 1, 1.).unwrap();
        let second = db.put_image(&fixture.root, b"second", 1, 2.).unwrap();
        fixture.backup(true).unwrap();
        let folder = fixture.root.join("backup");
        let original = fs::read(folder.join("AndThen.sqlite")).unwrap();
        fs::write(folder.join("Images-0001.sqlite"), b"bad").unwrap();
        let output = fixture.root.join("restored");
        restore(&folder.join("AndThen.sqlite"), &output, true, &mut fixture).unwrap();
        assert!(fixture.outcomes.contains(&Outcome::Rejected));
        assert!(fixture.outcomes.contains(&Outcome::Copied));
        assert!(!output.join("Images-0001.sqlite").exists());
        assert_eq!(fs::read(folder.join("AndThen.sqlite")).unwrap(), original);
        let restored =
            Connection::open(&output.join("AndThen.sqlite"), File::Catalog, Mode::Read).unwrap();
        fs::remove_file(folder.join("Images-0002.sqlite")).unwrap();
        assert_eq!(
            restored.image(&output, &second),
            Ok(Some(b"second".to_vec()))
        );
        assert_eq!(
            restored.0.scalar(
                c"SELECT count(*) FROM properties WHERE value='rejected'",
                &[]
            ),
            Ok(1)
        );
    }

    #[test]
    fn catalog_backup_excludes_adjacent_images_and_never_clobbers_an_existing_catalog() {
        let (mut fixture, db) = Fixture::new();
        db.put_image(&fixture.root, b"unrelated", 1, 1.).unwrap();
        fixture.backup(false).unwrap();
        let folder = fixture.root.join("backup");
        let file = "Images-0001.sqlite";
        fs::copy(fixture.root.join(file), folder.join(file)).unwrap();
        let output = fixture.root.join("restored");
        restore(&folder.join("AndThen.sqlite"), &output, true, &mut fixture).unwrap();
        assert_eq!(fixture.outcomes, [Outcome::Missing]);
        assert!(!output.join(file).exists());
        assert_eq!(
            restore(&folder.join("AndThen.sqlite"), &output, true, &mut fixture),
            Err(-25)
        );
        assert!(matches!(fixture.backup(false), Err(-24)));
    }

    #[test]
    fn recheck_catches_an_identical_replacement_and_preserves_unrelated_sidecars() {
        let (fixture, _db) = Fixture::new();
        let source = fixture.root.join("source");
        let target = fixture.root.join("target");
        let saved = fixture.root.join("saved");
        fs::write(&source, b"image").unwrap();
        let copy = files::copy(&source, &target, false, |_| Ok(())).unwrap();
        fs::rename(&target, &saved).unwrap();
        fs::copy(&saved, &target).unwrap();
        assert_eq!(copy.check(), Err(VOLUME_STALE));
        fs::remove_file(&target).unwrap();
        let stale = fixture.root.join("target-wal");
        fs::write(&stale, b"stale").unwrap();
        assert!(files::copy(&source, &target, false, |_| Ok(())).is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(stale).unwrap(), b"stale");
    }
}
