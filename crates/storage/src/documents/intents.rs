//! Pending image writes share the catalog connection. Read one intent into
//! owned storage, finalize its statement, then let the caller perform volume
//! IO and the normal atomic document commit (which consumes the intent).
use super::Catalog;
use crate::{
    INVALID_ARGUMENT,
    sqlite::{Result, Value::Text},
};
use std::collections::HashSet;

impl Catalog<'_> {
    pub fn image_intent_keys(&self) -> Result<Vec<Vec<u8>>> {
        let mut keys = vec![];
        self.0
            .query(c"SELECT id FROM pending_writes ORDER BY id", &[], |row| {
                keys.push(row.bytes(0)?.to_vec());
                Ok(())
            })?;
        Ok(keys)
    }

    pub fn image_intent(&self, id: &str) -> Result<Option<Vec<u8>>> {
        let mut data = None;
        self.0.query(
            c"SELECT intent FROM pending_writes WHERE id=?",
            &[Text(id)],
            |row| {
                data = Some(row.bytes(0)?.to_vec());
                Ok(())
            },
        )?;
        Ok(data)
    }

    pub fn image_intent_matches(&self, id: &str, expected: &[u8]) -> Result<bool> {
        self.0
            .scalar(
                c"SELECT EXISTS(SELECT 1 FROM pending_writes WHERE id=? AND intent=?)",
                &[Text(id), crate::sqlite::Value::Blob(expected)],
            )
            .map(|value| value != 0)
    }

    /// Read only the document body and pinned time. A dangling ranking row
    /// is not a new capture and must not silently win over an older edit.
    pub fn capture_inspector(&self, id: &str) -> Result<Option<(Vec<u8>, Option<f64>)>> {
        let mut record = None;
        self.0.query(
            c"SELECT r.body,k.pinned,k.pinned IS NOT NULL,k.item IS NOT NULL
                         FROM records r LEFT JOIN ranking k ON r.id=k.item WHERE r.id=?",
            &[Text(id)],
            |row| {
                if row.integer(3) == 0 {
                    return Err(INVALID_ARGUMENT);
                }
                let time = (row.integer(2) != 0).then(|| row.real(1));
                record = Some((row.bytes(0)?.to_vec(), time));
                Ok(())
            },
        )?;
        Ok(record)
    }

    /// Repeated copies may have a provisional id. Delete only when their
    /// verified image fingerprint belongs to a row in this exact deletion.
    pub fn discard_image_copy(
        &self,
        id: &str,
        digest: &str,
        deleted: &HashSet<String>,
    ) -> Result<()> {
        let mut matched = false;
        self.0.query(
            c"SELECT id FROM records WHERE kind='clipboard' AND fingerprint='image:'||?",
            &[Text(digest)],
            |row| {
                let owner = std::str::from_utf8(row.bytes(0)?).map_err(|_| INVALID_ARGUMENT)?;
                matched |= deleted.contains(owner);
                Ok(())
            },
        )?;
        if matched {
            self.0
                .run(c"DELETE FROM pending_writes WHERE id=?", &[Text(id)])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Request,
        connection::{Connection, File, Mode},
        schema,
        sqlite::Value::Integer,
    };
    #[test]
    fn deleting_offline_copies_requires_the_owner_and_rolls_back_with_it() {
        let root = std::env::temp_dir().join(format!("AndThen-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let db =
            Connection::open(&root.join("AndThen.sqlite"), File::Catalog, Mode::Create).unwrap();
        schema::install(
            &db.0,
            &[Text("open"), Integer(1), Integer(1024)],
            &Request::silent(),
        )
        .unwrap();
        db.0.run(c"INSERT INTO records(id,kind,created,body,fingerprint) VALUES('owner','clipboard',1,X'31','image:abc')",&[]).unwrap();
        db.0.run(
            c"INSERT INTO pending_writes VALUES('temporary',X'0102')",
            &[],
        )
        .unwrap();
        let catalog = Catalog(&db.0);
        assert!(catalog.image_intent_matches("temporary", &[1, 2]).unwrap());
        assert!(!catalog.image_intent_matches("temporary", &[2, 3]).unwrap());
        let result = db.0.transaction(|| {
            catalog.discard_image_copy("temporary", "abc", &HashSet::from(["someone".into()]))?;
            assert!(catalog.image_intent("temporary")?.is_some());
            catalog.discard_image_copy("temporary", "abc", &HashSet::from(["owner".into()]))?;
            assert!(catalog.image_intent("temporary")?.is_none());
            Err::<(), _>(INVALID_ARGUMENT)
        });
        assert_eq!(result, Err(INVALID_ARGUMENT));
        assert_eq!(catalog.image_intent("temporary").unwrap(), Some(vec![1, 2]));
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
