//! Register an AI call before dispatch. A checkpoint updates its journal,
//! never the immutable answer. Only the terminal transition creates a result.
use super::{Catalog, ChatWrite};
use crate::{
    VOLUME_STALE,
    content::{Output, Publication, TurnRecovery, authority, key},
    sqlite::{INVALID_ARGUMENT, Result, Value::*},
};
use andthen_core::{
    content::{
        ContentRef, Selection,
        access::{Access, Purpose},
    },
    operation::{Builtin, OperationId},
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub struct ChatTurn<'a> {
    pub id: Uuid,
    pub time: f64,
    pub definition: u64,
    pub inputs: Option<&'a Selection>,
    pub context: Vec<Uuid>,
    pub retry_of: Option<Uuid>,
    pub request: Vec<u8>,
    pub status: &'a str,
    pub finished: bool,
    pub answer: &'a str,
}

impl ChatTurn<'_> {
    fn publication<'a>(
        &self,
        operation: &'a str,
        definition: u64,
    ) -> Result<Option<Publication<'a>>> {
        let Some(inputs) = self.inputs else {
            return Ok(None);
        };
        if self.retry_of.is_some() {
            return Err(INVALID_ARGUMENT);
        }
        let plan = Publication {
            key: self.id,
            execution: self.id,
            operation,
            definition,
            frame_seconds: None,
            grant: Access::publish(inputs, Purpose::Ai).map_err(|_| INVALID_ARGUMENT)?,
            outputs: &[],
            time: self.time,
        };
        plan.validate()?;
        Ok(Some(plan))
    }

    fn terminal(&self) -> Option<Vec<u8>> {
        self.finished.then(|| {
            let mut digest = Sha256::new();
            digest.update(self.status.as_bytes());
            digest.update([0]);
            digest.update(self.answer.as_bytes());
            digest.finalize().to_vec()
        })
    }
}

impl crate::live::Live {
    pub fn put_chat_image(
        &self,
        bytes: &[u8],
        now: f64,
        allowed: impl FnOnce() -> bool,
    ) -> Result<String> {
        self.publish(|repo| {
            if !allowed() {
                return Err(VOLUME_STALE);
            }
            authority::epoch(repo.catalog().0)?;
            repo.db.put_image(&repo.root, bytes, repo.target, now)
        })
    }
}

impl Catalog<'_> {
    pub fn unfinished_chats(&self) -> Result<Vec<(Uuid, Uuid)>> {
        let mut ids = Vec::new();
        self.0.query(
            c"SELECT conversation,id FROM chat_turns WHERE finished IS NULL ORDER BY conversation,id",
            &[],
            |row| {
                ids.push((
                Uuid::try_parse_ascii(row.bytes(0)?).map_err(|_|VOLUME_STALE)?,
                Uuid::try_parse_ascii(row.bytes(1)?).map_err(|_|VOLUME_STALE)?
                ));
                Ok(())
            },
        )?;
        Ok(ids)
    }

    // A caller replaying admission still has the frozen uses. History
    // and subsequent checkpoints only have the independent request.
    fn same_admission(&self, turn: &ChatTurn<'_>) -> Result<bool> {
        if turn.inputs.is_none() {
            return Ok(true);
        }
        let mut matches = false;
        self.0.query(
            c"SELECT operation,definition,receipt FROM executions WHERE id=?",
            &[Text(&key(turn.id))],
            |row| {
                let operation = std::str::from_utf8(row.bytes(0)?)
                    .map_err(|_| VOLUME_STALE)?
                    .to_owned();
                let definition = std::str::from_utf8(row.bytes(1)?)
                    .map_err(|_| VOLUME_STALE)?
                    .parse()
                    .map_err(|_| VOLUME_STALE)?;
                let plan = turn
                    .publication(&operation, definition)?
                    .ok_or(INVALID_ARGUMENT)?;
                matches = (turn.definition == 0 || turn.definition == definition)
                    && plan.fingerprint()? == row.bytes(2)?;
                Ok(())
            },
        )?;
        Ok(matches)
    }

    /// Confirm both the registration receipt and this exact journal state.
    /// A later checkpoint cannot acknowledge a stale foreground write.
    pub fn turn_matches(&self, conversation: &str, turn: &ChatTurn<'_>) -> Result<bool> {
        if !self.same_admission(turn)? {
            return Ok(false);
        }
        let mut matched = false;
        self.0.query(c"SELECT digest, finished, checkpoint, final_key FROM chat_turns WHERE conversation=? AND id=?",
           &[Text(conversation),Text(&key(turn.id))], |row| {
            if row.bytes(0)? != Sha256::digest(&turn.request).as_slice() || self.read_receipt(turn.id)?.is_none() {return Ok(());}
            let terminal=row.bytes(1)?;
            matched=match turn.terminal(){
                Some(digest) if digest==terminal => {
                    let id=Uuid::try_parse_ascii(row.bytes(3)?).map_err(|_|VOLUME_STALE)?;
                    self.read_receipt(id)?.is_some()
                }
                None if terminal.is_empty()=>row.bytes(2)?==turn.answer.as_bytes(),
                _=>false
            };
            Ok(())
        })?;
        Ok(matched)
    }

    /// Called only inside the transaction which will publish the requested
    /// terminal state. Rolling back also rolls back the grant.
    pub fn authorize_turn(&self, turn: Uuid) -> Result<()> {
        let id = self.finalization_key(turn)?.ok_or(VOLUME_STALE)?;
        match self.turn_recovery(turn)? {
            TurnRecovery::AwaitingAuthorization => self.reauthorize(id, None),
            TurnRecovery::Resume | TurnRecovery::Finished => Ok(()),
            _ => Err(VOLUME_STALE),
        }
    }

    pub fn finalization_key(&self, turn: Uuid) -> Result<Option<Uuid>> {
        let mut id = None;
        self.0.query(
            c"SELECT final_key FROM chat_turns WHERE id=?",
            &[Text(&key(turn))],
            |r| {
                id = Some(Uuid::try_parse_ascii(r.bytes(0)?).map_err(|_| VOLUME_STALE)?);
                Ok(())
            },
        )?;
        Ok(id)
    }
    pub fn turn_recovery(&self, turn: Uuid) -> Result<TurnRecovery> {
        let mut state = TurnRecovery::Deleted;
        self.0.query(c"SELECT final_key,finished IS NOT NULL,state,instance=(SELECT value FROM properties WHERE name='instance')
            FROM chat_turns t JOIN commits c ON c.publication=t.final_key WHERE t.id=?",&[Text(&key(turn))], |r|{
            state=match (r.integer(1),r.integer(3),r.bytes(2)?) {
                (1,_,b"committed")=>TurnRecovery::Finished,
                (0,0,b"pending")=>TurnRecovery::Snapshot,
                (0,1,b"pending")=>{
                    let publication=std::str::from_utf8(r.bytes(0)?).map_err(|_|VOLUME_STALE)?;
                    if authority::check(self.0,publication).is_ok(){TurnRecovery::Resume}else{TurnRecovery::AwaitingAuthorization}
                }
                _=>return Err(VOLUME_STALE)
            };
            Ok(())
        })?;
        Ok(state)
    }
    pub fn conversation_for(&self, answer: ContentRef) -> Result<Option<Uuid>> {
        let mut owner = None;
        self.0.query(
            c"SELECT t.conversation FROM chat_turns t JOIN outputs o ON o.execution=t.id
                    WHERE t.answer=? AND o.version=?",
            &[
                Text(&key(answer.id())),
                Integer(answer.version().ok_or(INVALID_ARGUMENT)? as i64),
            ],
            |row| {
                owner = Some(Uuid::try_parse_ascii(row.bytes(0)?).map_err(|_| INVALID_ARGUMENT)?);
                Ok(())
            },
        )?;
        Ok(owner)
    }

    fn register_turn(
        &self,
        conversation: &str,
        record: &ChatWrite<'_>,
        position: usize,
    ) -> Result<()> {
        let turn = &record.turns[position];
        let id = key(turn.id);
        let final_key = Uuid::new_v4();
        let request_hash = Sha256::digest(&turn.request);
        if self
            .reserve(turn.id, "registration", &request_hash, 0)?
            .is_some()
            || self.reserve(final_key, "turn", &request_hash, 1)?.is_some()
        {
            return Err(VOLUME_STALE);
        }
        let operation = if let Some(retry) = turn.retry_of {
            let mut operation = None;
            self.0.query(
                c"SELECT x.operation FROM chat_turns t JOIN executions x ON x.id=t.id
                WHERE t.conversation=? AND t.id=? AND t.finished IS NOT NULL",
                &[Text(conversation), Text(&key(retry))],
                |row| {
                    operation = Some(
                        String::from_utf8(row.bytes(0)?.to_vec()).map_err(|_| INVALID_ARGUMENT)?,
                    );
                    Ok(())
                },
            )?;
            operation.ok_or(VOLUME_STALE)?
        } else if position == 0 && !record.template.is_nil() {
            OperationId::Template(record.template).key()
        } else {
            OperationId::Builtin(Builtin::FollowUp).key()
        };
        let definition = if turn.definition == 0 {
            let digest = Sha256::digest(&record.template_snapshot);
            u64::from_be_bytes(digest[..8].try_into().map_err(|_| INVALID_ARGUMENT)?).max(1)
        } else {
            turn.definition
        };
        if let Some(plan) = turn.publication(&operation, definition)? {
            self.start_execution(&plan, &plan.fingerprint()?)?;
        } else {
            self.reserve_execution(
                turn.id,
                turn.id,
                &operation,
                definition,
                turn.time,
                &Sha256::digest(&turn.request),
            )?;
        }
        if let Some(retry) = turn.retry_of {
            // Reuse only still-authorized edges. Removing the source before
            // retry must not revive its old ID or synthesize an ancestor.
            self.0.run(c"INSERT INTO inputs SELECT ?,position,item,version,occurrence,role,representation,start,end,member,source_position,ocr_revision
                            FROM inputs WHERE execution=?",&[Text(&id),Text(&key(retry))])?;
        } else {
            let start = turn.inputs.map_or(0, |inputs| inputs.items().len());
            let first_context = turn
                .inputs
                .and_then(|inputs| (0..start).map(|i| inputs.source_position(i)).max())
                .map_or(Ok(0), |n| n.checked_add(1).ok_or(INVALID_ARGUMENT))?;
            for (index, context) in turn.context.iter().enumerate() {
                self.0.run(
                    c"INSERT INTO inputs(execution,position,source_position,item,version,role,representation)
                    SELECT ?,?,?,t.answer,v.version,'context','plain_text' FROM chat_turns t
                    JOIN committed_versions v ON v.publication=t.final_key AND v.item=t.answer AND v.position=0
                    WHERE t.conversation=? AND t.id=? AND t.answer IS NOT NULL",
                    &[
                        Text(&id),
                        Integer((start + index) as i64),
                        Integer(first_context.checked_add(index).and_then(|n| i64::try_from(n).ok()).ok_or(INVALID_ARGUMENT)?),
                        Text(conversation),
                        Text(&key(*context)),
                    ],
                )?;
                if self.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
            }
        }
        self.0.run(
            c"INSERT INTO chat_turns(id,conversation,position,digest,final_key,retry_of) VALUES(?,?,?,?,?,?)",
            &[
                Text(&id),
                Text(conversation),
                Integer(position as i64),
                Blob(&request_hash),Text(&key(final_key)),turn.retry_of.map(key).as_deref().map_or(Null,Text),
            ],
        )?;
        self.complete(turn.id, vec![], None)?;
        Ok(())
    }

    pub(super) fn save_turns(&self, conversation: &str, record: &ChatWrite<'_>) -> Result<()> {
        let mut existing = 0;
        let mut finished = 0;
        self.0.query(
            c"SELECT id,digest,finished FROM chat_turns WHERE conversation=? ORDER BY position",
            &[Text(conversation)],
            |row| {
                let turn = record.turns.get(existing).ok_or(VOLUME_STALE)?;
                if row.bytes(0)? != key(turn.id).as_bytes()
                    || row.bytes(1)? != Sha256::digest(&turn.request).as_slice()
                    || !self.same_admission(turn)?
                {
                    return Err(VOLUME_STALE);
                }
                let terminal = row.bytes(2)?;
                if !terminal.is_empty() {
                    if turn.terminal().as_deref() != Some(terminal) || finished != existing {
                        return Err(VOLUME_STALE);
                    }
                    finished += 1;
                }
                existing += 1;
                Ok(())
            },
        )?;
        for (position, turn) in record.turns.iter().enumerate().skip(finished) {
            if position >= existing {
                self.register_turn(conversation, record, position)?;
            }
            let final_key = self.finalization_key(turn.id)?.ok_or(VOLUME_STALE)?;
            authority::check(self.0, &key(final_key))?;
            let Some(digest) = turn.terminal() else {
                if position + 1 != record.turns.len() {
                    return Err(VOLUME_STALE);
                }
                self.0.run(c"UPDATE chat_turns SET sequence=sequence+(checkpoint<>?1),checkpoint=?1
                   WHERE id=?2 AND finished IS NULL AND (checkpoint='' OR
                     substr(CAST(?1 AS BLOB),1,length(CAST(checkpoint AS BLOB)))=CAST(checkpoint AS BLOB))",
                   &[Text(turn.answer),Text(&key(turn.id))])?;
                if self.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                continue;
            };
            let id = key(turn.id);
            let answer = if turn.answer.trim().is_empty() {
                Null
            } else {
                self.publish_output(
                    &id,
                    0,
                    None,
                    &[],
                    Output::Text {
                        id: turn.id,
                        text: turn.answer,
                    },
                    turn.time,
                )?;
                Text(&id)
            };
            self.0.run(
                c"UPDATE chat_turns SET finished=?,answer=?,checkpoint='',sequence=sequence+1 WHERE id=? AND finished IS NULL",
                &[Blob(&digest), answer, Text(&id)],
            )?;
            if self.0.changes() != 1 {
                return Err(VOLUME_STALE);
            }
            let outputs = if turn.answer.trim().is_empty() {
                vec![]
            } else {
                vec![ContentRef::new(turn.id, 1).map_err(|_| INVALID_ARGUMENT)?]
            };
            self.0.run(
                c"UPDATE commits SET count=?,fingerprint=? WHERE publication=? AND state='pending'",
                &[
                    Integer(outputs.len() as i64),
                    Blob(&digest),
                    Text(&key(final_key)),
                ],
            )?;
            self.complete(final_key, outputs, None)?;
        }
        Ok(())
    }
}
