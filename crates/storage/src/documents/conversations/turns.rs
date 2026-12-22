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
    /// Original slots in the final request. Native attachments need no
    /// persisted identity but still occupy a slot.
    pub positions: &'a [usize],
    pub inputs: Option<&'a Selection>,
    pub context: Vec<Uuid>,
    pub retry_of: Option<Uuid>,
    pub request: Vec<u8>,
    pub status: &'a str,
    pub finished: bool,
    pub answer: &'a str,
}

impl ChatTurn<'_> {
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

    /// Confirm both the registration receipt and this exact journal state.
    /// A later checkpoint cannot acknowledge a stale foreground write.
    pub fn turn_matches(&self, conversation: &str, turn: &ChatTurn<'_>) -> Result<bool> {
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
        if let Some(inputs) = turn.inputs {
            let plan = Publication {
                key: turn.id,
                execution: turn.id,
                operation: &operation,
                definition,
                frame_seconds: None,
                grant: Access::publish(inputs, Purpose::Ai).map_err(|_| INVALID_ARGUMENT)?,
                outputs: &[],
                time: turn.time,
            };
            plan.validate()?;
            if turn.positions.len() != inputs.items().len()
                || !turn.positions.windows(2).all(|pair| pair[0] < pair[1])
            {
                return Err(INVALID_ARGUMENT);
            }
            self.start_execution(&plan, &plan.fingerprint()?)?;
            for (old, &slot) in turn.positions.iter().enumerate().rev() {
                if old != slot {
                    self.0.run(
                        c"UPDATE inputs SET position=? WHERE execution=? AND position=?",
                        &[
                            Integer(i64::try_from(slot).map_err(|_| INVALID_ARGUMENT)?),
                            Text(&id),
                            Integer(old as i64),
                        ],
                    )?;
                }
            }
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
            if turn.inputs.is_some() {
                return Err(INVALID_ARGUMENT);
            }
            // Reuse only still-authorized edges. Removing the source before
            // retry must not revive its old ID or synthesize an ancestor.
            self.0.run(c"INSERT INTO inputs SELECT ?,position,item,version,occurrence,role,representation,start,end,member
                            FROM inputs WHERE execution=?",&[Text(&id),Text(&key(retry))])?;
        } else {
            let start = turn.positions.last().map_or(0, |n| n.saturating_add(1));
            for (index, context) in turn.context.iter().enumerate() {
                self.0.run(
                    c"INSERT INTO inputs(execution,position,item,version,role,representation)
                    SELECT ?,?,t.answer,v.version,'context','plain_text' FROM chat_turns t
                    JOIN committed_versions v ON v.publication=t.final_key AND v.item=t.answer AND v.position=0
                    WHERE t.conversation=? AND t.id=? AND t.answer IS NOT NULL",
                    &[
                        Text(&id),
                        Integer((start + index) as i64),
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
