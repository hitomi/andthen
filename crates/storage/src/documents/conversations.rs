//! Chat checkpoints share the normal catalog writer. The caller owns the
//! transaction so linked source validation, indexing and publication see
//! exactly the same revision. Never replace user edits with a stale page.
use super::Catalog;
use crate::{
    Request, catalog,
    sqlite::{EMPTY_QUERY, INVALID_ARGUMENT, Result, Value::*},
};

mod turns;
pub use turns::ChatTurn;
pub struct ChatWrite<'a> {
    pub template: uuid::Uuid,
    pub template_snapshot: Vec<u8>,
    pub turns: Vec<ChatTurn<'a>>,
    pub body: Vec<u8>,
    pub fields: Vec<u8>,
    pub metadata: Vec<u8>,
    pub references: Vec<String>,
    pub created: f64,
    pub used: f64,
    pub version: i64,
}

impl Catalog<'_> {
    /// Source observation, metadata and index publication share a transaction.
    pub fn chat_transaction<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        self.0.transaction(work)
    }

    pub fn save_chat<'a>(
        &self,
        id: &str,
        create: bool,
        build: impl FnOnce(Option<&[u8]>) -> Result<ChatWrite<'a>>,
    ) -> Result<()> {
        let db = self.0;
        let key = Text(id);
        let mut pinned = None;
        let mut update = None;
        let mut project = Some(build);
        db.query(
            c"SELECT r.body,k.pinned,k.pinned IS NOT NULL
              FROM records r JOIN ranking k ON k.item=r.id
              WHERE r.id=? AND r.kind='conversation'",
            &[key],
            |row| {
                if create {
                    return Err(INVALID_ARGUMENT);
                }
                pinned = (row.integer(2) != 0).then(|| row.real(1));
                let build = project.take().ok_or(INVALID_ARGUMENT)?;
                update = Some(build(Some(row.bytes(0)?))?);
                Ok(())
            },
        )?;
        let record = match update {
            Some(update) => update,
            None if create
                && db.scalar(c"SELECT count(*) FROM records WHERE id=?", &[key])? == 0 =>
            {
                project.take().ok_or(INVALID_ARGUMENT)?(None)?
            }
            None => return Err(EMPTY_QUERY),
        };
        let mut args = vec![
            key,
            Text("conversation"),
            Real(record.created),
            Null,
            Null,
            Blob(&record.body),
            Real(record.used),
            pinned.map_or(Null, Real),
            Integer(record.version),
            Blob(&record.fields),
            Integer(record.references.len() as i64),
            Integer(1),
        ];
        args.extend(record.references.iter().map(|v| Text(v)));
        args.extend([Integer(2), Blob(&record.metadata)]);
        // record replaces the index only if the guarded body write succeeds.
        catalog::record(db, &args, None, &Request::silent())?;
        self.save_turns(id, &record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::Repository;

    #[test]
    fn indexing_error_rolls_back_the_entire_checkpoint() {
        let root = std::env::temp_dir().join(format!("AndThen-chat-{}", uuid::Uuid::new_v4()));
        let repository = Repository::open(&root).unwrap();
        let catalog = repository.catalog();
        let db = catalog.0;
        let id = "00000000-0000-4000-8000-000000000001";
        db.run(
            c"CREATE TEMP TRIGGER fail_index BEFORE INSERT ON searchable
               BEGIN SELECT RAISE(ABORT,'failed'); END",
            &[],
        )
        .unwrap();
        let write = || {
            db.transaction(|| {
                catalog.save_chat(id, true, |_| {
                    Ok(ChatWrite {
                        turns: vec![],
                        template: uuid::Uuid::nil(),
                        template_snapshot: vec![],
                        body: br#"{"kind":"conversation","version":1}"#.to_vec(),
                        metadata: b"checkpoint".to_vec(),
                        fields: b"needle".to_vec(),
                        references: vec![],
                        version: 1,
                        created: 4.,
                        used: 6.,
                    })
                })
            })
        };
        assert!(write().is_err());
        assert!(repository.body(id).unwrap().is_none());
        db.run(c"DROP TRIGGER fail_index", &[]).unwrap();
        write().unwrap();
        assert!(repository.body(id).unwrap().is_some());
        drop(repository);
        std::fs::remove_dir_all(root).unwrap();
    }
}
