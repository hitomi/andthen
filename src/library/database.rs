use super::*;
use r2d2::ManageConnection;
use std::time::Duration;

pub(super) struct Database {
    main: PathBuf,
    index: String,
}

impl ManageConnection for Database {
    type Connection = Connection;
    type Error = rusqlite::Error;

    fn connect(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open(&self.main)?;
        db.execute("ATTACH DATABASE ? AS idx", [&self.index])?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        Ok(db)
    }

    fn is_valid(&self, db: &mut Connection) -> rusqlite::Result<()> {
        db.query_row("SELECT 1", [], |_| Ok(()))
    }

    fn has_broken(&self, db: &mut Connection) -> bool {
        !db.is_autocommit()
    }
}

pub(super) fn open(local: &Path) -> Result<Pool<Database>> {
    let pool = Pool::builder()
        .max_size(4)
        .min_idle(Some(1))
        .max_lifetime(None)
        .connection_timeout(Duration::from_secs(5))
        .test_on_check_out(false)
        .build(Database {
            main: local.join("Library.sqlite"),
            index: text(&local.join("Index.sqlite"))?.to_owned(),
        })?;
    migrate(pool.get()?, local)?;
    Ok(pool)
}

fn migrate(mut db: PooledConnection<Database>, local: &Path) -> Result<()> {
    let tx = db.transaction()?;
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
                "INSERT OR IGNORE INTO screenshot_library
                 SELECT 1,id FROM libraries WHERE id=? AND mounted=1",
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
    Ok(())
}
