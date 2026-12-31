//! A library is an ordinary directory. Only the local index is disposable.
//! Filesystem and SQLite operations are blocking. Run them off the UI thread.
mod database;
mod files;
mod index;
mod metadata;
mod query;
mod watch;

use anyhow::{Context, Result, ensure};
use database::Database;
use once_cell::sync::OnceCell;
use parking_lot::{Mutex, MutexGuard};
use r2d2::{Pool, PooledConnection};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

pub use metadata::Metadata;
pub use query::{Item, Query};

const THUMBNAIL_VERSION: i64 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Destination {
    Screenshots,
    Clipboard,
}

impl Destination {
    fn table(self) -> &'static str {
        match self {
            Self::Screenshots => "screenshot_library",
            Self::Clipboard => "clipboard_library",
        }
    }
}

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

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub name: String,
    pub read_only: bool,
    pub new_metadata_local: bool,
    pub inbox: PathBuf,
    pub filing: Filing,
}

type Personal = Arc<OnceCell<Mutex<Connection>>>;

#[derive(Clone)]
pub struct Libraries {
    pool: Pool<Database>,
    local: Arc<Path>,
    personal: Arc<Mutex<HashMap<i64, Personal>>>,
}

#[derive(Clone)]
pub struct Library {
    libraries: Libraries,
    meta: Personal,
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
    /// Shared by all background tasks. A failed first open can be retried.
    pub fn local() -> Result<&'static Self> {
        static LOCAL: OnceCell<Libraries> = OnceCell::new();
        LOCAL.get_or_try_init(|| Self::open(&local_dir()?))
    }

    /// Pass an app-local directory outside all mounted roots.
    pub fn open(local: &Path) -> Result<Self> {
        fs::create_dir_all(local)?;
        let local = local.canonicalize()?;
        Ok(Self {
            pool: database::open(&local)?,
            local: local.into(),
            personal: Default::default(),
        })
    }

    fn library(&self, id: i64, root: PathBuf, options: Options) -> Library {
        let meta = self.personal.lock().entry(id).or_default().clone();
        Library {
            libraries: self.clone(),
            meta,
            id,
            root,
            options,
        }
    }

    fn read_library(&self, row: &rusqlite::Row<'_>) -> Result<Library> {
        Ok(self.library(
            row.get(0)?,
            PathBuf::from(row.get::<_, String>(1)?),
            serde_json::from_str(&row.get::<_, String>(2)?)?,
        ))
    }

    pub fn list(&self) -> Result<Vec<Library>> {
        let db = self.pool.get()?;
        let mut stmt =
            db.prepare("SELECT id,root,options FROM libraries WHERE mounted=1 ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut libraries = Vec::new();
        while let Some(row) = rows.next()? {
            libraries.push(self.read_library(row)?);
        }
        Ok(libraries)
    }

    pub fn get(&self, id: i64) -> Result<Library> {
        let db = self.pool.get()?;
        let mut stmt =
            db.prepare_cached("SELECT id,root,options FROM libraries WHERE mounted=1 AND id=?")?;
        let mut rows = stmt.query([id])?;
        self.read_library(rows.next()?.context("Library not mounted")?)
    }

    pub fn destination(&self, destination: Destination) -> Result<Option<Library>> {
        let db = self.pool.get()?;
        let table = destination.table();
        let mut stmt = db.prepare_cached(&format!(
            "SELECT id,root,options FROM libraries JOIN {table} ON library=id WHERE mounted=1"
        ))?;
        let mut rows = stmt.query([])?;
        rows.next()?.map(|row| self.read_library(row)).transpose()
    }

    pub fn set_destination(&self, destination: Destination, id: Option<i64>) -> Result<()> {
        let table = destination.table();
        let db = self.pool.get()?;
        let Some(id) = id else {
            db.execute(&format!("DELETE FROM {table} WHERE slot=1"), [])?;
            return Ok(());
        };
        let changed = db.execute(
            &format!(
                "INSERT OR REPLACE INTO {table}(slot,library)
                 SELECT 1,id FROM libraries WHERE mounted=1 AND id=?
                 AND coalesce(json_extract(options,'$.read_only'),0)=0"
            ),
            [id],
        )?;
        ensure!(changed == 1, "Library is not mounted or is read-only");
        Ok(())
    }

    pub fn create(&self, root: &Path, options: Options) -> Result<Library> {
        fs::create_dir(root)?;
        self.mount(root, options)
    }

    /// Mounting does not write to the root or wait for a directory scan.
    pub fn mount(&self, root: &Path, mut options: Options) -> Result<Library> {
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
        let id = self.pool.get()?.query_row(
            "INSERT INTO libraries(root,options) VALUES(?,?)
             ON CONFLICT(root) DO UPDATE SET mounted=1,options=excluded.options RETURNING id",
            params![text(&root)?, serde_json::to_string(&options)?],
            |row| row.get(0),
        )?;
        Ok(self.library(id, root, options))
    }

    pub fn configure(&self, id: i64, options: Options) -> Result<()> {
        relative(&options.inbox)?;
        ensure!(
            self.pool.get()?.execute(
                "UPDATE libraries SET options=? WHERE id=?",
                params![serde_json::to_string(&options)?, id]
            )? == 1,
            "Library not mounted"
        );
        Ok(())
    }

    pub fn unmount(&self, id: i64) -> Result<()> {
        let mut db = self.pool.get()?;
        let tx = db.transaction()?;
        tx.execute("DELETE FROM idx.items WHERE library=?", [id])?;
        tx.execute("UPDATE libraries SET mounted=0 WHERE id=?", [id])?;
        tx.commit()?;
        self.personal.lock().remove(&id);
        Ok(())
    }
}

impl Library {
    fn db(&self) -> Result<PooledConnection<Database>> {
        Ok(self.libraries.pool.get()?)
    }

    fn personal(&self) -> Result<MutexGuard<'_, Connection>> {
        let db = self.meta.get_or_try_init(|| -> Result<_> {
            let dir = self
                .libraries
                .local
                .join("Libraries")
                .join(self.id.to_string());
            fs::create_dir_all(&dir)?;
            let db = Connection::open(dir.join("Meta.sqlite"))?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS personal (
                path TEXT PRIMARY KEY NOT NULL, meta TEXT,
                favorite INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0
            )",
            )?;
            Ok(Mutex::new(db))
        })?;
        Ok(db.lock())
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
