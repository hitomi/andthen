//! Sole owner of catalog and volume access in the active workspace.
//! Keep the single connection on its owner thread. A page contains previews
//! only. Original bytes are resolved from the volume on an explicit action.
use crate::{
    INCOMPATIBLE, Request, catalog,
    connection::{Connection, File, Mode},
    documents::Catalog,
    records, schema,
    sqlite::{INVALID_ARGUMENT, Result, Value::*},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

const DEFAULT_TARGET: i64 = 4_294_967_296;
const CANNOT_OPEN: i32 = 14;

pub struct Repository {
    pub(crate) db: Connection,
    pub(crate) root: PathBuf,
    pub(crate) target: i64,
    pub(crate) invalid_target: bool,
    pub(crate) indexed: bool,
}

impl Repository {
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_at(root, false, DEFAULT_TARGET)
    }

    pub(crate) fn open_at(root: &Path, existing: bool, fallback: i64) -> Result<Self> {
        if root.is_symlink() {
            return Err(INCOMPATIBLE);
        }
        if !existing {
            let mut dir = fs::DirBuilder::new();
            dir.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                dir.mode(0o700);
            }
            dir.create(root).map_err(|_| CANNOT_OPEN)?;
        }
        let root = root.canonicalize().map_err(|_| CANNOT_OPEN)?;
        let path = root.join("AndThen.sqlite");
        let create = !path.try_exists().map_err(|_| CANNOT_OPEN)?;
        if create && existing {
            return Err(CANNOT_OPEN);
        }
        if create {
            for file in fs::read_dir(&root).map_err(|_| CANNOT_OPEN)? {
                let name = file
                    .map_err(|_| CANNOT_OPEN)?
                    .file_name()
                    .to_string_lossy()
                    .to_lowercase();
                if name.starts_with("images-")
                    || name.starts_with("andthen.sqlite-")
                    || name.ends_with(".sqlite")
                {
                    return Err(INCOMPATIBLE);
                }
            }
        }
        let db = Connection::open(
            &path,
            File::Catalog,
            if create { Mode::Create } else { Mode::Write },
        )
        .map_err(|e| e.code)?;
        let sql = &db.0;
        let indexed = sql.scalar(
            c"SELECT EXISTS(SELECT 1 FROM pragma_module_list WHERE name='fts5')",
            &[],
        )? != 0;
        let (target,invalid_target) = sql.transaction(|| {
            let silent = Request::silent();
            let capacity = schema::open(sql, create, fallback)?;
            // Rebuild from authoritative envelopes before attempting an FTS-only
            // refresh. Keep the healthy open path bounded to existence checks.
            if !create && (sql.scalar(c"SELECT NOT EXISTS(SELECT 1 FROM sqlite_master
                  WHERE type='table' AND name='searchable')",&[])?!=0 ||
                sql.scalar(c"SELECT NOT EXISTS(SELECT 1 FROM searchable)
                  AND EXISTS(SELECT 1 FROM records)",&[])?!=0) {
                Catalog(sql).rebuild_search_in_transaction(andthen_core::search::fields)?;
            }
            // An older OS SQLite may omit FTS5. Keep the exact index searchable
            // and force the regular cache rebuild when reopened with FTS5.
            if indexed {
                let stale = sql.scalar(
                    c"SELECT NOT EXISTS(SELECT 1 FROM properties WHERE name='search' AND value='adjacent-1')
                      OR NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='search_fts')", &[])?;
                if stale != 0 {
                    schema::index(sql,&[Text("rebuild"),Text("adjacent-1")],&silent)?;
                }
            } else {
                sql.run(c"INSERT INTO properties VALUES('search','exact-1')
                    ON CONFLICT(name) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",&[])?;
            }
            Ok(capacity)
        })?;
        if create {
            crate::content::authority::provision(sql, &path, &root)?;
        }
        Ok(Self {
            db,
            root,
            target,
            invalid_target,
            indexed,
        })
    }

    pub fn reconcile_media(
        &self,
        protected: impl FnOnce() -> Result<Vec<String>>,
        mut issue: impl FnMut(i32),
    ) -> Result<()> {
        crate::media::operations::recover(
            &self.catalog(),
            &self.root,
            &[],
            protected,
            true,
            |_, result| match result {
                Err(code) => issue(code),
                Ok(v) if v != 0 => issue(v as i32),
                _ => (),
            },
        )
    }
    pub fn recover(&self) -> Result<()> {
        self.db.recover_media(&self.root)
    }
    /// A digest alone cannot restore pixels after process loss. Persist
    /// unlocated layers and their intent together before the first append.
    /// Consuming the exact intent also releases its temporary bytes.
    pub(crate) fn stage_layers(
        &self,
        id: &str,
        intent: &[u8],
        layers: &[(&str, &[u8])],
        output: Option<&crate::documents::ImageRecord>,
    ) -> Result<()> {
        let db = &self.db.0;
        db.transaction(|| {
            db.run(
                c"INSERT INTO pending_writes(id,intent) VALUES(?,?)",
                &[Text(id), Blob(intent)],
            )?;
            let publication = output
                .and_then(|record| {
                    record
                        .publication
                        .or_else(|| record.derivation.as_ref().map(|d| d.key))
                })
                .unwrap_or_else(uuid::Uuid::new_v4);
            self.catalog().stage_image_permit(id, intent, publication)?;
            if let Some(record) = output {
                self.catalog().stage_derivation(record)?;
            }
            for &(digest, bytes) in layers {
                db.run(
                    c"INSERT INTO pending_layers SELECT ?1,?2,?3
                        WHERE NOT EXISTS(SELECT 1 FROM locations WHERE digest=?2)",
                    &[Text(id), Text(digest), Blob(bytes)],
                )?;
            }
            Ok(())
        })
    }

    pub fn stage_image(
        &self,
        id: &str,
        bytes: &[u8],
        now: f64,
        encode: impl FnOnce(&str) -> Option<Vec<u8>>,
    ) -> Result<String> {
        self.db
            .put_staged_image(&self.root, bytes, self.target, now, |digest| {
                let intent = encode(digest).ok_or(INVALID_ARGUMENT)?;
                self.stage_layers(id, &intent, &[(digest, bytes)], None)?;
                self.catalog().approved_image(id)?;
                Ok(())
            })
    }
    pub fn pending_keys(&self) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        self.db
            .0
            .query(c"SELECT id FROM pending_writes", &[], |r| {
                keys.push(
                    std::str::from_utf8(r.bytes(0)?)
                        .map_err(|_| INVALID_ARGUMENT)?
                        .to_owned(),
                );
                Ok(())
            })?;
        Ok(keys)
    }
    pub fn pending(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let mut value = None;
        self.db.0.query(
            c"SELECT intent FROM pending_writes WHERE id=?",
            &[Text(id)],
            |r| {
                value = Some(r.bytes(0)?.to_owned());
                Ok(())
            },
        )?;
        Ok(value)
    }
    pub fn original_available(&self, digest: &str) -> Result<bool> {
        self.db.original_available(&self.root, digest)
    }
    /// Discovery only. A matching volume and receipt say where to read,
    /// never that the image bytes have passed verification.
    pub fn image_status(&self, digest: &str) -> Result<andthen_core::content::Availability> {
        self.db.image_status(&self.root, digest)
    }
    pub fn catalog(&self) -> Catalog<'_> {
        Catalog(&self.db.0)
    }

    pub fn body(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let mut body = None;
        self.db
            .0
            .query(c"SELECT body FROM records WHERE id=?", &[Text(id)], |r| {
                body = Some(r.bytes(0)?.to_owned());
                Ok(())
            })?;
        Ok(body)
    }

    pub fn original(&self, digest: &str) -> Result<Option<Vec<u8>>> {
        self.db.image(&self.root, digest)
    }

    pub(crate) fn index_body(&self, id: &str, body: &[u8]) -> Result<()> {
        let db = &self.db.0;
        let row = db.scalar(c"SELECT rowid FROM records WHERE id=?", &[Text(id)])?;
        if self.indexed {
            catalog::index_body(db, row, body)
        } else {
            let fields = andthen_core::search::fields(body)?;
            db.run(
                c"INSERT OR REPLACE INTO searchable VALUES(?,?,1)",
                &[Integer(row), Blob(&fields)],
            )
        }
    }

    pub fn remove(&self, ids: &[String]) -> Result<()> {
        self.remove_checked(ids, |_| Ok(()))
    }

    /// Never release the SQLite writer between the final review and deletion.
    pub fn remove_checked(
        &self,
        ids: &[String],
        verify: impl FnOnce(Catalog<'_>) -> Result<()>,
    ) -> Result<()> {
        let db = &self.db.0;
        db.transaction(|| {
            verify(self.catalog())?;
            let history_pending = db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM commits WHERE purpose='history' AND state='pending'
                    AND instance=(SELECT value FROM properties WHERE name='instance'))",
                &[],
            )? != 0;
            // A grouped copy is removed as a whole observation. Deleting an
            // arbitrary member would silently change its ordered identity.
            for id in ids{
                if history_pending && db.scalar(
                    c"SELECT EXISTS(SELECT 1 FROM records WHERE id=? AND kind='clipboard')",
                    &[Text(id)],
                )? != 0 {
                    return Err(crate::VOLUME_STALE);
                }
                if db.scalar(c"SELECT EXISTS(SELECT 1 FROM records WHERE id=? AND kind='member')",&[Text(id)])?!=0{
                    return Err(crate::VOLUME_STALE)
                }
            }
            // A plist intent may refer to the same clipboard content under a
            // provisional ID. Never resurrect a removed entry on reconnect.
            if db.scalar(c"SELECT EXISTS(SELECT 1 FROM pending_writes)", &[])? != 0 {
                for id in ids {
                    if db.scalar(c"SELECT EXISTS(SELECT 1 FROM pending_writes WHERE id=?1)
                        OR EXISTS(SELECT 1 FROM records WHERE id=?1 AND kind='clipboard' AND fingerprint LIKE 'image:%')",
                        &[Text(id)])? != 0 {
                        return Err(INCOMPATIBLE);
                    }
                }
            }
            self.delete_records(ids)
        })
    }
    pub(crate) fn delete_records(&self, ids: &[String]) -> Result<()> {
        let db = &self.db.0;
        let keys = ids.iter().map(|id| Text(id)).collect::<Vec<_>>();
        records::delete_with(db, &keys, &Request::silent(), |row| {
            if self.indexed {
                catalog::set_fields(db, row.integer(0), None)
            } else {
                db.run(
                    c"DELETE FROM searchable WHERE id=?",
                    &[Integer(row.integer(0))],
                )
            }
        })
    }
}
