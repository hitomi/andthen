use super::*;
use std::cmp::Reverse;

#[derive(Debug)]
pub struct Item {
    id: i64,
    pub library: i64,
    pub path: PathBuf,
    pub kind: String,
    pub bytes: u64,
    pub modified_ns: i64,
    pub metadata: Metadata,
    pub favorite: bool,
    pub pinned: bool,
}

impl Item {
    /// Matches the descending order of the paged query, including timestamp ties.
    pub fn sort_key(&self) -> Reverse<(bool, i64, i64)> {
        Reverse((self.pinned, self.modified_ns, self.id))
    }
}

#[derive(Default)]
pub struct Query<'a> {
    pub directory: Option<&'a Path>,
    pub recursive: bool,
    pub keyword: &'a str,
    pub kind: Option<&'a str>,
    pub tag: Option<&'a str>,
    pub favorites: bool,
    /// Pass the last visible item’s sort key to continue after concurrent inserts.
    pub after: Option<Reverse<(bool, i64, i64)>>,
    pub limit: Option<usize>,
}

const SELECT: &str =
    "SELECT library,path,kind,size,modified,meta,favorite,pinned,id FROM idx.items";

fn item(row: &rusqlite::Row<'_>) -> Result<Item> {
    Ok(Item {
        library: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
        kind: row.get(2)?,
        bytes: row.get(3)?,
        modified_ns: row.get(4)?,
        metadata: serde_json::from_str(&row.get::<_, String>(5)?)?,
        favorite: row.get(6)?,
        pinned: row.get(7)?,
        id: row.get(8)?,
    })
}

fn query(pool: &Pool<Database>, library: Option<i64>, q: &Query<'_>) -> Result<Vec<Item>> {
    let mut prefix = String::new();
    if let Some(dir) = q.directory {
        relative(dir)?;
        if !dir.as_os_str().is_empty() {
            prefix = format!("{}{}", path_key(dir)?, std::path::MAIN_SEPARATOR);
        }
    }
    let mut sql = format!(
        "{SELECT} WHERE (?2 IS NULL OR kind=?2) AND (NOT ?3 OR favorite)
        AND (?4 IS NULL OR EXISTS(SELECT 1 FROM json_each(meta,'$.tags') WHERE value=?4))
        AND instr(path,?5)=1 AND (?6 OR instr(substr(path,length(?5)+1),?7)=0)",
    );
    if library.is_some() {
        sql.push_str(" AND library=?1");
    }
    let mut keyword = q.keyword.to_lowercase();
    if keyword.chars().count() >= 3 {
        keyword = format!("\"{}\"", keyword.replace('"', "\"\""));
        sql.push_str(" AND id IN (SELECT rowid FROM idx.search WHERE search MATCH ?8)");
    } else {
        sql.push_str(" AND (?8='' OR id IN (SELECT rowid FROM idx.search WHERE instr(path,?8)>0 OR instr(info,?8)>0 OR instr(body,?8)>0))");
    }
    let after = q.after.map(|key| key.0);
    sql.push_str(
        " AND (?10 IS NULL OR (pinned,modified,id) < (?10,?11,?12))
        ORDER BY pinned DESC,modified DESC,id DESC LIMIT ?9",
    );
    let db = pool.get()?;
    let mut stmt = db.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![
        library,
        q.kind,
        q.favorites,
        q.tag,
        prefix,
        q.recursive || q.directory.is_none(),
        std::path::MAIN_SEPARATOR_STR,
        keyword,
        q.limit.unwrap_or(100),
        after.map(|key| key.0),
        after.map(|key| key.1),
        after.map(|key| key.2)
    ])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(item(row)?);
    }
    Ok(items)
}

impl Libraries {
    /// Read the cached preview without opening the original or generating a thumbnail.
    pub fn cached_thumbnail(&self, item: &Item) -> Result<Option<Vec<u8>>> {
        Ok(self
            .pool.get()?
            .prepare_cached("SELECT thumbnail FROM idx.items WHERE id=? AND thumbnail_version=? AND thumbnail IS NOT NULL")?
            .query_row([item.id, THUMBNAIL_VERSION], |row| row.get(0))
            .optional()?)
    }

    pub fn query(&self, q: &Query<'_>) -> Result<Vec<Item>> {
        query(&self.pool, None, q)
    }
}

impl Library {
    pub fn query(&self, q: &Query<'_>) -> Result<Vec<Item>> {
        query(&self.libraries.pool, Some(self.id), q)
    }
    pub fn get(&self, path: &Path) -> Result<Option<Item>> {
        let db = self.db()?;
        let mut stmt = db.prepare_cached(&format!("{SELECT} WHERE library=? AND path=?"))?;
        let mut rows = stmt.query(params![self.id, path_key(path)?])?;
        rows.next()?.map(item).transpose()
    }
}
