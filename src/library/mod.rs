//! A library is an ordinary directory. Only the local index is disposable.
//! Filesystem and SQLite operations are blocking. Run them off the UI thread.
mod files;
mod index;
mod metadata;
mod query;
mod watch;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub use metadata::Metadata;
pub use query::{Item, Query};

const THUMBNAIL_VERSION: i64 = 3;

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Filing {
    #[default]
    None,
    Type,
    Year,
    YearMonth,
    YearMonthDay,
    TypeYearMonth,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub name: String,
    pub read_only: bool,
    pub new_metadata_local: bool,
    pub inbox: PathBuf,
    pub filing: Filing,
}

pub struct Libraries {
    db: Connection,
    local: PathBuf,
}

pub struct Library<'a> {
    db: &'a Connection,
    meta: std::cell::OnceCell<Connection>,
    local: &'a Path,
    id: i64,
    root: PathBuf,
    options: Options,
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().context("Path is not valid UTF-8")
}

// Use the same key for user-supplied paths and paths returned by directory scans.
fn path_key(path: &Path) -> Result<String> {
    relative(path)?;
    let normalized: PathBuf = path.components().collect();
    Ok(text(&normalized)?.to_owned())
}

fn relative(path: &Path) -> Result<()> {
    ensure!(
        path.components().all(|c| matches!(c, Component::Normal(_))),
        "Expected a relative library path"
    );
    #[cfg(windows)]
    ensure!(!text(path)?.contains(':'), "Invalid Windows path");
    Ok(())
}

pub fn local_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("Missing local data folder")?
        .join("AndThen Next"))
}

impl Libraries {
    pub fn open_local() -> Result<Self> {
        Self::open(&local_dir()?)
    }

    /// Pass an app-local directory outside all mounted roots.
    pub fn open(local: &Path) -> Result<Self> {
        fs::create_dir_all(local)?;
        let local = local.canonicalize()?;
        let db = Connection::open(local.join("Library.sqlite"))?;
        db.execute(
            "ATTACH DATABASE ? AS idx",
            [text(&local.join("Index.sqlite"))?],
        )?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let tx = db.unchecked_transaction()?;
        let old_search = tx.query_row(
            "SELECT count(*)=1 FROM pragma_table_info('search', 'idx')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if old_search {
            tx.execute_batch("DROP TABLE idx.search; DROP INDEX IF EXISTS idx.recent;")?;
        }
        tx.execute_batch(include_str!("schema.sql"))?;
        let legacy = local.join("screenshot-library");
        let mut migrated = false;
        if tx.query_row("PRAGMA main.user_version", [], |r| r.get::<_, i64>(0))? == 0 {
            if let Ok(value) = fs::read_to_string(&legacy)
                && let Ok(id) = value.trim().parse::<i64>()
            {
                migrated = tx.execute(
                    "INSERT OR IGNORE INTO screenshot_library SELECT 1,id FROM libraries WHERE id=? AND mounted=1",
                    [id],
                )? == 1;
            }
            tx.execute_batch("PRAGMA main.user_version=1")?;
        }
        if tx.query_row("PRAGMA idx.user_version", [], |row| row.get::<_, i64>(0))? == 0 {
            tx.execute_batch(
                "ALTER TABLE idx.items ADD COLUMN thumbnail_version INTEGER NOT NULL DEFAULT 0;
                              PRAGMA idx.user_version=1;",
            )?;
        }
        if old_search {
            tx.execute(
                "INSERT OR IGNORE INTO reindex_needed SELECT id FROM libraries",
                [],
            )?;
        }
        tx.commit()?;
        if migrated {
            let _ = fs::remove_file(legacy);
        }
        Ok(Self { db, local })
    }

    fn library(&self, row: &rusqlite::Row<'_>) -> Result<Library<'_>> {
        Ok(Library {
            db: &self.db,
            local: &self.local,
            meta: Default::default(),
            id: row.get(0)?,
            root: PathBuf::from(row.get::<_, String>(1)?),
            options: serde_json::from_str(&row.get::<_, String>(2)?)?,
        })
    }

    pub fn list(&self) -> Result<Vec<Library<'_>>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,root,options FROM libraries WHERE mounted=1 ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut libraries = Vec::new();
        while let Some(row) = rows.next()? {
            libraries.push(self.library(row)?);
        }
        Ok(libraries)
    }

    pub fn get(&self, id: i64) -> Result<Library<'_>> {
        let mut stmt = self
            .db
            .prepare_cached("SELECT id,root,options FROM libraries WHERE mounted=1 AND id=?")?;
        let mut rows = stmt.query([id])?;
        self.library(rows.next()?.context("Library not mounted")?)
    }

    pub fn screenshot_library(&self) -> Result<Option<Library<'_>>> {
        let mut stmt = self.db.prepare(
            "SELECT id,root,options FROM libraries JOIN screenshot_library ON library=id WHERE mounted=1"
        )?;
        let mut rows = stmt.query([])?;
        rows.next()?.map(|row| self.library(row)).transpose()
    }

    pub fn set_screenshot_library(&self, id: i64) -> Result<()> {
        ensure!(self.db.execute(
            "INSERT OR REPLACE INTO screenshot_library SELECT 1,id FROM libraries WHERE mounted=1 AND id=?",
            [id],
        )? == 1, "Library not mounted");
        Ok(())
    }

    pub fn create(&self, root: &Path, options: Options) -> Result<Library<'_>> {
        fs::create_dir(root)?;
        self.mount(root, options)
    }

    /// Mounting does not write to the root or wait for a directory scan.
    pub fn mount(&self, root: &Path, mut options: Options) -> Result<Library<'_>> {
        relative(&options.inbox)?;
        let root = root.canonicalize()?;
        ensure!(root.is_dir(), "Expected a directory");
        let overlaps = |p: &Path| root.starts_with(p) || p.starts_with(&root);
        ensure!(
            !overlaps(&self.local) && !self.list()?.iter().any(|l| overlaps(&l.root)),
            "Overlapping library roots"
        );
        if options.name.is_empty() {
            options.name = text(&root)?
                .rsplit(std::path::MAIN_SEPARATOR)
                .next()
                .unwrap_or_default()
                .to_owned();
        }
        let id = self.db.query_row(
            "INSERT INTO libraries(root,options) VALUES(?,?)
             ON CONFLICT(root) DO UPDATE SET mounted=1,options=excluded.options RETURNING id",
            params![text(&root)?, serde_json::to_string(&options)?],
            |row| row.get(0),
        )?;
        Ok(Library {
            db: &self.db,
            local: &self.local,
            meta: Default::default(),
            id,
            root,
            options,
        })
    }

    pub fn configure(&mut self, id: i64, options: Options) -> Result<()> {
        relative(&options.inbox)?;
        ensure!(
            self.db.execute(
                "UPDATE libraries SET options=? WHERE id=?",
                params![serde_json::to_string(&options)?, id]
            )? == 1,
            "Library not mounted"
        );
        Ok(())
    }

    pub fn unmount(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM idx.items WHERE library=?", [id])?;
        tx.execute("DELETE FROM screenshot_library WHERE library=?", [id])?;
        tx.execute("UPDATE libraries SET mounted=0 WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }
}

impl Library<'_> {
    fn personal(&self) -> Result<&Connection> {
        if let Some(db) = self.meta.get() {
            return Ok(db);
        }
        let dir = self.local.join("Libraries").join(self.id.to_string());
        fs::create_dir_all(&dir)?;
        let db = Connection::open(dir.join("Meta.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS personal (
            path TEXT PRIMARY KEY NOT NULL, meta TEXT,
            favorite INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0
        )",
        )?;
        Ok(self.meta.get_or_init(|| db))
    }

    pub fn id(&self) -> i64 {
        self.id
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn options(&self) -> &Options {
        &self.options
    }
    pub fn online(&self) -> bool {
        self.root.is_dir()
    }

    pub fn resolve(&self, path: &Path) -> Result<PathBuf> {
        resolve(&self.root, path)
    }

    fn inspect(&self, path: &Path) -> Result<(PathBuf, fs::Metadata)> {
        inspect(&self.root, path)
    }
}

/// Resolve a known library-relative path without opening the index.
pub fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    inspect(root, path).map(|(file, _)| file)
}

fn inspect(root: &Path, path: &Path) -> Result<(PathBuf, fs::Metadata)> {
    relative(path)?;
    let mut full = root.to_owned();
    let mut components = path.components().peekable();
    while let Some(part) = components.next() {
        full.push(part);
        let info = fs::symlink_metadata(&full)?;
        ensure!(!info.is_symlink(), "Library links are not followed");
        if components.peek().is_none() {
            return Ok((full, info));
        }
    }
    Ok((full, root.metadata()?))
}
