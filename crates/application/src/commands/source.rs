//! Validate the original selection under one catalog lease. The macOS adapter
//! receives only the requested material. Each delivery rechecks the revision
//! and selected copy before accessing any original-format bytes.
use crate::follow_up::Source;
use andthen_storage::documents::Catalog;
use serde::Deserialize;
use uuid::Uuid;

const STALE: i32 = -1901;
const BAD_FORMAT: i32 = -1902;
const INVALID: i32 = -2;

#[derive(Deserialize)]
struct Revision<'a> {
    #[serde(default, borrow)]
    text: std::borrow::Cow<'a, str>,
    id: Uuid,
    version: isize,
    #[serde(rename = "imageID")]
    image: Option<String>,
    #[serde(rename = "originalID")]
    original: Option<String>,
    #[serde(default)]
    attachments: Vec<String>,
    ocr: Option<String>,
}
#[derive(Clone, Deserialize, PartialEq)]
pub(crate) struct Copy {
    pub(crate) id: Uuid,
    pub(crate) app: Option<String>,
    pub(crate) url: Option<String>,
    pub(crate) format: Option<String>,
}
pub(crate) struct Intent {
    pub(crate) version: isize,
    pub(crate) original: Option<String>,
    pub(crate) attachments: Vec<String>,
    pub(crate) event: Option<Copy>,
    pub(crate) rich: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Check<'a> {
    PixelSource(Option<isize>),
    FollowUp(isize),
    Delivery(&'a Intent, Option<&'a str>),
}

impl Source<'_> {
    pub(crate) fn validate(
        &self,
        db: &Catalog<'_>,
        check: Check<'_>,
    ) -> Result<Option<Vec<u8>>, i32> {
        let id = self.record.to_string().to_ascii_uppercase();
        let mut verified = false;
        db.browse(std::slice::from_ref(&id), false, |_, row| {
            let data: Revision = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if data.id != self.record
                || data.image.as_deref() != self.digest
                || row.markup != self.markup
            {
                return Err(STALE);
            }
            verified = match check {
                Check::PixelSource(version) => {
                    self.digest.is_some() && version.is_none_or(|v| v == data.version)
                }
                Check::FollowUp(v) => {
                    self.digest.is_some() && data.version == v && data.ocr.as_deref() == self.ocr
                }
                Check::Delivery(intent, text) => {
                    text.is_none_or(|expected| data.text == expected)
                        && data.version == intent.version
                        && data.original == intent.original
                        && data.attachments == intent.attachments
                        && self.ocr.is_none_or(|s| data.ocr.as_deref() == Some(s))
                }
            };
            Ok(())
        })?;
        if !verified {
            return Err(STALE);
        }
        let Check::Delivery(intent, _) = check else {
            return Ok(None);
        };
        let Some(event) = &intent.event else {
            return Ok(None);
        };
        let key = event.id.to_string().to_ascii_uppercase();
        let mut found = false;
        db.copy_metadata(&id, Some(&key), |raw, bytes| {
            let stored: Copy = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
            found = raw == key.as_bytes() && stored == *event;
            Ok(())
        })?;
        if !found {
            return Err(STALE);
        }
        if !intent.rich {
            return Ok(None);
        }
        match db.copy_payload(&id, &key)? {
            Some(Some(bytes)) => Ok(Some(bytes)),
            Some(None) => Err(BAD_FORMAT),
            None if event.format.as_deref() == Some("原格式") => Err(BAD_FORMAT),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::archive::{Content, Details},
        library::new_record_id,
    };
    use andthen_storage::live::Live;

    #[test]
    fn delivery_checks_copy_identity_and_only_unpacks_requested_bytes() {
        let root = std::env::temp_dir().join(new_record_id());
        let store = Live::open(&root, false, 4096).unwrap();
        let saved = Content {
            text: "选择",
            rich: Some(b"native rtf"),
            details: Details {
                source: Some("浏览器".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let first = new_record_id();
        let id = saved.save(&store, first.clone(), 1_000_000_000.).unwrap();
        let second = new_record_id();
        assert_eq!(
            Content {
                text: saved.text,
                ..Default::default()
            }
            .save(&store, second.clone(), 1_000_000_001.)
            .unwrap(),
            id
        );
        let source = Source {
            record: id.parse().unwrap(),
            digest: None,
            markup: None,
            ocr: None,
        };
        let mut intent = Intent {
            version: 1,
            original: None,
            attachments: vec![],
            event: Some(Copy {
                id: first.parse().unwrap(),
                app: Some("浏览器".to_owned()),
                url: None,
                format: Some("原格式".to_owned()),
            }),
            rich: false,
        };
        let read = |selection: &Intent| {
            store.read(|db, _| source.validate(&db, Check::Delivery(selection, None)))
        };
        assert_eq!(read(&intent), Ok(None));
        intent.rich = true;
        assert_eq!(read(&intent), Ok(Some(b"native rtf".to_vec())));
        intent.event.as_mut().unwrap().id = second.parse().unwrap();
        assert_eq!(read(&intent), Err(STALE));
        intent.event = None;
        intent.version += 1;
        assert_eq!(read(&intent), Err(STALE));
        assert_eq!(
            store.read(|db, _| source.validate(&db, Check::PixelSource(None))),
            Err(STALE)
        );
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
