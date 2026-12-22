//! Publish a verified image and consume its exact pending intent in one
//! transaction. An overwritten document or mask conflict stays recoverable.
use super::Catalog;
use crate::{
    Request, VOLUME_STALE, catalog, clipboard,
    media::hex,
    sqlite::{Result, Value::*},
};
use sha2::{Digest, Sha256};

pub struct ImageRecord {
    pub original: Option<String>,
    pub origin: andthen_core::content::Origin,
    pub publication: Option<uuid::Uuid>,
    pub derivation: Option<crate::content::Derivation>,
    pub id: String,
    pub kind: String,
    pub version: i64,
    pub created: f64,
    pub used: f64,
    pub pinned: Option<f64>,
    pub body: Vec<u8>,
    pub fields: Vec<u8>,
    pub digest: String,
    pub references: Vec<String>,
    pub attachments: [Option<Vec<u8>>; 3],
    pub events: Vec<ImageEvent>,
}
pub struct ImageEvent {
    pub id: String,
    pub time: f64,
    pub body: Vec<u8>,
    pub payload: Option<Vec<u8>>,
}

impl Catalog<'_> {
    #[cfg(test)]
    pub fn publish_image(&self, record: ImageRecord, expected: &[u8]) -> Result<()> {
        self.publish_render(&record, Some(expected))
    }

    pub(crate) fn publish_render(&self, record: &ImageRecord, intent: Option<&[u8]>) -> Result<()> {
        self.0
            .transaction(|| self.publish(record, intent, &Request::silent()))
    }

    fn publish(
        &self,
        record: &ImageRecord,
        expected: Option<&[u8]>,
        silent: &Request,
    ) -> Result<()> {
        let db = self.0;
        let key = Text(&record.id);
        let current = match expected {
            Some(bytes) => self.image_intent_matches(&record.id, bytes)?,
            None => {
                db.scalar(
                    c"SELECT NOT EXISTS(SELECT 1 FROM pending_writes WHERE id=?)",
                    &[key],
                )? != 0
            }
        };
        if !current {
            return Err(VOLUME_STALE);
        }
        let execution = self.render_execution(record, expected.is_some())?;
        let clipboard = record.kind == "clipboard";
        let image = if clipboard {
            Text(&record.digest)
        } else {
            Null
        };
        let mut owner = None;
        if clipboard {
            let fingerprint = clipboard::fingerprint(image, Null)?;
            db.query(
                c"SELECT r.id,mask.bytes,mask.item IS NOT NULL,r.body
                   FROM records r LEFT JOIN attachments mask ON mask.item=r.id AND mask.slot=1
                   WHERE r.kind='clipboard' AND r.fingerprint=?",
                &[Text(&fingerprint)],
                |row| {
                    clipboard::verify_identity(row.bytes(3)?, image, Null)?;
                    // Never replace existing protected pixels with a conflicting
                    // redaction during unattended recovery.
                    if let Some(markup) = record.attachments[1].as_deref()
                        && (row.integer(2) == 0 || row.bytes(1)? != markup)
                    {
                        return Err(VOLUME_STALE);
                    }
                    owner = Some(
                        std::str::from_utf8(row.bytes(0)?)
                            .map_err(|_| VOLUME_STALE)?
                            .to_string(),
                    );
                    Ok(())
                },
            )?;
        }
        if owner.is_none() {
            if clipboard {
                clipboard::verify_identity(&record.body, image, Null)?;
            }
            if db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM records WHERE id=?
                             AND (kind<>? OR json_extract(CAST(body AS TEXT),'$.version')>?
                             OR kind='clipboard'))",
                &[key, Text(&record.kind), Integer(record.version)],
            )? != 0
            {
                return Err(VOLUME_STALE);
            }
            let indexed = db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM pragma_module_list WHERE name='fts5')",
                &[],
            )? != 0;
            let refs = if clipboard {
                &[][..]
            } else {
                record.references.as_slice()
            };
            let mut args = vec![
                key,
                Text(&record.kind),
                Real(record.created),
                image,
                Null,
                Blob(&record.body),
                Real(record.used),
                record.pinned.map_or(Null, Real),
                Integer(record.version),
                if indexed { Blob(&record.fields) } else { Null },
                Integer(refs.len() as i64),
                Integer(3),
            ];
            args.extend(refs.iter().map(|s| Text(s)));
            for (i, a) in record.attachments.iter().enumerate() {
                args.extend([Integer(i as i64), a.as_deref().map_or(Null, Blob)]);
            }
            let card: serde_json::Value =
                serde_json::from_slice(&record.body).map_err(|_| VOLUME_STALE)?;
            if card["imageID"] != record.digest
                || card["originalID"].as_str() != record.original.as_deref()
                || card["version"].as_i64() != Some(record.version)
                || (!clipboard && card["origin"] != serde_json::json!(record.origin))
            {
                return Err(VOLUME_STALE);
            }
            let snapshot = crate::content::Snapshot {
                kind: andthen_core::content::Kind::Image,
                origin: record.origin,
                version: record.version,
                material: serde_json::json!({"imageID":record.digest,"originalID":record.original,"attachments":card["attachments"]}),
                title: card["title"].as_str().unwrap_or_default(),
            };
            catalog::record(db, &args, (!clipboard).then_some(snapshot), silent)?;
            if !indexed {
                db.run(
                    c"INSERT OR REPLACE INTO searchable SELECT rowid,?,1 FROM records WHERE id=?",
                    &[Blob(&record.fields), key],
                )?;
            }
        }
        // Keep the latest preview on the surviving record, just as for a live copy.
        if let Some(id) = owner.as_deref()
            && let Some(copy) = record.events.first()
            && db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM ranking WHERE item=? AND used<=?
                                 AND NOT EXISTS(SELECT 1 FROM events WHERE id=?))",
                &[Text(id), Real(copy.time), Text(&copy.id)],
            )? != 0
        {
            match record.attachments[2].as_deref() {
                Some(value) => db.run(
                    c"INSERT OR REPLACE INTO attachments(item,slot,bytes) VALUES(?,2,?)",
                    &[Text(id), Blob(value)],
                )?,
                None => db.run(
                    c"DELETE FROM attachments WHERE item=? AND slot=2",
                    &[Text(id)],
                )?,
            }
        }
        let entry = owner.as_deref().unwrap_or(&record.id);
        let recipient = Text(entry);
        let member = if clipboard {
            if expected.is_none() || record.events.is_empty() {
                return Err(VOLUME_STALE);
            }
            Some(self.recovered_member(entry, record)?)
        } else {
            None
        };
        for event in record.events.iter().rev() {
            let hash = event
                .payload
                .as_ref()
                .map(|data| hex(&Sha256::digest(data)));
            catalog::event(
                db,
                &[
                    Text(&event.id),
                    recipient,
                    Real(event.time),
                    Blob(&event.body),
                    hash.as_deref().map_or(Null, Text),
                    event.payload.as_deref().map_or(Null, Blob),
                ],
                silent,
            )?;
            if let Some(member) = member {
                self.recover_event(member, record, event)?;
            }
        }
        if let Some(execution) = execution {
            db.run(
                c"INSERT INTO outputs(execution,position,item,version) VALUES(?,0,?,?)",
                &[Text(&execution), key, Integer(record.version)],
            )?;
            if db.changes() != 1 {
                return Err(VOLUME_STALE);
            }
        }
        if let Some(member) = member {
            let publication = self.approved_image(&record.id)?;
            let event = record.events[0].id.parse().map_err(|_| VOLUME_STALE)?;
            self.complete(publication, vec![member], Some(event))?;
        } else {
            self.finish_image(
                &record.id,
                &record.body,
                expected.is_some(),
                record
                    .publication
                    .or_else(|| record.derivation.as_ref().map(|d| d.key)),
            )?;
        }
        db.run(c"DELETE FROM pending_writes WHERE id=?", &[key])
    }
}

#[cfg(test)]
mod tests;
