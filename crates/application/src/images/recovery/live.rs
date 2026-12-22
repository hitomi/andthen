//! The live workspace publishes both capture edits and clipboard images.
//! Only a verified complete transaction can retire a pending write.
use super::*;
use andthen_storage::{
    documents::{ImageEvent, ImageRecord},
    repository::Repository,
};
const REFERENCE: f64 = 978_307_200.;

fn timestamp(value: &Value) -> Result<f64> {
    let t: std::time::SystemTime = value.as_date().ok_or(DAMAGED)?.into();
    Ok(t.duration_since(UNIX_EPOCH)
        .map_or_else(|e| -e.duration().as_secs_f64(), |v| v.as_secs_f64()))
}

fn copy_event(mut body: Dictionary) -> Result<ImageEvent> {
    let id = body
        .get("id")
        .and_then(Value::as_string)
        .ok_or(DAMAGED)?
        .to_ascii_uppercase();
    let time = timestamp(body.get("date").ok_or(DAMAGED)?)?;
    body.insert("date".into(), Value::Real(time - REFERENCE));
    let payload = body.remove("payload").and_then(Value::into_data);
    let body = serde_json::to_vec(&body).map_err(|_| DAMAGED)?;
    Ok(ImageEvent {
        id,
        time,
        body,
        payload,
    })
}

impl Intent {
    fn record(mut self, key: &str, db: &Catalog<'_>) -> Result<ImageRecord> {
        if self.kind == "capture"
            && let Some((old, pinned)) = db.capture_inspector(key)?
        {
            self.merge(key, &old, pinned)?;
        }
        let mut data = self.document.into_dictionary().ok_or(DAMAGED)?;
        let mut item = data
            .remove("item")
            .and_then(Value::into_dictionary)
            .ok_or(DAMAGED)?;
        let created = timestamp(item.get("created").ok_or(DAMAGED)?)?;
        let used = timestamp(item.get("lastUsed").ok_or(DAMAGED)?)?;
        let pinned = item.remove("pinned").as_ref().map(timestamp).transpose()?;
        let attachments =
            ["thumbnail", "markup", "metadata"].map(|k| item.remove(k).and_then(Value::into_data));
        let mut events = Vec::new();
        if let Some(copy) = data.remove("event").and_then(Value::into_dictionary) {
            events.push(copy_event(copy)?);
        }
        let original = item
            .remove("events")
            .and_then(Value::into_array)
            .ok_or(DAMAGED)?;
        for event in original {
            let event = copy_event(event.into_dictionary().ok_or(DAMAGED)?)?;
            if !events.iter().any(|e| e.id == event.id) {
                events.push(event);
            }
        }
        if self.kind == "clipboard" {
            // The copy can name its rendered pixels more than once. It
            // never authorizes an independent editable base or attachment.
            if events.is_empty()
                || self.references.len() != 1
                || !self.references.contains(&self.image)
            {
                return Err(DAMAGED);
            }
            item.remove("originalID");
            item.insert("attachments".into(), Value::Array(vec![]));
        }
        item.insert("events".into(), Value::Array(vec![]));
        item.insert("created".into(), Value::Real(created - REFERENCE));
        item.insert("lastUsed".into(), Value::Real(created - REFERENCE));
        item.insert("id".into(), Value::String(key.to_owned()));
        let body = serde_json::to_vec(&item).map_err(|_| DAMAGED)?;
        let fields = andthen_core::search::fields(&body)?;
        Ok(ImageRecord {
            origin: self.origin,
            original: item
                .get("originalID")
                .and_then(Value::as_string)
                .map(str::to_owned),
            publication: None,
            derivation: None,
            id: key.into(),
            kind: self.kind,
            version: self.version,
            created,
            used,
            pinned,
            body,
            fields,
            digest: self.image,
            references: self.references.into_iter().collect(),
            attachments,
            events,
        })
    }
}

// A retry can finish the authorized render, never replace an unknown intent
// or a different edit under the same ID.
pub(in crate::images) fn retry_render(
    repo: &Repository,
    request: &ImageRecord,
) -> Result<Option<ImageRecord>> {
    let Some(bytes) = repo.pending(&request.id)? else {
        return Ok(None);
    };
    let intent = Intent::decode(&request.id, &bytes).ok_or(DAMAGED)?;
    #[derive(Deserialize)]
    struct Requested {
        origin: Origin,
    }
    let requested: Requested = serde_json::from_slice(&request.body).map_err(|_| DAMAGED)?;
    if requested.origin != intent.origin {
        return Err(DAMAGED);
    }
    let pending = intent.record(&request.id, &repo.catalog())?;
    if pending.kind != "capture"
        || pending.version != request.version
        || pending.digest != request.digest
        || pending.references != request.references
        || pending.attachments[1] != request.attachments[1]
    {
        return Err(DAMAGED);
    }
    repo.catalog()
        .verify_derivation(&request.id, request.derivation.as_ref())?;
    repo.resume_image(&pending, &bytes)?;
    Ok(Some(pending))
}

pub(crate) fn recover(repo: &Repository) -> Result<Vec<i32>> {
    let db = repo.catalog();
    let mut issues = vec![];
    repo.reconcile_media(|| protected(&db), |code| issues.push(code))?;
    for key in repo.pending_keys()? {
        let attempt = (|| {
            let Some(bytes) = repo.pending(&key)? else {
                return Ok(());
            };
            let intent = Intent::decode(&key, &bytes).ok_or(DAMAGED)?;
            let record = intent.record(&key, &db)?;
            repo.resume_image(&record, &bytes)
        })();
        if let Err(code) = attempt {
            issues.push(code);
        }
    }
    Ok(issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn data(id: &str, digest: &str, version: i64) -> Vec<u8> {
        let mut item = plist::to_value(&json!({
            "id":id,"kind":"capture","origin":"screenshot","version":version,"title":"图片","text":"",
            "imageID":digest,"favorite":false,"tags":[],"comment":"",
            "events":[],"filePaths":[],"attachments":[],"searchTerms":[]
        }))
        .unwrap()
        .into_dictionary()
        .unwrap();
        for k in ["created", "lastUsed"] {
            item.insert(k.into(), Value::Date(UNIX_EPOCH.into()));
        }
        item.insert("markup".into(), Value::Data(vec![version as u8]));
        let mut root = Dictionary::new();
        root.insert("item".into(), Value::Dictionary(item));
        let mut bytes = vec![];
        Value::Dictionary(root)
            .to_writer_binary(&mut bytes)
            .unwrap();
        bytes
    }

    #[test]
    fn replay_keeps_user_metadata_and_never_replaces_newer_edits() {
        let id = Uuid::new_v4().to_string().to_ascii_uppercase();
        let temp = Root(std::env::temp_dir().join(&id));
        let repo = Repository::open(&temp.0).unwrap();
        let stage = |bytes: &[u8], version: i64| {
            repo.stage_image(&id, bytes, 40., |digest| Some(data(&id, digest, version)))
                .unwrap()
        };
        stage(b"first", 1);
        assert!(recover(&repo).unwrap().is_empty());
        let db = repo.catalog();
        assert!(
            db.edit_metadata(&id, |old| {
                let mut body: serde_json::Value = serde_json::from_slice(old).unwrap();
                body["favorite"] = json!(true);
                body["comment"] = json!("中文");
                body["tags"] = json!(["工作"]);
                Ok(serde_json::to_vec(&body).unwrap())
            })
            .unwrap()
        );
        db.toggle_pinned(&id, 42.).unwrap();
        let second = stage(b"second", 2);
        for _ in 0..2 {
            assert!(recover(&repo).unwrap().is_empty());
        }
        assert!(repo.pending(&id).unwrap().is_none());
        let saved = db.capture_inspector(&id).unwrap().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&saved.0).unwrap();
        assert_eq!(body["tags"], json!(["工作"]));
        assert_eq!(body["comment"], "中文");
        assert_eq!(body["favorite"], true);
        assert_eq!(body["version"], 2);
        assert_eq!(body["imageID"], second);
        assert_eq!(saved.1, Some(42.));
        stage(b"stale", 1);
        assert_eq!(recover(&repo).unwrap(), vec![DAMAGED]);
        assert!(repo.pending(&id).unwrap().is_some());
        assert_eq!(db.capture_inspector(&id).unwrap().unwrap(), saved);
    }
}
