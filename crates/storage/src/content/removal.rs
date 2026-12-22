//! Destructive actions must still target the same library incarnation, exact
//! member, current head and modification generation when the writer runs.
use super::*;
use crate::{INCOMPATIBLE, live::Live};
use std::sync::{Arc, Weak};

pub struct RevisionReview {
    library: Weak<Live>,
    target: ContentRef,
    stamp: (i64, i64),
}
impl RevisionReview {
    pub fn target(&self) -> ContentRef {
        self.target
    }
}

impl Catalog<'_> {
    pub fn revisions(&self, id: Uuid) -> Result<Vec<ContentRef>> {
        let mut versions = Vec::new();
        self.0.query(
            c"SELECT item,version FROM revisions WHERE item=? ORDER BY version DESC",
            &[Text(&key(id))],
            |row| {
                versions.push(reference(row)?);
                Ok(())
            },
        )?;
        Ok(versions)
    }
    fn historical(&self, target: ContentRef) -> Result<(i64, i64)> {
        let mut stamp = None;
        self.0.query(
            c"SELECT r.rowid,k.change FROM records r JOIN ranking k ON k.item=r.id
             JOIN revisions v ON v.item=r.id JOIN content c ON c.item=r.id
             WHERE r.id=? AND v.version=? AND v.version<>c.version",
            &[
                Text(&key(target.id())),
                Integer(target.version().ok_or(INVALID_ARGUMENT)? as i64),
            ],
            |row| {
                stamp = Some((row.integer(0), row.integer(1)));
                Ok(())
            },
        )?;
        stamp.ok_or(VOLUME_STALE)
    }
    fn forget_version(&self, review: &RevisionReview) -> Result<()> {
        let target = review.target;
        if self.historical(target)? != review.stamp {
            return Err(VOLUME_STALE);
        }
        let db = self.0;
        let id = key(target.id());
        let version = target.version().ok_or(INVALID_ARGUMENT)? as i64;
        let params = [Text(&id), Integer(version)];
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM pending_writes WHERE id=?)",
            &[Text(&id)],
        )? != 0
        {
            return Err(INCOMPATIBLE);
        }
        // Remove event-owned formats only when no surviving copy uses them.
        let mut formats = Vec::new();
        db.query(c"SELECT DISTINCT e.format_hash FROM events e JOIN occurrences o
              ON e.id=o.id AND e.item=o.item WHERE o.item=? AND o.version=? AND e.format_hash IS NOT NULL",
              &params, |row|{ formats.push(string(row,0)?);Ok(())})?;
        db.run(c"DELETE FROM events WHERE item=?1 AND id IN (SELECT id FROM occurrences WHERE item=?1 AND version=?2)",&params)?;
        for hash in formats {
            db.run(c"DELETE FROM formats WHERE hash=?1 AND NOT EXISTS(SELECT 1 FROM events WHERE format_hash=?1)",&[Text(&hash)])?;
        }
        // The clipboard card may mirror its first copy's app and URL. Do
        // not keep those fields after deleting their owning observation.
        let mut card = None;
        db.query(
            c"SELECT rowid,body FROM records WHERE id=? AND kind='clipboard'",
            &[Text(&id)],
            |row| {
                card = Some((row.integer(0), parse(row.bytes(1)?)?));
                Ok(())
            },
        )?;
        if let Some((row, mut data)) = card {
            let object = data.as_object_mut().ok_or(INVALID_ARGUMENT)?;
            object.remove("source");
            object.remove("url");
            let updated = serde_json::to_vec(&data).map_err(|_| INVALID_ARGUMENT)?;
            db.run(
                c"UPDATE records SET body=? WHERE rowid=?",
                &[Blob(&updated), Integer(row)],
            )?;
            crate::catalog::index_body(db, row, &updated)?;
        }
        release(db, &id, Some(version))?;
        db.run(c"DELETE FROM revisions WHERE item=? AND version=?", &params)?;
        if db.changes() != 1 {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }
}

impl Live {
    pub fn review_revision(self: &Arc<Self>, target: ContentRef) -> Result<RevisionReview> {
        self.check()?;
        let stamp = self.read(|db, _| db.historical(target))?;
        Ok(RevisionReview {
            library: Arc::downgrade(self),
            target,
            stamp,
        })
    }

    pub fn remove_revision(self: &Arc<Self>, review: &RevisionReview) -> Result<()> {
        if !review.library.ptr_eq(&Arc::downgrade(self)) {
            return Err(VOLUME_STALE);
        }
        self.publish(|repo| {
            let db = repo.catalog();
            db.0.transaction(|| db.forget_version(review))
        })
    }

    /// The caller decodes and approves the displayed intent. A later intent
    /// under the same ID can never be discarded by a stale confirmation.
    /// Only catalog-owned staging bytes are discarded, never volume files.
    pub fn abandon_image(&self, id: &str, expected: &[u8]) -> Result<()> {
        if expected.is_empty() || !andthen_core::storage::valid_uuid(id.as_bytes()) {
            return Err(INVALID_ARGUMENT);
        }
        self.publish(|repo| {
            let db = repo.catalog().0;
            db.transaction(|| {
                db.run(
                    c"DELETE FROM pending_writes WHERE id=? AND intent=?",
                    &[Text(id), Blob(expected)],
                )?;
                if db.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                Ok(())
            })
        })
    }
}
