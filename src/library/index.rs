use super::*;
use metadata::{SUFFIX, existing, sidecar};
use std::{collections::HashMap, io::Cursor, time::UNIX_EPOCH};
use walkdir::WalkDir;

pub(super) fn kind(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "md" | "markdown" => "note",
        "txt" => "text",
        _ => match mime_guess::from_path(path)
            .first_or_octet_stream()
            .type_()
            .as_str()
        {
            "image" => "image",
            "audio" => "audio",
            "video" => "video",
            _ => "file",
        },
    }
}

fn modified(info: &fs::Metadata) -> Result<i64> {
    let time = info.modified()?;
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    };
    Ok(nanos.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

pub(super) fn ignored(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db")
        || (name.starts_with("._") && !name.ends_with(SUFFIX))
        || name.starts_with(".andthen-tmp-")
}

// Read and prepare searchable content before taking the SQLite write lock.
struct Entry {
    key: String,
    source: Source,
    kind: &'static str,
    size: u64,
    modified: i64,
    side: Option<i64>,
    json: String,
    searchable: String,
    body: String,
    favorite: bool,
    pinned: bool,
}

#[derive(Clone, Copy)]
enum Source {
    Direct,
    Scan(Option<(u64, i64, Option<i64>)>),
}

const BATCH_SIZE: usize = 128;

impl Library {
    pub(super) fn refresh_file(
        &self,
        key: &str,
        info: &fs::Metadata,
        skip_unchanged: bool,
    ) -> Result<bool> {
        let side = existing(&sidecar(&self.root.join(key))?)?
            .as_ref()
            .map(modified)
            .transpose()?;
        if skip_unchanged
            && self
                .db()?
                .prepare_cached(
                    "SELECT 1 FROM idx.items WHERE library=? AND path=?
                     AND size=? AND modified=? AND sidecar_modified IS ?",
                )?
                .exists(params![self.id, key, info.len(), modified(info)?, side])?
        {
            return Ok(false);
        }
        self.write_entries(&[self.entry(key, info, side, None)?], false)?;
        Ok(true)
    }

    pub fn rescan(&self) -> Result<bool> {
        self.scan(Path::new(""), false)
    }
    pub fn rebuild_index(&self) -> Result<()> {
        self.scan(Path::new(""), true).map(|_| ())
    }

    pub(super) fn scan(&self, scope: &Path, rebuild: bool) -> Result<bool> {
        ensure!(self.root.is_dir(), "Library offline");
        // Only rows present before the walk are candidates for removal. Do not
        // hold a database transaction while traversing a network directory.
        let rebuild = scope.as_os_str().is_empty()
            && (rebuild
                || self
                    .db()?
                    .prepare("SELECT 1 FROM reindex_needed WHERE library=?")?
                    .exists([self.id])?);
        let prefix = if scope.as_os_str().is_empty() {
            String::new()
        } else {
            format!("{}{}", path_key(scope)?, std::path::MAIN_SEPARATOR)
        };
        let mut old = self.db()?
            .prepare("SELECT path,size,modified,sidecar_modified FROM idx.items WHERE library=? AND instr(path,?)=1")?
            .query_map(params![self.id,prefix], |r| {
                Ok((
                    PathBuf::from(r.get::<_, String>(0)?),
                    (
                        r.get::<_, u64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ),
                ))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        let mut files = HashMap::new();
        let mut sides = HashMap::new();
        // Enumerate once. Do not probe for a missing sidecar beside every file on a NAS.
        for entry in WalkDir::new(self.root.join(scope)).follow_root_links(false) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path().strip_prefix(&self.root)?;
            let Some(name) = entry.file_name().to_str() else {
                continue;
            };
            if ignored(name) {
                continue;
            }
            if name.ends_with(SUFFIX) {
                sides.insert(path.to_owned(), modified(&entry.metadata()?)?);
            } else if path.to_str().is_some() {
                files.insert(path.to_owned(), entry.metadata()?);
            }
        }
        let mut entries = Vec::new();
        let mut changed = rebuild;
        for (path, info) in files {
            let side = sides.get(&sidecar(&path)?).copied();
            let previous = old.remove(&path);
            if !rebuild && previous == Some((info.len(), modified(&info)?, side)) {
                continue;
            }
            changed = true;
            let mut entry = self.entry(text(&path)?, &info, side, None)?;
            entry.source = Source::Scan(previous);
            entries.push(entry);
            if entries.len() == BATCH_SIZE {
                self.write_entries(&entries, rebuild)?;
                entries.clear();
            }
        }
        if !entries.is_empty() {
            self.write_entries(&entries, rebuild)?;
        }
        changed |= !old.is_empty();
        let mut missing = old.into_iter().peekable();
        while missing.peek().is_some() {
            let mut db = self.db()?;
            let tx = db.transaction()?;
            {
                let mut delete = tx.prepare_cached(
                    "DELETE FROM idx.items WHERE library=? AND path=? AND size=? AND modified=?",
                )?;
                for (path, (size, modified, _)) in missing.by_ref().take(BATCH_SIZE) {
                    delete.execute(params![self.id, text(&path)?, size, modified])?;
                }
            }
            tx.commit()?;
        }
        if rebuild {
            self.db()?
                .execute("DELETE FROM reindex_needed WHERE library=?", [self.id])?;
        }
        Ok(changed)
    }

    // Once the file or personal data is saved, cache failure must not cause a second save.
    pub(super) fn cache<T>(&self, result: Result<T>) {
        if let Err(error) = result {
            eprintln!("Library {} index update failed: {error}", self.id);
            if let Some(db) = self.libraries.pool.try_get() {
                let _ = db.execute("INSERT OR IGNORE INTO reindex_needed VALUES(?)", [self.id]);
            }
        }
    }

    pub(super) fn move_index(&self, old: &str, new: &str, info: &fs::Metadata) -> Result<()> {
        let dir = info.is_dir();
        if !dir && kind(Path::new(old)) != kind(Path::new(new)) {
            self.remove_index(old)?;
            self.refresh_file(new, info, false)?;
            return Ok(());
        }
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let mut changed = false;
        {
            let mut paths = tx.prepare(
                "UPDATE idx.items SET path=?1 || substr(path,length(?2)+1)
                 WHERE library=?3 AND (path=?2 OR (?4 AND instr(path,?5)=1)) RETURNING id,path",
            )?;
            let mut rows = paths.query(params![
                new,
                old,
                self.id,
                dir,
                format!("{old}{}", std::path::MAIN_SEPARATOR)
            ])?;
            let mut update = tx.prepare("UPDATE idx.search SET path=? WHERE rowid=?")?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let path: String = row.get(1)?;
                update.execute(params![path.to_lowercase(), id])?;
                changed = true;
            }
        }
        tx.commit()?;
        drop(db);
        if !changed && !dir {
            self.refresh_file(new, info, true)?;
        }
        Ok(())
    }

    pub(super) fn remove_index(&self, key: &str) -> Result<bool> {
        let prefix = format!("{key}{}", std::path::MAIN_SEPARATOR);
        let mut changed = false;
        loop {
            let removed = self.db()?.execute(
                "DELETE FROM idx.items WHERE id IN (
                    SELECT id FROM idx.items WHERE library=?1 AND path>=?2
                    AND (path=?2 OR instr(path,?3)=1) LIMIT ?4
                )",
                params![self.id, key, prefix, BATCH_SIZE],
            )?;
            changed |= removed > 0;
            if removed < BATCH_SIZE {
                return Ok(changed);
            }
        }
    }

    pub(super) fn index_meta(
        &self,
        key: &str,
        info: &fs::Metadata,
        side: Option<&fs::File>,
        meta: Metadata,
        json: String,
    ) -> Result<()> {
        let stamp = side.map(|f| modified(&f.metadata()?)).transpose()?;
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let id: Option<i64> = tx.query_row(
            "UPDATE idx.items SET meta=?,sidecar_modified=? WHERE library=? AND path=? RETURNING id",
            params![json, stamp, self.id, key],
            |r| r.get(0),
        ).optional()?;
        if let Some(id) = id {
            tx.execute(
                "UPDATE idx.search SET info=? WHERE rowid=?",
                params![meta.searchable(), id],
            )?;
            tx.commit()?;
            return Ok(());
        }
        drop(tx);
        drop(db);
        self.write_entries(&[self.entry(key, info, stamp, Some((meta, json)))?], false)
    }

    pub(super) fn index_saved(
        &self,
        key: &str,
        file: &fs::File,
        side: Option<&fs::File>,
        meta: Option<(Metadata, String)>,
    ) -> Result<()> {
        let stamp = side.map(|f| modified(&f.metadata()?)).transpose()?;
        self.write_entries(&[self.entry(key, &file.metadata()?, stamp, meta)?], false)
    }

    fn entry(
        &self,
        key: &str,
        info: &fs::Metadata,
        side: Option<i64>,
        known: Option<(Metadata, String)>,
    ) -> Result<Entry> {
        let path = Path::new(key);
        let file = self.root.join(path);
        let (local, favorite, pinned): (Option<String>, bool, bool) = self
            .personal()?
            .prepare_cached("SELECT meta,favorite,pinned FROM personal WHERE path=?")?
            .query_row([key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?
            .unwrap_or_default();
        let (meta, json) = if let Some(pair) = known {
            pair
        } else {
            let raw = if side.is_some() {
                fs::read_to_string(sidecar(&file)?).ok()
            } else {
                local
            };
            raw.and_then(|json| serde_json::from_str(&json).ok().map(|meta| (meta, json)))
                .unwrap_or_else(|| (Metadata::default(), "{}".into()))
        };
        let kind = kind(path);
        let body = if matches!(kind, "note" | "text") {
            fs::read_to_string(file).unwrap_or_default().to_lowercase()
        } else {
            String::new()
        };
        Ok(Entry {
            key: key.to_owned(),
            source: Source::Direct,
            kind,
            size: info.len(),
            modified: modified(info)?,
            side,
            json,
            searchable: meta.searchable(),
            body,
            favorite,
            pinned,
        })
    }

    fn write_entries(&self, entries: &[Entry], rebuild: bool) -> Result<()> {
        let db = self.db()?;
        // A scan can finish after a direct writer, even for a previously unindexed file.
        // Only replace the version seen before walking the directory.
        let mut insert = db.prepare_cached(
            "INSERT INTO idx.items(library,path,kind,size,modified,sidecar_modified,meta,favorite,pinned)
            VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(library,path) DO UPDATE SET
            kind=excluded.kind,size=excluded.size,modified=excluded.modified,sidecar_modified=excluded.sidecar_modified,
            meta=excluded.meta,favorite=excluded.favorite,pinned=excluded.pinned,
            thumbnail=CASE WHEN NOT ?10 AND modified=excluded.modified AND size=excluded.size THEN thumbnail END
            WHERE ?11 OR (size,modified,sidecar_modified) IS (?12,?13,?14) RETURNING id",
        )?;
        let mut search = db.prepare_cached(
            "INSERT OR REPLACE INTO idx.search(rowid,path,info,body) VALUES(?,?,?,?)",
        )?;
        let tx = db.unchecked_transaction()?;
        for e in entries {
            let (direct, size, modified, side) = match e.source {
                Source::Direct => (true, None, None, None),
                Source::Scan(None) => (false, None, None, None),
                Source::Scan(Some((s, m, side))) => (false, Some(s), Some(m), side),
            };
            let id: Option<i64> = insert
                .query_row(
                    params![
                        self.id, e.key, e.kind, e.size, e.modified, e.side, e.json, e.favorite,
                        e.pinned, rebuild, direct, size, modified, side
                    ],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(id) = id {
                search.execute(params![id, e.key.to_lowercase(), e.searchable, e.body])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Returns cached PNG bytes even when the source is offline.
    pub fn thumbnail(&self, path: &Path) -> Result<Option<Vec<u8>>> {
        let key = path_key(path)?;
        let Some((cached, version)) = self
            .db()?
            .query_row(
                "SELECT thumbnail, thumbnail_version FROM idx.items WHERE library=? AND path=? AND kind='image'",
                params![self.id, key],
                |r| Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        if version == THUMBNAIL_VERSION && cached.is_some() {
            return Ok(cached);
        }
        let Some(img) = self
            .resolve(path)
            .ok()
            .and_then(|p| image_processing::open(p).ok())
        else {
            return Ok(cached);
        };
        let mut bytes = Cursor::new(Vec::new());
        let Some(preview) = image_processing::thumbnail(img, 320) else {
            return Ok(cached);
        };
        preview.write_to(&mut bytes, image::ImageFormat::Png)?;
        let bytes = bytes.into_inner();
        if let Some(db) = self.libraries.pool.try_get() {
            let _ = db.execute(
                "UPDATE idx.items SET thumbnail=?, thumbnail_version=? WHERE library=? AND path=?",
                params![bytes, THUMBNAIL_VERSION, self.id, key],
            );
        }
        Ok(Some(bytes))
    }
}
