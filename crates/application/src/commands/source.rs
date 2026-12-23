//! Check that a local image and its editable layers still match the catalog.
use andthen_storage::documents::Catalog;
use serde::Deserialize;
use uuid::Uuid;

const STALE: i32 = -1901;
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
pub(crate) struct Intent<'a> {
    pub record: Uuid,
    pub version: isize,
    pub text: Option<&'a str>,
    pub digest: Option<&'a str>,
    pub markup: Option<&'a [u8]>,
    pub ocr: Option<&'a str>,
    pub original: Option<&'a str>,
    pub attachments: &'a [String],
    pub event: Option<&'a Copy>,
}

impl Intent<'_> {
    pub(crate) fn validate(&self, db: &Catalog<'_>) -> Result<(), i32> {
        let id = self.record.to_string().to_ascii_uppercase();
        let mut verified = false;
        db.browse(std::slice::from_ref(&id), false, |_, row| {
            let data: Revision = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            verified = data.id == self.record
                && data.image.as_deref() == self.digest
                && row.markup == self.markup
                && self.text.is_none_or(|expected| data.text == expected)
                && data.version == self.version
                && data.original.as_deref() == self.original
                && data.attachments == self.attachments
                && self.ocr.is_none_or(|s| data.ocr.as_deref() == Some(s));
            Ok(())
        })?;
        if !verified {
            return Err(STALE);
        }
        let Some(event) = self.event else {
            return Ok(());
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
        Ok(())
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
    fn delivery_checks_copy_identity_and_revision() {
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
        let event = Copy {
            id: first.parse().unwrap(),
            app: Some("浏览器".to_owned()),
            url: None,
            format: Some("原格式".to_owned()),
        };
        let mut intent = Intent {
            record: id.parse().unwrap(),
            digest: None,
            markup: None,
            ocr: None,
            text: Some(saved.text),
            version: 1,
            original: None,
            attachments: &[],
            event: Some(&event),
        };
        let read = |selection: &Intent| store.read(|db, _| selection.validate(&db));
        assert_eq!(read(&intent), Ok(()));
        let app = crate::workspace::Application::new(store.clone());
        let r = crate::content::ContentRef::new(intent.record, 1).unwrap();
        let selected = app
            .tasks
            .reader()
            .unwrap()
            .history(r, Some(event.id))
            .unwrap();
        let text = selected.single().unwrap();
        assert!(text.rich().is_none());
        let rich = text
            .clone()
            .represent(crate::content::Representation::RichText)
            .unwrap();
        assert_eq!(rich.rich(), Some(b"native rtf".as_slice()));
        let second = Copy {
            id: second.parse().unwrap(),
            ..event.clone()
        };
        intent.event = Some(&second);
        assert_eq!(read(&intent), Err(STALE));
        intent.event = None;
        intent.ocr = Some("unrelated recognition");
        assert_eq!(read(&intent), Err(STALE));
        intent.ocr = None;
        intent.version += 1;
        assert_eq!(read(&intent), Err(STALE));
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
