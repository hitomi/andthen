//! V1 write journal recovery. One key snapshot, one plist at a time. No
//! statement or SQLite column borrow crosses a volume or publication callback.
mod live;
use andthen_core::{content::Origin, storage::valid_uuid};
use andthen_storage::documents::Catalog;
pub(crate) use live::recover;
pub(super) use live::retry_render;
use plist::{Dictionary, Value};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io::Cursor,
    str,
    time::{Duration, UNIX_EPOCH},
};

const DAMAGED: i32 = -2;
type Result<T> = std::result::Result<T, i32>;

#[derive(Deserialize)]
struct Inspector {
    id: String,
    kind: String,
    origin: Origin,
    version: i64,
    favorite: bool,
    tags: Vec<String>,
    comment: String,
}

struct Intent {
    document: Value,
    kind: String,
    origin: Origin,
    version: i64,
    image: String,
    references: BTreeSet<String>,
}

fn valid_event(value: &Value) -> bool {
    let Some(record) = value.as_dictionary() else {
        return false;
    };
    record
        .get("id")
        .and_then(Value::as_string)
        .is_some_and(|id| valid_uuid(id.as_bytes()))
        && matches!(
            record.get("action").and_then(Value::as_string),
            Some("copy" | "paste")
        )
        && record.get("date").and_then(Value::as_date).is_some()
        && ["app", "url", "format"]
            .iter()
            .all(|&k| record.get(k).is_none_or(|x| x.as_string().is_some()))
        && record.get("payload").is_none_or(|x| x.as_data().is_some())
}

// Do not allow cleanup to interpret a damaged plist as an empty reference
// list. Unknown fields survive metadata merging.
fn valid_item(item: &Dictionary) -> bool {
    ["title", "text", "comment"]
        .iter()
        .all(|&k| item.get(k).and_then(Value::as_string).is_some())
        && ["source", "url", "ocr", "originalID"]
            .iter()
            .all(|&k| item.get(k).is_none_or(|x| x.as_string().is_some()))
        && ["thumbnail", "markup", "metadata"]
            .iter()
            .all(|&k| item.get(k).is_none_or(|x| x.as_data().is_some()))
        && ["created", "lastUsed"]
            .iter()
            .all(|&k| item.get(k).and_then(Value::as_date).is_some())
        && item.get("pinned").is_none_or(|x| x.as_date().is_some())
        && item.get("favorite").and_then(Value::as_boolean).is_some()
        && item
            .get("events")
            .and_then(Value::as_array)
            .is_some_and(|events| events.iter().all(valid_event))
        && ["filePaths", "searchTerms", "tags", "attachments"]
            .iter()
            .all(|&k| {
                item.get(k)
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().all(|x| x.as_string().is_some()))
            })
}

impl Intent {
    fn decode(key: &str, bytes: &[u8]) -> Option<Self> {
        if !valid_uuid(key.as_bytes()) || key.bytes().any(|c| c.is_ascii_lowercase()) {
            return None;
        }
        let document = Value::from_reader(Cursor::new(bytes)).ok()?;
        let root = document.as_dictionary()?;
        let item = root.get("item")?.as_dictionary()?;
        if !item.get("id")?.as_string()?.eq_ignore_ascii_case(key)
            || !valid_item(item)
            || !root.get("event").is_none_or(valid_event)
        {
            return None;
        }
        let kind = item.get("kind")?.as_string()?.to_owned();
        let origin = match kind.as_str() {
            "capture" => match plist::from_value(item.get("origin")?).ok()? {
                value @ (Origin::Screenshot
                | Origin::Import
                | Origin::Snapshot
                | Origin::Operation) => value,
                _ => return None,
            },
            "clipboard" => Origin::Clipboard,
            _ => return None,
        };
        let image = item.get("imageID")?.as_string()?.to_owned();
        let mut references = BTreeSet::from([image.clone()]);
        if let Some(original) = item.get("originalID") {
            references.insert(original.as_string()?.to_owned());
        }
        for entry in item.get("attachments")?.as_array()? {
            references.insert(entry.as_string()?.to_owned());
        }
        if references.iter().any(|id| id.is_empty()) {
            return None;
        }
        let version = item.get("version")?.as_signed_integer()?;
        Some(Self {
            document,
            kind,
            origin,
            version,
            image,
            references,
        })
    }

    fn merge(&mut self, key: &str, body: &[u8], pinned: Option<f64>) -> Result<Vec<u8>> {
        let inspector: Inspector = serde_json::from_slice(body).map_err(|_| DAMAGED)?;
        if inspector.id != key
            || inspector.kind != "capture"
            || inspector.origin != self.origin
            || inspector.version > self.version
        {
            return Err(DAMAGED);
        }
        let item = self
            .document
            .as_dictionary_mut()
            .and_then(|d| d.get_mut("item"))
            .and_then(Value::as_dictionary_mut)
            .ok_or(DAMAGED)?;
        item.insert("favorite".into(), Value::Boolean(inspector.favorite));
        item.insert(
            "tags".into(),
            Value::Array(inspector.tags.into_iter().map(Value::String).collect()),
        );
        item.insert("comment".into(), Value::String(inspector.comment));
        if let Some(seconds) = pinned {
            let offset = Duration::try_from_secs_f64(seconds.abs()).map_err(|_| DAMAGED)?;
            let time = if seconds < 0. {
                UNIX_EPOCH.checked_sub(offset)
            } else {
                UNIX_EPOCH.checked_add(offset)
            }
            .ok_or(DAMAGED)?;
            item.insert("pinned".into(), Value::Date(time.into()));
        } else {
            item.remove("pinned");
        }
        let mut bytes = Vec::new();
        self.document
            .to_writer_binary(&mut bytes)
            .map_err(|_| DAMAGED)?;
        Ok(bytes)
    }
}

pub(crate) fn protected(db: &Catalog<'_>) -> Result<Vec<String>> {
    let mut protected = BTreeSet::new();
    protected.extend(db.pending_image_digests()?);
    for raw in db.image_intent_keys()? {
        let key = str::from_utf8(&raw).map_err(|_| DAMAGED)?;
        let bytes = db.image_intent(key)?.ok_or(DAMAGED)?;
        protected.extend(Intent::decode(key, &bytes).ok_or(DAMAGED)?.references);
    }
    Ok(protected.into_iter().collect())
}

#[cfg(test)]
mod tests;
