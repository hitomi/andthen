use super::Catalog;
use crate::{
    Request, schema,
    sqlite::{Result, Value::*},
};

impl Catalog<'_> {
    pub fn preference(&self, namespace: &str, key: &str) -> Result<Option<Vec<u8>>> {
        let mut result = None;
        self.0.query(
            c"SELECT value FROM preferences WHERE namespace=? AND key=?",
            &[Text(namespace), Text(key)],
            |row| {
                result = Some(row.bytes(0)?.to_vec());
                Ok(())
            },
        )?;
        Ok(result)
    }

    /// For settings without image references. Share the normal preference
    /// transaction so replacing an old value cannot leak its references.
    pub fn set_preference(&self, namespace: &str, key: &str, bytes: &[u8]) -> Result<()> {
        schema::preferences(
            self.0,
            &[
                Text("write"),
                Integer(1),
                Text(namespace),
                Text(key),
                Blob(bytes),
            ],
            &Request::silent(),
        )
    }
}
