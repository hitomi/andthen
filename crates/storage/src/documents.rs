//! Typed catalog operations for the application. Never expose a statement or a raw
//! connection to the command handler. Every borrow ends before unlocking.
mod browse;
mod conversations;
mod intents;
mod notes;
mod replay;
pub use replay::{ImageEvent, ImageRecord};
mod preferences;
mod recordings;
pub use browse::BrowseRecord;
pub use conversations::{ChatTurn, ChatWrite};
pub use recordings::Recording;

use crate::{
    catalog,
    sqlite::{Database, Result, Value::*},
};

pub struct Catalog<'a>(pub(crate) &'a Database);

impl Catalog<'_> {
    /// Replace both search caches in one transaction. Decode the authoritative
    /// record, never stale cache bytes, and roll everything back on corruption.
    pub fn rebuild_search(&self, fields: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<()> {
        self.0
            .transaction(|| self.rebuild_search_in_transaction(fields))
    }

    /// The host owns the installation transaction when creating or repairing
    /// the schema. Reuse the projection and rebuild without a nested BEGIN.
    pub(crate) fn rebuild_search_in_transaction(
        &self,
        mut fields: impl FnMut(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<()> {
        use crate::{Request, schema};
        use andthen_core::storage::INDEXED_BYTES;
        let db = self.0;
        let silent = Request::silent();
        schema::index(db, &[Text("reset")], &silent)?;
        crate::content::rebuild_sources(db)?;
        db.query(
            c"SELECT rowid,body FROM records ORDER BY rowid",
            &[],
            |row| {
                let data = fields(row.bytes(1)?)?;
                db.run(
                    c"INSERT INTO searchable VALUES(?,?,?)",
                    &[
                        Integer(row.integer(0)),
                        Blob(&data),
                        Integer((data.len() > INDEXED_BYTES) as i64),
                    ],
                )
            },
        )?;
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM pragma_module_list WHERE name='fts5')",
            &[],
        )? != 0
        {
            schema::index(db, &[Text("rebuild"), Text("adjacent-1")], &silent)?;
        }
        Ok(())
    }

    pub fn toggle_pinned(&self, id: &str, now: f64) -> Result<bool> {
        let db = self.0;
        db.transaction(|| {
            db.run(
                c"UPDATE ranking SET pinned=CASE WHEN pinned IS NULL THEN ? ELSE NULL END
                WHERE item=? AND EXISTS (SELECT 1 FROM records WHERE id=ranking.item)",
                &[Real(now), Text(id)],
            )?;
            Ok(db.changes() == 1)
        })
    }

    /// Update only the scalar record and its index. Metadata edits do not
    /// touch images, event history, ranking or pending capture journals.
    pub fn edit_inspector(
        &self,
        id: &str,
        patch: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<bool> {
        let db = self.0;
        db.transaction(|| {
            let mut patch = Some(patch);
            let mut update = None;
            db.query(
                c"SELECT rowid,body FROM records WHERE id=?",
                &[Text(id)],
                |row| {
                    let edit = patch.take().ok_or(crate::INVALID_ARGUMENT)?;
                    let before = row.bytes(1)?;
                    let body = edit(before)?;
                    check_metadata(before, &body)?;
                    update = Some((row.integer(0), body));
                    Ok(())
                },
            )?;
            let Some((row, body)) = update else {
                return Ok(false);
            };
            let fields = andthen_core::search::fields(&body)?;
            db.run(
                c"UPDATE records SET body=? WHERE rowid=?",
                &[Blob(&body), Integer(row)],
            )?;
            catalog::set_fields(db, row, Some(&fields))?;
            Ok(true)
        })
    }

    pub fn edit_metadata(
        &self,
        id: &str,
        patch: impl FnOnce(&[u8]) -> Result<Vec<u8>>,
    ) -> Result<bool> {
        self.edit_inspector(id, patch)
    }
}

fn check_metadata(before: &[u8], after: &[u8]) -> Result<()> {
    let immutable = |bytes: &[u8]| {
        let mut fields =
            serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(bytes)
                .map_err(|_| crate::INVALID_ARGUMENT)?;
        for key in ["tags", "comment", "favorite", "ocr", "searchTerms"] {
            fields.remove(key);
        }
        Ok::<_, i32>(fields)
    };
    if immutable(before)? != immutable(after)? {
        return Err(crate::VOLUME_STALE);
    }
    Ok(())
}
