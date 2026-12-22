//! Catalog intents are created before scheduling. Only immutable IDs cross
//! the queue. Re-read the latest body in the writer transaction, not the
//! stale favorite bit of a row currently being animated.
mod routes;
pub use routes::{Decision, Effect, Question, Work};
pub(crate) mod publish;
mod writer;
pub use writer::Write;
pub(crate) use writer::Writer;

use andthen_storage::documents::Catalog;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mutation {
    CreateNote { id: String },
    ToggleFavorite { id: String },
    TogglePinned { id: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Damaged,
    Database(i32),
}

/// Matches the canonical identifier used by existing catalogs on disk.
pub fn new_record_id() -> String {
    Uuid::new_v4().hyphenated().to_string().to_ascii_uppercase()
}

impl From<i32> for Error {
    fn from(code: i32) -> Self {
        Self::Database(code)
    }
}
impl Mutation {
    pub fn publish(self, store: &andthen_storage::live::Live) -> Result<(), Error> {
        store.publish_record(false, |repo| self.run(repo.catalog()))
    }
    pub fn status(self, store: &andthen_storage::live::Live) -> i32 {
        match self.publish(store) {
            Ok(()) => 0,
            Err(Error::Missing) => -1,
            Err(Error::Damaged) => -2,
            Err(Error::Database(code)) => code,
        }
    }

    pub fn new_note() -> Self {
        Self::CreateNote {
            id: new_record_id(),
        }
    }

    pub fn run(self, catalog: Catalog<'_>) -> Result<(), Error> {
        let timestamp = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs_f64())
                .map_err(|_| Error::Damaged)
        };
        match self {
            Self::TogglePinned { id } => {
                if catalog
                    .toggle_pinned(&id, timestamp()?)
                    .map_err(Error::Database)?
                {
                    Ok(())
                } else {
                    Err(Error::Missing)
                }
            }
            Self::CreateNote { id } => {
                crate::notes::create_note(&catalog, &id, timestamp()?, "").map_err(Error::Database)
            }
            Self::ToggleFavorite { id } => {
                match catalog.edit_metadata(&id, |old| toggle(old, &id).ok_or(-2)) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(Error::Missing),
                    Err(-2) => Err(Error::Damaged),
                    Err(code) => Err(Error::Database(code)),
                }
            }
        }
    }
}

#[cfg(test)]
fn note_body(id: &str, created: f64, title: &str, text: &str) -> Vec<u8> {
    // The v1 JSON body uses seconds since 2001, the SQL key uses Unix time.
    let stamp = created - 978_307_200.;
    serde_json::json!({
        "id":id,"kind":"note","title":title,"text":text,"created":stamp,"lastUsed":stamp,
        "tags":[],"comment":"","favorite":false,"events":[],"version":1,
        "filePaths":[],"attachments":[],"searchTerms":[]
    })
    .to_string()
    .into_bytes()
}

fn toggle(old: &[u8], expected: &str) -> Option<Vec<u8>> {
    #[derive(Deserialize)]
    struct Header<'a> {
        id: String,
        #[serde(borrow)]
        favorite: &'a RawValue,
    }
    let header: Header<'_> = serde_json::from_slice(old).ok()?;
    if header.id != expected {
        return None;
    }
    // Preserve every other byte, including unknown keys, exact timestamps,
    // embedded NULs, and strings containing a second "favorite" field.
    let source = header.favorite.get();
    let next = match source {
        "true" => "false",
        "false" => "true",
        _ => return None,
    };
    let start = (source.as_ptr() as usize).checked_sub(old.as_ptr() as usize)?;
    let mut result = Vec::with_capacity(old.len() + 1);
    result.extend_from_slice(old.get(..start)?);
    result.extend_from_slice(next.as_bytes());
    result.extend_from_slice(old.get(start + source.len()..)?);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_patch_is_byte_local_and_requires_the_right_owner() {
        let raw = br#"{ "id":"a","nested":{"favorite":true},"text":"\u0000","favorite": false,"time":0.1234567890123456789}"#;
        let patched = toggle(raw, "a").unwrap();
        assert_eq!(toggle(&patched, "a").unwrap(), raw);
        assert!(toggle(raw, "b").is_none());
        assert!(toggle(br#"{"id":"a","favorite":"false"}"#, "a").is_none());
        assert!(toggle(br#"{"id":"a","favorite":true,"favorite":true}"#, "a").is_none());
    }
    #[test]
    fn toggling_a_note_preserves_its_timestamps_and_identity() {
        let Mutation::CreateNote { id } = Mutation::new_note() else {
            unreachable!()
        };
        let body = note_body(&id, 978_307_202.5, "", "");
        let record: serde_json::Value =
            serde_json::from_slice(&toggle(&body, &id).unwrap()).unwrap();
        assert_eq!(record["favorite"], true);
        assert_eq!(record["created"], 2.5);
        assert_eq!(record["lastUsed"], record["created"]);
        assert_eq!(record["kind"], "note");
        assert_eq!(record["id"], id);
        assert_eq!(id, id.to_ascii_uppercase());
    }
}
