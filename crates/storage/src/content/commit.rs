//! The durable fact outlives every reference in the receipt. An erased
//! fingerprint denies *all* replays, including those with the original bytes.
use super::*;
use crate::live::Live;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitFact {
    Uncommitted,
    Committed,
    Retired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputState {
    Pending,
    Available(ContentRef),
    Deleted,
    Retired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnRecovery {
    Resume,
    AwaitingAuthorization,
    Snapshot,
    Finished,
    Deleted,
}

pub struct DeletionTargets {
    pub records: Vec<Uuid>,
    pub positions: Vec<(Uuid, usize)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Receipt {
    pub(super) publication: Uuid,
    pub(super) outputs: Vec<ContentRef>,
    pub(super) replayed: bool,
    pub(super) event: Option<Uuid>,
}
impl Receipt {
    pub fn outputs(&self) -> &[ContentRef] {
        &self.outputs
    }
    pub fn key(&self) -> Uuid {
        self.publication
    }
    pub fn replayed(&self) -> bool {
        self.replayed
    }
    pub fn event(&self) -> Option<Uuid> {
        self.event
    }
    pub fn member(&self, position: usize) -> Option<(Uuid, usize)> {
        self.outputs.get(position)?;
        Some((self.event?, position))
    }
}

impl Catalog<'_> {
    pub(crate) fn stage_image_permit(&self, item: &str, intent: &[u8], id: Uuid) -> Result<()> {
        use sha2::{Digest, Sha256};
        if self
            .reserve(id, "image", &Sha256::digest(intent), 1)?
            .is_some()
        {
            return Err(VOLUME_STALE);
        }
        self.0.run(
            c"INSERT INTO image_permits VALUES(?,?)",
            &[Text(item), Text(&key(id))],
        )
    }

    pub fn image_publication_key(&self, item: &str) -> Result<Option<Uuid>> {
        let mut publication = None;
        self.0.query(
            c"SELECT publication FROM image_permits WHERE item=?",
            &[Text(item)],
            |r| {
                publication = Some(parse_uuid(r.bytes(0)?)?);
                Ok(())
            },
        )?;
        Ok(publication)
    }

    pub(crate) fn approved_image(&self, item: &str) -> Result<Uuid> {
        use sha2::{Digest, Sha256};
        let publication = self.image_publication_key(item)?.ok_or(VOLUME_STALE)?;
        let p = key(publication);
        authority::check(self.0, &p)?;
        let intent = self.image_intent(item)?.ok_or(VOLUME_STALE)?;
        if self.0.scalar(c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=? AND fingerprint=? AND purpose='image')",&[Text(&p),Blob(&Sha256::digest(&intent))])?!=1{return Err(VOLUME_STALE)}
        Ok(publication)
    }

    pub(crate) fn finish_record(&self, id: &str, body: &[u8]) -> Result<()> {
        self.finish_direct(id, body, "record", Uuid::new_v4())
    }

    pub(crate) fn finish_image(
        &self,
        id: &str,
        body: &[u8],
        staged: bool,
        explicit: Option<Uuid>,
    ) -> Result<()> {
        // An existing digest skips the volume journal, but it is still an
        // image publication. Resolve only its own pending delivery position.
        if !staged {
            return self.finish_direct(id, body, "image", explicit.unwrap_or_else(Uuid::new_v4));
        }
        let publication = self.approved_image(id)?;
        if explicit.is_some_and(|key| key != publication) {
            return Err(VOLUME_STALE);
        }
        self.complete_record(id, publication)
    }

    fn finish_direct(&self, id: &str, body: &[u8], purpose: &str, publication: Uuid) -> Result<()> {
        use sha2::{Digest, Sha256};
        if self
            .reserve(publication, purpose, &Sha256::digest(body), 1)?
            .is_some()
        {
            return Err(VOLUME_STALE);
        }
        self.complete_record(id, publication)
    }

    fn complete_record(&self, id: &str, publication: Uuid) -> Result<()> {
        let r = self
            .current(parse_uuid(id.as_bytes())?)?
            .ok_or(VOLUME_STALE)?;
        self.complete(publication, vec![r], None)?;
        Ok(())
    }

    pub fn fact(&self, id: Uuid) -> Result<CommitFact> {
        if id.is_nil() {
            return Err(INVALID_ARGUMENT);
        }
        let mut fact = CommitFact::Uncommitted;
        self.0.query(c"SELECT state,instance=(SELECT value FROM properties WHERE name='instance') FROM commits WHERE publication=?", &[Text(&key(id))],|row|{
            fact=match row.bytes(0)?{
                b"committed"=>CommitFact::Committed,
                b"retired"=>CommitFact::Retired,
                b"pending"=>if row.integer(1)==1 {CommitFact::Uncommitted} else {CommitFact::Retired},
                _=>return Err(VOLUME_STALE)
            };
            Ok(())
        })?;
        Ok(fact)
    }
    pub fn read_receipt(&self, id: Uuid) -> Result<Option<Receipt>> {
        let publication = key(id);
        let mut count = None;
        self.0.query(c"SELECT count FROM commits WHERE publication=? AND state='committed' AND fingerprint IS NOT NULL", &[Text(&publication)],|row|{
            count=Some(row.integer(0) as usize);
            Ok(())
        })?;
        let Some(count) = count else { return Ok(None) };
        let mut outputs = vec![];
        let mut event = None;
        self.0.query(c"SELECT item,version,occurrence,position,member FROM committed_versions WHERE publication=? ORDER BY position", &[Text(&publication)], |row|{
            if row.integer(3) as usize!=outputs.len(){return Err(VOLUME_STALE)}
            if !row.bytes(2)?.is_empty(){
                let occurrence=parse_uuid(row.bytes(2)?)?;
                if event.is_some_and(|old|old!=occurrence)||row.integer(4)!=row.integer(3){ return Err(VOLUME_STALE) }
                event=Some(occurrence);
            }
            outputs.push(reference(row)?);
            Ok(())
        })?;
        if count != outputs.len() {
            return Err(VOLUME_STALE);
        }
        Ok(Some(Receipt {
            publication: id,
            outputs,
            event,
            replayed: true,
        }))
    }
    pub(crate) fn reserve(
        &self,
        id: Uuid,
        purpose: &str,
        hash: &[u8],
        count: usize,
    ) -> Result<Option<Receipt>> {
        if id.is_nil() || hash.is_empty() {
            return Err(INVALID_ARGUMENT);
        }
        let publication = key(id);
        let args = [
            Text(&publication),
            Text(purpose),
            Blob(hash),
            Integer(count as i64),
        ];
        let db = self.0;
        if db.scalar(
            c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=?)",
            &args[..1],
        )? != 0
        {
            if db.scalar(c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=? AND purpose=? AND fingerprint=? AND count=?)",&args)?!=1 {
                return Err(VOLUME_STALE);
            }
            if self.fact(id)? == CommitFact::Committed {
                return self.read_receipt(id)?.map(Some).ok_or(VOLUME_STALE);
            }
            authority::check(db, &publication)?;
        } else {
            let epoch = authority::epoch(db)?;
            db.run(
                c"INSERT INTO commits(publication,purpose,fingerprint,count,instance,epoch,state)
              SELECT ?,?,?,?,value,?,'pending' FROM properties WHERE name='instance'",
                &[args[0], args[1], args[2], args[3], Integer(epoch)],
            )?;
            if db.changes() != 1 {
                return Err(VOLUME_STALE);
            }
        }
        Ok(None)
    }
    pub(crate) fn complete(
        &self,
        id: Uuid,
        outputs: Vec<ContentRef>,
        event: Option<Uuid>,
    ) -> Result<Receipt> {
        let publication = key(id);
        let db = self.0;
        authority::check(db, &publication)?;
        db.run(c"UPDATE commits SET state='committed' WHERE publication=? AND state='pending' AND count=?",
            &[Text(&publication),Integer(outputs.len() as i64)])?;
        if db.changes() != 1 {
            return Err(VOLUME_STALE);
        }
        let occurrence = event.map(key);
        for (position, r) in outputs.iter().enumerate() {
            db.run(
                c"INSERT INTO committed_versions VALUES(?,?,?,?,?,?)",
                &[
                    Text(&publication),
                    Integer(position as i64),
                    Text(&key(r.id())),
                    Integer(r.version().ok_or(INVALID_ARGUMENT)? as i64),
                    occurrence.as_deref().map_or(Null, Text),
                    event.map_or(Null, |_| Integer(position as i64)),
                ],
            )?;
        }
        db.run(
            c"DELETE FROM commit_dependencies WHERE publication=?",
            &[Text(&publication)],
        )?;
        db.run(
            c"DELETE FROM publish_jobs WHERE publication=?",
            &[Text(&publication)],
        )?;
        Ok(Receipt {
            publication: id,
            outputs,
            event,
            replayed: false,
        })
    }

    pub(crate) fn retire(&self, id: Uuid) -> Result<()> {
        let db = self.0;
        let publication = key(id);
        if self.fact(id)? == CommitFact::Committed {
            return Err(VOLUME_STALE);
        }
        db.run(c"INSERT INTO commits SELECT ?,'abandoned',value,0,'retired',NULL,0 FROM properties WHERE name='instance'
          ON CONFLICT(publication) DO UPDATE SET state='retired',fingerprint=NULL
          WHERE state='pending' AND purpose!='turn' AND instance=excluded.instance",&[Text(&publication)])?;
        if db.changes() != 1
            && db.scalar(
                c"SELECT EXISTS(SELECT 1 FROM commits WHERE publication=? AND state='retired')",
                &[Text(&publication)],
            )? != 1
        {
            return Err(VOLUME_STALE);
        }
        db.run(
            c"DELETE FROM commit_dependencies WHERE publication=?",
            &[Text(&publication)],
        )?;
        db.run(
            c"DELETE FROM publish_jobs WHERE publication=?",
            &[Text(&publication)],
        )?;
        db.run(c"DELETE FROM pending_writes WHERE id IN (SELECT item FROM image_permits WHERE publication=?)",&[Text(&publication)])
    }
}

impl Live {
    pub fn commit_fact(&self, id: Uuid) -> Result<CommitFact> {
        self.check()?;
        self.read(|catalog, _| catalog.fact(id))
    }
    pub fn receipt(&self, id: Uuid) -> Result<Option<Receipt>> {
        self.check()?;
        self.read(|catalog, _| catalog.read_receipt(id))
    }
    pub fn output_state(&self, id: Uuid, position: usize) -> Result<OutputState> {
        self.check()?;
        self.read(|catalog,_|{
            let publication=key(id);
            match catalog.fact(id)?{
                CommitFact::Uncommitted=>Ok(OutputState::Pending),
                CommitFact::Retired=>Ok(OutputState::Retired),
                CommitFact::Committed=>{
                    let mut result=OutputState::Deleted;
                    catalog.0.query(c"SELECT item,version FROM committed_versions WHERE publication=? AND position=?",
                       &[Text(&publication),Integer(i64::try_from(position).map_err(|_|INVALID_ARGUMENT)?)],|row|{
                        result=OutputState::Available(reference(row)?);
                        Ok(())
                    })?;
                    Ok(result)
                }
            }
        })
    }
    /// Include every history member, even after recovery with no publication
    /// receipt. Read the durable aliases in the same snapshot.
    pub fn deletion_targets(&self, ids: &[Uuid]) -> Result<DeletionTargets> {
        self.check()?;
        let ids = serde_json::to_string(&ids.iter().copied().map(key).collect::<Vec<_>>())
            .map_err(|_| INVALID_ARGUMENT)?;
        self.read(|catalog,_|{
            let mut records = Vec::new();
            let mut positions = Vec::new();
            catalog.0.query(c"WITH requested(item) AS (SELECT value FROM json_each(?)),
              targets(item) AS (SELECT item FROM requested
                UNION SELECT answer FROM chat_turns WHERE conversation IN requested AND answer IS NOT NULL
                UNION SELECT o.item FROM events e JOIN occurrences o ON e.id=o.id WHERE e.item IN requested)
              SELECT item,-1 FROM targets
              UNION SELECT publication,position FROM committed_versions WHERE item IN targets
              UNION SELECT final_key,0 FROM chat_turns WHERE conversation IN requested AND finished IS NULL",
              &[Text(&ids)],|r|{
                let id = parse_uuid(r.bytes(0)?)?;
                match r.integer(1) {
                    -1 => records.push(id),
                    n => positions.push((id,n.try_into().map_err(|_| INVALID_ARGUMENT)?)),
                }
                Ok(())
              })?;
            Ok(DeletionTargets {records, positions})
        })
    }
    pub fn publication_positions(&self, r: ContentRef) -> Result<Vec<(Uuid, usize)>> {
        self.check()?;
        self.read(|catalog, _| {
            let mut keys = Vec::new();
            catalog.0.query(
                c"SELECT publication,position FROM committed_versions WHERE item=? AND version=?",
                &[
                    Text(&key(r.id())),
                    Integer(r.version().ok_or(INVALID_ARGUMENT)? as i64),
                ],
                |row| {
                    keys.push((parse_uuid(row.bytes(0)?)?, row.integer(1) as usize));
                    Ok(())
                },
            )?;
            Ok(keys)
        })
    }
    pub fn abandon_publication(&self, id: Uuid) -> Result<()> {
        self.check()?;
        self.write(|catalog| {
            catalog.0.transaction(|| {
                catalog.require_unbound(&key(id))?;
                catalog.retire(id)
            })
        })
    }
}
