//! One tasks for an import, first capture, edit, and retry. A write uses
//! the current inspector fields but authorizes against the editor's baseline.
//! No borrowed frame crosses the synchronous publication boundary.
#[cfg(test)]
mod tests;

use andthen_core::content::Origin;
use andthen_storage::{
    documents::{Catalog, ImageRecord},
    live::Live,
    media::Layers,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const REFERENCE: f64 = 978_307_200.;
const INVALID: i32 = -2;
const STALE: i32 = -14;
type Result<T> = std::result::Result<T, i32>;

#[derive(Clone, Deserialize)]
pub(crate) struct Baseline {
    pub(crate) version: i64,
    pub(crate) source: Option<String>,
    #[serde(rename = "imageID")]
    pub(crate) image: Option<String>,
    #[serde(rename = "originalID")]
    pub(crate) original: Option<String>,
}

impl Baseline {
    pub(crate) fn verify(&self, store: &Live, id: &str, markup: Option<&[u8]>) -> Result<()> {
        store.read(|db, _| {
            Snapshot::load(db, &id.to_owned(), None, Some(markup))?
                .ok_or(STALE)?
                .verify(self)
        })
    }
}

#[derive(Default, Deserialize)]
pub(crate) struct Details {
    pub id: String,
    pub title: String,
    pub source: Option<String>,
    pub dimensions: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub(crate) baseline: Option<Baseline>,
    #[serde(skip)]
    pub(crate) derivation: Option<andthen_storage::content::Derivation>,
}

struct Snapshot {
    doc: Value,
    used: f64,
    pinned: Option<f64>,
    thumbnail: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
    same_markup: bool,
}

impl Snapshot {
    fn verify(&self, base: &Baseline) -> Result<()> {
        if self.doc["version"] != base.version
            || self.doc["source"] != json!(base.source)
            || self.doc["imageID"] != json!(base.image)
            || self.doc["originalID"] != json!(base.original)
        {
            return Err(STALE);
        }
        Ok(())
    }

    fn load(
        db: Catalog<'_>,
        id: &String,
        markup: Option<&[u8]>,
        baseline: Option<Option<&[u8]>>,
    ) -> Result<Option<Self>> {
        let mut existing = None;
        db.browse(std::slice::from_ref(id), false, |_, row| {
            let doc: Value = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if doc["id"] != *id
                || doc["kind"] != "capture"
                || baseline.is_some_and(|v| v != row.markup)
            {
                return Err(STALE);
            }
            existing = Some(Self {
                doc,
                used: row.used,
                pinned: row.pinned,
                thumbnail: row.thumbnail.map(<[u8]>::to_vec),
                metadata: row.metadata.map(<[u8]>::to_vec),
                same_markup: row.markup == markup,
            });
            Ok(())
        })?;
        Ok(existing)
    }
}

pub(crate) struct Render<'a> {
    /// Only used when creating an image. In-place edits retain their original provenance.
    pub origin: Origin,
    pub details: Details,
    pub image: &'a [u8],
    pub original: &'a [u8],
    pub markup: Option<&'a [u8]>,
    pub previous: Option<&'a [u8]>,
    pub thumbnail: Option<&'a [u8]>,
}

pub(crate) struct Publication {
    pub record: ImageRecord,
    selection: crate::content::Selection,
    pub(crate) generation: uuid::Uuid,
    pub(crate) changed: bool,
    pub(crate) baseline: Baseline,
}

impl Publication {
    pub(crate) fn selection(&self) -> crate::content::Selection {
        self.selection.clone()
    }
}

impl<'a> Render<'a> {
    pub fn import(
        id: String,
        title: String,
        dimensions: String,
        image: &'a [u8],
        thumbnail: &'a [u8],
    ) -> Self {
        Self {
            origin: Origin::Import,
            details: Details {
                id,
                title,
                dimensions,
                ..Default::default()
            },
            image,
            original: image,
            markup: None,
            previous: None,
            thumbnail: Some(thumbnail),
        }
    }

    #[cfg(test)]
    pub fn publish(self, live: &Live) -> Result<Publication> {
        self.publish_authorized(live, None, None, || true)
    }
    pub(crate) fn publish_authorized(
        self,
        live: &Live,
        publication: Option<uuid::Uuid>,
        recording_take: Option<crate::recording::snapshot::SnapshotSource>,
        allowed: impl Fn() -> bool,
    ) -> Result<Publication> {
        let layers = Layers::new(self.image, self.original)?;
        let info = self.details;
        let id = &info.id;
        if !andthen_core::storage::valid_uuid(id.as_bytes())
            || id.bytes().any(|c| c.is_ascii_lowercase())
        {
            return Err(INVALID);
        }
        // A first capture may have reached SQLite just before delivery lost
        // its reply. Resolve only that exact output, then recheck its current
        // version and both layers under the writer lock. Edits and recording
        // snapshots do not acquire a new recovery path here.
        let replay = if let Some(key) = publication
            && self.origin == Origin::Screenshot
            && recording_take.is_none()
            && let Some(receipt) = live.receipt(key)?
        {
            let [target] = receipt.outputs() else {
                return Err(STALE);
            };
            if receipt.event().is_some()
                || target.version() != Some(1)
                || target.id().to_string().to_uppercase() != *id
            {
                return Err(STALE);
            }
            Some(*target)
        } else {
            None
        };
        let resolve = |repo: &andthen_storage::repository::Repository| {
            if !allowed() {
                return Err(STALE);
            }
            if let Some(key) = publication {
                use andthen_storage::content::CommitFact;
                let required = if let Some(target) = replay {
                    if repo.catalog().current(target.id())? != Some(target) {
                        return Err(STALE);
                    }
                    CommitFact::Committed
                } else {
                    CommitFact::Uncommitted
                };
                if info.derivation.is_some()
                    || info.baseline.is_some()
                    || repo.catalog().fact(key)? != required
                {
                    return Err(STALE);
                }
                if repo
                    .catalog()
                    .image_publication_key(id)?
                    .is_some_and(|pending| pending != key)
                {
                    return Err(STALE);
                }
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| INVALID)?
                .as_secs_f64();
            let old = Snapshot::load(
                repo.catalog(),
                id,
                self.markup,
                info.baseline.as_ref().map(|_| self.previous),
            )?;
            if let Some(base) = info.baseline {
                old.as_ref().ok_or(STALE)?.verify(&base)?;
            }
            let exists = old.is_some();
            if publication.is_some() && exists != replay.is_some() {
                return Err(STALE);
            }
            let mut s = old.unwrap_or_else(|| Snapshot {
                doc: json!({"id":id,"kind":"capture","origin":self.origin,"title":info.title,"text":"",
                    "created":now-REFERENCE,"lastUsed":now-REFERENCE,"tags":[],"comment":"",
                    "favorite":false,"events":[],"version":1,"filePaths":[],"attachments":[]}),
                used: now,
                pinned: None,
                thumbnail: None,
                metadata: None,
                same_markup: false,
            });
            let unchanged = exists
                && s.same_markup
                && s.doc["imageID"] == layers.image()
                && s.doc["originalID"] == layers.original();
            if replay.is_some()
                && (!unchanged
                    || s.doc["version"] != 1
                    || s.doc["origin"] != json!(self.origin)
                    || s.doc["source"] != json!(info.source))
            {
                return Err(STALE);
            }
            if !exists && let Some(source) = info.source {
                s.doc["source"] = source.into();
            }
            if let Some(take) = recording_take {
                if exists || self.origin != Origin::Snapshot {
                    return Err(INVALID);
                }
                s.doc["recordingTake"] = take.take.to_string().to_uppercase().into();
                s.doc["recordingFrameUnixMs"] = take.captured_at_ms.into();
            }
            let mut version = s.doc["version"]
                .as_i64()
                .filter(|&v| v > 0)
                .ok_or(INVALID)?;
            if !unchanged {
                if exists {
                    version = version.checked_add(1).ok_or(STALE)?;
                }
                s.doc["version"] = version.into();
                s.doc["imageID"] = layers.image().into();
                s.doc["originalID"] = layers.original().into();
                let mut terms = vec![info.dimensions.clone()];
                terms.extend(info.labels);
                s.doc["dimensions"] = info.dimensions.into();
                s.doc["searchTerms"] = json!(terms);
                s.doc.as_object_mut().ok_or(INVALID)?.remove("ocr");
                s.thumbnail = self.thumbnail.map(<[u8]>::to_vec);
            }
            let mut references =
                BTreeSet::from([layers.image().to_owned(), layers.original().to_owned()]);
            for value in s.doc["attachments"].as_array().ok_or(INVALID)? {
                references.insert(value.as_str().ok_or(INVALID)?.to_owned());
            }
            let body = serde_json::to_vec(&s.doc).map_err(|_| INVALID)?;
            let fields = andthen_core::search::fields(&body)?;
            // Build the returned revision from the same verified layers as the
            // write. A caller never needs to look up "latest" after commit.
            use crate::{
                content::Asset, content::Availability, content::ContentRef, content::Retention,
                content::Revision, content::Selection,
            };
            let reference = ContentRef::new(id.parse().map_err(|_| INVALID)?, version as u64)
                .map_err(|_| INVALID)?;
            let origin = serde_json::from_value(s.doc["origin"].clone()).map_err(|_| INVALID)?;
            let asset = |digest: &str, len| Asset {
                digest: digest.into(),
                bytes: Some(len),
                availability: Availability::Ready,
            };
            let selection = Selection::one(Revision::editable_image(
                reference,
                origin,
                Retention::Library,
                asset(layers.image(), self.image.len()),
                asset(layers.original(), self.original.len()),
            ));
            let record = ImageRecord {
                origin,
                original: Some(layers.original().into()),
                publication,
                derivation: info.derivation,
                id: id.clone(),
                kind: "capture".into(),
                version,
                created: s.doc["created"].as_f64().ok_or(INVALID)? + REFERENCE,
                used: s.used,
                pinned: s.pinned,
                body,
                fields,
                digest: layers.image().into(),
                references: references.into_iter().collect(),
                attachments: [s.thumbnail, self.markup.map(<[u8]>::to_vec), s.metadata],
                events: vec![],
            };
            let baseline = Baseline {
                version,
                source: s.doc["source"].as_str().map(str::to_owned),
                image: Some(layers.image().into()),
                original: Some(layers.original().into()),
            };
            let (record, changed) = if replay.is_some() {
                (record, false)
            } else if let Some(pending) = super::recovery::retry_render(repo, &record)? {
                (pending, true)
            } else {
                let changed =
                    layers.commit(repo, now, &record, unchanged, || intent(&record, &s.doc))?;
                (record, changed)
            };
            Ok(Publication {
                selection,
                generation: live.generation(),
                record,
                changed,
                baseline,
            })
        };
        if replay.is_some() {
            live.repository(resolve)
        } else {
            live.publish(resolve)
        }
    }
}

pub(crate) fn intent(record: &ImageRecord, body: &Value) -> Result<Vec<u8>> {
    use plist::{Dictionary, Value};
    fn date(seconds: f64) -> Result<Value> {
        let magnitude = Duration::try_from_secs_f64(seconds.abs()).map_err(|_| INVALID)?;
        let time = if seconds < 0. {
            UNIX_EPOCH.checked_sub(magnitude)
        } else {
            UNIX_EPOCH.checked_add(magnitude)
        };
        Ok(Value::Date(time.ok_or(INVALID)?.into()))
    }
    let mut item = plist::to_value(body)
        .map_err(|_| INVALID)?
        .into_dictionary()
        .ok_or(INVALID)?;
    item.insert("created".into(), date(record.created)?);
    item.insert("lastUsed".into(), date(record.used)?);
    if let Some(pinned) = record.pinned {
        item.insert("pinned".into(), date(pinned)?);
    }
    for (name, part) in ["thumbnail", "markup", "metadata"]
        .into_iter()
        .zip(&record.attachments)
    {
        if let Some(bytes) = part {
            item.insert(name.into(), Value::Data(bytes.clone()));
        }
    }
    let mut doc = Dictionary::new();
    doc.insert("item".into(), Value::Dictionary(item));
    let mut data = vec![];
    Value::Dictionary(doc)
        .to_writer_binary(&mut data)
        .map_err(|_| INVALID)?;
    Ok(data)
}

pub(super) struct Target<'a> {
    pub(super) id: String,
    pub(super) version: i64,
    pub(super) image: &'a str,
    pub(super) markup: Option<&'a [u8]>,
}
impl Target<'_> {
    pub(super) fn current<T>(
        &self,
        catalog: &Catalog<'_>,
        read: impl FnOnce(&[u8], Value) -> Result<T>,
    ) -> Result<T> {
        let mut action = Some(read);
        let mut result = None;
        catalog.browse(std::slice::from_ref(&self.id), false, |_, row| {
            let doc: Value = serde_json::from_slice(row.body).map_err(|_| INVALID)?;
            if doc["id"] != self.id
                || doc["version"] != self.version
                || doc["imageID"] != self.image
                || self.markup != row.markup
            {
                return Err(STALE);
            }
            result = Some(action.take().ok_or(INVALID)?(row.body, doc)?);
            Ok(())
        })?;
        result.ok_or(STALE)
    }
    pub(super) fn inspect(&self, live: &Live) -> Result<Option<String>> {
        live.read(|db, _| {
            self.current(&db, |_, mut doc| match doc["ocr"].take() {
                Value::String(text) => Ok(Some(text)),
                Value::Null => Ok(None),
                _ => Err(INVALID),
            })
        })
    }
    #[cfg(test)]
    pub(super) fn commit(&self, live: &Live, text: &str) -> Result<bool> {
        self.commit_authorized(live, text, || true)
    }
    pub(super) fn commit_authorized(
        &self,
        live: &Live,
        text: &str,
        allowed: impl Fn() -> bool,
    ) -> Result<bool> {
        live.publish_record(false, |repo| {
            if !allowed() {
                return Err(STALE);
            }
            let changes = self.current(&repo.catalog(), |body, mut doc| {
                if doc["ocr"] == text {
                    return Ok(None);
                }
                doc["ocr"] = text.into();
                let updated = serde_json::to_vec(&doc).map_err(|_| INVALID)?;
                Ok(Some((body.to_vec(), updated)))
            })?;
            let Some((body, updated)) = changes else {
                return Ok(false);
            };
            if !allowed() {
                return Err(STALE);
            }
            repo.write_recognition(&self.id, &body, self.markup, &updated)?;
            Ok(true)
        })
    }
}
