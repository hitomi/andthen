//! Read copy metadata by the stable (item,event) pair. Never hydrate a
//! timeline's full set of rich payloads to preview or paste one event.
use crate::{
    documents::Catalog,
    media::hex,
    sqlite::{INVALID_ARGUMENT, Result, Value::*},
};
use sha2::{Digest, Sha256};

impl Catalog<'_> {
    pub fn copy_metadata(
        &self,
        item: &str,
        event: Option<&str>,
        mut visit: impl FnMut(&[u8], &[u8]) -> Result<()>,
    ) -> Result<()> {
        let select = |row: &mut crate::sqlite::Row| {
            let id = row.bytes(0)?.to_vec();
            visit(&id, row.bytes(1)?)
        };
        if let Some(id) = event {
            self.0.query(
                c"SELECT id,body FROM events WHERE item=? AND id=?
                AND json_extract(CAST(body AS TEXT),'$.action')='copy'",
                &[Text(item), Text(id)],
                select,
            )
        } else {
            self.0.query(
                c"SELECT id,body FROM events WHERE item=?
                AND json_extract(CAST(body AS TEXT),'$.action')='copy'
                ORDER BY stamp DESC,serial DESC LIMIT 1",
                &[Text(item)],
                select,
            )
        }
    }

    /// None means this copy never carried rich bytes. Some(None) means the
    /// recorded format is missing or altered. The plain text stays available.
    pub fn copy_payload(&self, item: &str, event: &str) -> Result<Option<Option<Vec<u8>>>> {
        let mut payload = None;
        let mut found = false;
        self.0.query(
            c"SELECT e.format_hash IS NOT NULL,e.format_hash,f.hash IS NOT NULL,f.bytes
            FROM events e LEFT JOIN formats f ON f.hash=e.format_hash
            WHERE e.item=? AND e.id=?",
            &[Text(item), Text(event)],
            |row| {
                found = true;
                if row.integer(0) != 0 {
                    let digest = row.bytes(1)?.to_vec();
                    payload = Some(if row.integer(2) == 0 {
                        None
                    } else {
                        let data = row.bytes(3)?;
                        (hex(&Sha256::digest(data)).as_bytes() == digest).then(|| data.to_vec())
                    });
                }
                Ok(())
            },
        )?;
        if !found {
            return Err(INVALID_ARGUMENT);
        }
        Ok(payload)
    }
}
