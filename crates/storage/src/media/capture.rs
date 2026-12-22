//! Both layers belong to the same edit. Compute hashes before borrowing the
//! writer, then journal *all* references before appending the first layer.
use super::*;
use crate::{documents::ImageRecord, repository::Repository};

pub struct Layers<'a> {
    display: (String, &'a [u8]),
    original: Option<(String, &'a [u8])>,
}

impl<'a> Layers<'a> {
    pub fn new(display: &'a [u8], original: &'a [u8]) -> Result<Self> {
        if display.is_empty() || original.is_empty() {
            return Err(INVALID_ARGUMENT);
        }
        let same = std::ptr::eq(display, original) || display == original;
        Ok(Self {
            display: (hex(&Sha256::digest(display)), display),
            original: (!same).then(|| (hex(&Sha256::digest(original)), original)),
        })
    }
    pub fn image(&self) -> &str {
        &self.display.0
    }
    pub fn original(&self) -> &str {
        self.original
            .as_ref()
            .map_or(self.image(), |layer| &layer.0)
    }
    pub fn commit(
        &self,
        repo: &Repository,
        now: f64,
        record: &ImageRecord,
        unchanged: bool,
        encode: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<bool> {
        if !now.is_finite()
            || repo.target <= 0
            || record.kind != "capture"
            || record.digest != self.display.0
            || record.original.as_deref() != Some(self.original())
            || !record.events.is_empty()
        {
            return Err(INVALID_ARGUMENT);
        }
        let db = &repo.db.0;
        let writer = MediaWriter::new(db, &repo.root)?;
        // Do not turn an absent original of an unrelated attachment into an
        // intent that cannot be recovered from the supplied pixels.
        for digest in &record.references {
            if digest != self.image()
                && digest != self.original()
                && !repo.original_available(digest)?
            {
                return Err(crate::UNKNOWN_IMAGE);
            }
        }
        let mut missing = Vec::with_capacity(2);
        for (id, bytes) in std::iter::once(&self.display).chain(self.original.as_ref()) {
            if !record.references.contains(id) {
                return Err(INVALID_ARGUMENT);
            }
            if !matches!(find(db, id, &[], |_| Ok(()))?, Lookup::Verified) {
                missing.push((id.as_str(), *bytes));
            }
        }
        let intent = if missing.is_empty() {
            if unchanged {
                return Ok(false);
            }
            None
        } else {
            let intent = encode()?;
            repo.stage_layers(&record.id, &intent, &missing, Some(record))?;
            for (id, bytes) in missing {
                repo.catalog().approved_image(&record.id)?;
                writer.append(bytes, id, repo.target, now)?;
            }
            Some(intent)
        };
        repo.catalog().publish_render(record, intent.as_deref())?;
        Ok(true)
    }
}

impl Repository {
    /// Reuse verified copies. A registered but inaccessible copy, or a
    /// pending volume receipt, must be reconciled before any new append.
    pub fn resume_image(&self, record: &ImageRecord, intent: &[u8]) -> Result<()> {
        if !self.catalog().image_intent_matches(&record.id, intent)? {
            return Err(VOLUME_STALE);
        }
        self.catalog().approved_image(&record.id)?;
        let db = &self.db.0;
        let mut missing = Vec::new();
        for digest in &record.references {
            if self.original_available(digest)? {
                continue;
            }
            if db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM locations WHERE digest=?1)
                    OR EXISTS(SELECT 1 FROM operations WHERE digest=?1)",
                &[Text(digest)],
            )? != 0
            {
                return Err(operations::OFFLINE);
            }
            missing.push(digest);
        }
        for digest in missing {
            let mut staged = None;
            db.query(
                c"SELECT l.bytes FROM pending_layers l JOIN pending_writes p ON p.id=l.item
                   WHERE l.item=? AND l.digest=? AND p.intent=?",
                &[Text(&record.id), Text(digest), Blob(intent)],
                |row| {
                    staged = Some(row.bytes(0)?.to_vec());
                    Ok(())
                },
            )?;
            let bytes = staged.ok_or(operations::OFFLINE)?;
            if bytes.is_empty() || hex(&Sha256::digest(&bytes)) != *digest {
                return Err(DAMAGED_IMAGE);
            }
            let writer = MediaWriter::new(db, &self.root)?;
            self.catalog().approved_image(&record.id)?;
            writer.append(&bytes, digest, self.target, record.used)?;
        }
        self.catalog().publish_render(record, Some(intent))
    }

    /// The exact body and mask must still match at commit. The index follows
    /// the new body in the same transaction even on systems without FTS5.
    pub fn write_recognition(
        &self,
        id: &str,
        body: &[u8],
        markup: Option<&[u8]>,
        updated: &[u8],
    ) -> Result<()> {
        let db = &self.db.0;
        db.transaction(|| {
            if db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM records r
                   LEFT JOIN attachments m ON m.item=r.id AND m.slot=1
                   WHERE r.id=? AND r.body=? AND m.bytes IS ?)",
                &[Text(id), Blob(body), markup.map_or(Null, Blob)],
            )? == 0
            {
                return Err(VOLUME_STALE);
            }
            db.run(
                c"UPDATE records SET body=? WHERE id=?",
                &[Blob(updated), Text(id)],
            )?;
            self.index_body(id, updated)
        })
    }
}
