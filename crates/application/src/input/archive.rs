//! Clipboard publication is common to the native monitor and the desktop
//! client. Only the platform's raw formats and file summaries are opaque.
//! The original image is never duplicated in the interrupted-write intent.
pub(super) mod commit;
pub(super) mod index;
pub(crate) mod order;
pub(crate) use index::pending as pending_recognition;
pub(crate) mod load;
mod masks;
pub(crate) use masks::{
    encode as encode_seal, normalized_mask, validate as validate_seal, write_seal,
};
pub(super) mod port;
pub(super) mod quick;
#[cfg(test)]
mod tests;

use crate::library::new_record_id;
use andthen_core::content::{
    Origin,
    access::{Access, History, Intent, Policy, ReadGrant},
};
use andthen_core::input::clipboard::{Format, andthen_board_content};
use andthen_storage::{
    clipboard::Usage,
    content::{HistoryInfo, HistoryMember, Material, freeze_file},
    live::Live,
};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

const REFERENCE: f64 = 978_307_200.;
const INVALID: i32 = -2;
type Result<T> = std::result::Result<T, i32>;

#[derive(Default, Deserialize)]
pub(crate) struct Details {
    pub source: Option<String>,
    pub url: Option<String>,
    pub dimensions: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Content<'a> {
    pub text: &'a str,
    pub details: Details,
    pub rich: Option<&'a [u8]>,
    pub image: Option<&'a [u8]>,
    pub masks: Option<&'a [u8]>,
    pub thumbnail: Option<&'a [u8]>,
    pub metadata: Option<&'a [u8]>,
}

#[derive(Serialize)]
struct Event<'a> {
    id: String,
    action: &'static str,
    date: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    format: &'static str,
}

fn format(image: bool, files: bool, rich: bool) -> &'static str {
    match andthen_board_content(image, files, rich).format {
        Format::Image => "图片",
        Format::Files => "文件",
        Format::Rich => "原格式",
        Format::Plain => "纯文本",
    }
}

pub(crate) fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn history_grant(intent: Intent, allowed: bool) -> Result<ReadGrant> {
    let policy = Policy {
        same_library: true,
        authorized: true,
        focused: true,
        current: true,
        history: if allowed {
            History::Enabled
        } else {
            History::Off
        },
        ..Default::default()
    };
    Access::begin(Origin::Clipboard, intent, policy)
        .and_then(|permit| permit.grant(policy))
        .map_err(|_| INVALID)
}

impl Content<'_> {
    #[cfg(test)]
    fn event(&self, id: String, stamp: f64) -> Event<'_> {
        Event {
            id,
            action: "copy",
            date: stamp - REFERENCE,
            app: self.details.source.as_deref(),
            url: self.details.url.as_deref(),
            format: format(
                self.image.is_some(),
                !self.details.files.is_empty(),
                self.rich.is_some(),
            ),
        }
    }

    #[cfg(test)]
    fn body(&self, key: &str, event: &Event<'_>, digest: Option<&str>) -> serde_json::Value {
        use serde_json::json;
        let mut doc = json!({
            "id":key,"kind":"clipboard","title":"","text":self.text,
            "created":event.date,"lastUsed":event.date,"tags":[],"comment":"","favorite":false,
            "events":[],"version":1,"filePaths":self.details.files,"attachments":[],"searchTerms":[]
        });
        if let Some(app) = event.app {
            doc["source"] = json!(app);
        }
        if let Some(url) = event.url {
            doc["url"] = json!(url);
        }
        if let Some(image) = digest {
            doc["imageID"] = json!(image);
            if let Some(size) = self.details.dimensions.as_deref() {
                doc["dimensions"] = json!(size);
                doc["searchTerms"] = json!([size]);
            }
        }
        doc
    }

    #[cfg(test)]
    fn intent(&self, key: &str, event: &Event<'_>, digest: &str) -> Option<Vec<u8>> {
        use plist::{Dictionary, Value};
        let date = Value::Date(
            UNIX_EPOCH
                .checked_add(std::time::Duration::try_from_secs_f64(event.date + REFERENCE).ok()?)?
                .into(),
        );
        let mut item = plist::to_value(&self.body(key, event, Some(digest)))
            .ok()?
            .into_dictionary()?;
        for k in ["created", "lastUsed"] {
            item.insert(k.into(), date.clone());
        }
        for (k, field) in [("thumbnail", self.thumbnail), ("markup", self.masks)] {
            if let Some(bytes) = field {
                item.insert(k.into(), Value::Data(bytes.to_vec()));
            }
        }
        let mut usage = plist::to_value(event).ok()?.into_dictionary()?;
        usage.insert("date".into(), date);
        let mut object = Dictionary::new();
        object.insert("item".into(), Value::Dictionary(item));
        object.insert("event".into(), Value::Dictionary(usage));
        let mut bytes = vec![];
        Value::Dictionary(object)
            .to_writer_binary(&mut bytes)
            .ok()?;
        Some(bytes)
    }

    pub(crate) fn save(&self, live: &Live, id: String, stamp: f64) -> Result<String> {
        // The enclosing journal has already accepted this explicit copy.
        self.save_authorized(live, id, stamp, history_grant(Intent::Copy, true)?)
    }

    fn save_authorized(
        &self,
        live: &Live,
        id: String,
        stamp: f64,
        grant: ReadGrant,
    ) -> Result<String> {
        let files = !self.details.files.is_empty();
        let image = self.image.is_some();
        if (image && files)
            || (!image && (self.thumbnail.is_some() || self.masks.is_some()))
            || (self.rich.is_some() && (files || image))
            || (self.metadata.is_some() && !files)
        {
            return Err(INVALID);
        }
        if let Some(mask) = self.masks {
            masks::validate(mask)?;
        }
        let event = uuid::Uuid::parse_str(&id).map_err(|_| INVALID)?;
        let paths = self
            .details
            .files
            .iter()
            .map(|path| freeze_file(path.into()))
            .collect::<Vec<_>>();
        let member = HistoryMember {
            material: if files {
                Material::Files(&paths)
            } else if let Some(image) = self.image {
                Material::Image(image)
            } else {
                Material::Text(self.text)
            },
            rich: self.rich,
            markup: self.masks,
        };
        let info = HistoryInfo {
            source: self.details.source.as_deref(),
            url: self.details.url.as_deref(),
            thumbnail: self.thumbnail,
            dimensions: self.details.dimensions.as_deref(),
            file_summary: self.metadata,
            file_caption: files.then_some(self.text),
        };
        let saved = live.save_history(event, stamp, info, &[member], grant)?;
        Ok(saved.entry.to_string().to_ascii_uppercase())
    }

    #[cfg(test)]
    pub(crate) fn interrupted_intent(
        &self,
        key: &str,
        stamp: f64,
        digest: &str,
    ) -> Option<Vec<u8>> {
        self.intent(key, &self.event(new_record_id(), stamp), digest)
    }

    pub(crate) fn publish(&self, live: &Live) -> Result<String> {
        self.save(live, new_record_id(), now())
    }
}

impl crate::workspace::Application {
    /// A rendered summary of a group is never a standalone clipboard item.
    /// These single-item device adapters require a real single occurrence.
    pub(super) fn single_history(
        &self,
        owner: &str,
        version: i64,
        event: Option<uuid::Uuid>,
    ) -> bool {
        let Ok(id) = uuid::Uuid::parse_str(owner) else {
            return false;
        };
        self.store().is_some_and(|live| {
            live.read(|db, _| {
                if !db.is_current_delivery(owner, version, "clipboard")? {
                    return Ok(false);
                }
                let Some(event) = event else { return Ok(false) };
                Ok(db.clipboard_owner(&event.to_string().to_ascii_uppercase())?
                    == Some(id.into_bytes())
                    && db.history_event(event)?.len() == 1)
            })
            .unwrap_or(false)
        })
    }
    /// The history item owns its timeline even for a plain-text copy of
    /// an originally rich event. Never mint a second clipboard record.
    pub(crate) fn copy_history(
        &self,
        text: &str,
        owner: String,
        version: i64,
        event: Option<uuid::Uuid>,
        write: impl FnOnce(&str) -> super::output::Write,
    ) -> super::output::Receipt {
        let Ok(id) = uuid::Uuid::parse_str(&owner) else {
            return super::output::Receipt::Failed;
        };
        if text.is_empty() {
            return super::output::Receipt::Failed;
        }
        self.copy_library(
            crate::pages::delivery::media::Output {
                id,
                version,
                log_copy: true,
                history_event: event,
                text: Some(text.into()),
                ..Default::default()
            },
            |_| write(text),
        )
    }
}

/// Replaying an existing clipboard entry records use of the selected format.
pub(super) fn library_usage(live: &Live, value: crate::pages::delivery::media::Output) -> bool {
    Delivery {
        owner: &value.id.to_string().to_ascii_uppercase(),
        event: value.history_event,
        version: value.version,
        pasted: false,
        target: None,
        format: format(
            !value.composite.is_empty(),
            !value.files.is_empty(),
            value.rich.is_some(),
        ),
        rich: value.rich.as_deref(),
    }
    .publish(live)
    .is_ok()
}

struct Delivery<'a> {
    owner: &'a str,
    event: Option<uuid::Uuid>,
    version: i64,
    pasted: bool,
    target: Option<&'a str>,
    format: &'static str,
    rich: Option<&'a [u8]>,
}

impl Delivery<'_> {
    fn publish(&self, live: &Live) -> Result<()> {
        let stamp = now();
        let event = Event {
            id: new_record_id(),
            date: stamp - REFERENCE,
            action: if self.pasted { "paste" } else { "copy" },
            app: if self.pasted {
                self.target
            } else {
                Some("AndThen")
            },
            url: None,
            format: self.format,
        };
        let body = serde_json::to_vec(&event).map_err(|_| INVALID)?;
        live.publish_record(false, |repo| {
            repo.log_delivery(
                self.owner,
                self.version,
                Usage {
                    source: self.event.ok_or(INVALID)?,
                    id: &event.id,
                    stamp,
                    body: &body,
                    payload: if self.pasted { None } else { self.rich },
                },
            )
        })
    }
}
