//! One durable intent per delivery slot. A lost receipt cannot authorize
//! another attempt. Neither destinations nor source text belong in this log.
use super::*;
use crate::live::Live;
use andthen_core::{
    content::Selected,
    operation::{Delivery, UsePurpose},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    Confirmed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub intent: Uuid,
    pub item_index: u32,
    pub attempt: u32,
    pub op: Delivery,
    pub materials: Vec<Material>,
    pub outcome: Outcome,
    /// For a two-step paste, the outcome describes the insertion only.
    pub clipboard_confirmed: bool,
    /// A receipt can outlive the source grant. Never reconstruct that grant
    /// by opening the durable version as an independent library selection.
    pub requires_source: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Material {
    pub source: ContentRef,
    pub source_position: usize,
    pub ocr_revision: Option<[u8; 32]>,
    pub member: Option<usize>,
    pub role: Role,
    pub event: Option<Uuid>,
    pub representation: Representation,
    pub range: Option<std::ops::Range<usize>>,
}

fn operation(op: Delivery) -> &'static str {
    match op {
        Delivery::Copy => "copy",
        Delivery::Paste => "paste",
        Delivery::Export => "export",
        Delivery::Pin => "pin",
    }
}

impl Live {
    pub fn prepare_delivery(
        &self,
        intent: Uuid,
        item_index: u32,
        attempt: u32,
        op: Delivery,
        source: &Selected,
    ) -> Result<()> {
        if self.prepare_materials(
            intent,
            item_index,
            attempt,
            op,
            &Selection::from(source.clone()),
            false,
        )? {
            Ok(())
        } else {
            Err(INVALID_ARGUMENT)
        }
    }

    /// Returns false when the entire delivery must stay in memory. Resolve
    /// every pending alias in the writer transaction before logging any item.
    pub fn prepare_materials(
        &self,
        intent: Uuid,
        item_index: u32,
        attempt: u32,
        op: Delivery,
        selection: &Selection,
        requires_mount: bool,
    ) -> Result<bool> {
        let sources = selection.items();
        if intent.is_nil() || attempt == 0 || sources.is_empty() || sources.len() > 4096 {
            return Err(INVALID_ARGUMENT);
        }
        self.check()?;
        let purpose = UsePurpose::Deliver(op);
        if !purpose.permitted(|p| selection.allows(p)) {
            return Err(VOLUME_STALE);
        }
        // Scope the retry to what was authorized at admission. A live
        // grant never goes to disk; the open-instance id only prevents a
        // later connection from resubmitting the same effect.
        let name = operation(op);
        // A linked note, local editing layers or a decoder handoff also
        // depend on a live gesture. Never reopen these as a plain pin.
        let scoped = if requires_mount
            || !purpose.permitted(|p| sources.iter().all(|s| !s.requires_grant(p)))
        {
            format!("{name}@{}", self.generation())
        } else if sources.iter().any(|s| s.origin() == Origin::Import) {
            format!("{name}@library")
        } else {
            name.to_owned()
        };
        self.write(|db| db.0.transaction(||{
            let mut aliases=Vec::with_capacity(sources.len());
            for source in sources {
                if !source.valid(){return Err(VOLUME_STALE)}
                if source.retention()==Retention::Library{
                    db.validate_frozen_input(source)?;
                    aliases.push((Some(source.reference()),None));
                    continue;
                }
                // Only immutable output grants issue recordable positions.
                // Revocation-only addresses (unfinished AI turns) stay local.
                let Some((publication,pos))=source.publication() else{return Ok(false)};
                let publication=key(publication);
                // Freeze precedes durable registration. Even if Publish has
                // not reserved the key yet, record the authorized position.
                // resolve_delivery will attach it on commit.
                let mut resolved=Some(None);
                db.0.query(c"SELECT v.item,v.version,c.state,c.purpose,c.count,c.instance=(SELECT value FROM properties WHERE name='instance')
                   FROM commits c LEFT JOIN committed_versions v ON v.publication=c.publication AND v.position=?2
                   WHERE c.publication=?1",&[Text(&publication),Integer(pos as i64)],|row|{
                    if !matches!(row.bytes(3)?,b"publication"|b"image") || row.integer(5)==0 {return Err(VOLUME_STALE)}
                    if row.bytes(2)?==b"retired" {resolved=None;return Ok(())}
                    if pos as i64>=row.integer(4){return Err(VOLUME_STALE)}
                    let has_item=!row.bytes(0)?.is_empty();
                    resolved=Some(match row.bytes(2)?{
                        b"committed" if has_item=>Some(reference(row)?),
                        b"pending"=>None,
                        _=>return Err(VOLUME_STALE),
                    });
                    Ok(())
                })?;
                let Some(r)=resolved else{return Ok(false)};
                aliases.push((r,Some((publication,pos))));
            }
            let id=key(intent);
            let args=[Text(&id),Integer(i64::from(item_index)),Text(&scoped),Integer(i64::from(attempt))];
            let sql=if attempt==1 {
                c"INSERT INTO deliveries(intent,position,operation,attempt) VALUES(?,?,?,?) ON CONFLICT DO NOTHING"
            } else {
                c"UPDATE deliveries SET outcome=NULL,attempt=?4 WHERE intent=?1 AND position=?2 AND operation=?3
                    AND attempt=?4-1 AND outcome='failed' AND acknowledged=0"
            };
            db.0.run(sql,&args)?;
            if db.0.changes()!=1{return Err(VOLUME_STALE)}
            if attempt>1 && db.0.scalar(c"SELECT count(*) FROM delivery_materials WHERE intent=? AND position=?",&args[..2])?!=sources.len() as i64 {
                return Err(VOLUME_STALE)
            }
            for (index,source) in sources.iter().enumerate(){
                let (reference,alias)=&aliases[index];
                let reference=*reference;
                let publication=alias.as_ref().map(|(key,_)|key.as_str());
                let output=alias.as_ref().map(|(_,p)|*p);
                let item=reference.map(|r|key(r.id()));
                let event=source.event().map(key);
                let role=code(json!(source.role()))?;
                let representation=code(json!(source.representation()))?;
                let range=source.range();
                let revision=used_ocr_revision(source);
                let material=[
                    args[0],args[1],Integer(index as i64),
                    item.as_deref().map_or(Null,Text),
                    match reference {Some(r)=>Integer(r.version().ok_or(INVALID_ARGUMENT)? as i64), None=>Null},
                    event.as_deref().map_or(Null,Text),source.member().map_or(Null,|m|Integer(m as i64)),
                    Text(&role),Text(&representation),
                    range.as_ref().map_or(Null,|r|Integer(r.start as i64)),range.map_or(Null,|r|Integer(r.end as i64)),
                    publication.map_or(Null,Text),output.map_or(Null,|p|Integer(p as i64)),
                    Integer(selection.source_position(index).try_into().map_err(|_|INVALID_ARGUMENT)?),
                    revision.as_ref().map_or(Null,|r|Blob(r))];
                if attempt==1{
                    db.0.run(c"INSERT INTO delivery_materials VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",&material)?;
                }else if db.0.scalar(c"SELECT EXISTS(SELECT 1 FROM delivery_materials WHERE intent=?1 AND position=?2 AND ordinal=?3
                    AND item IS ?4 AND version IS ?5 AND occurrence IS ?6 AND member IS ?7 AND role=?8
                    AND representation=?9 AND start IS ?10 AND end IS ?11
                    AND (?4 IS NOT NULL OR (publication=?12 AND output=?13)) AND source_position=?14 AND ocr_revision IS ?15)",&material)?!=1{
                    return Err(VOLUME_STALE)
                }
            }
            db.0.run(c"INSERT INTO delivery_steps VALUES(?1,?2,?4,0,NULL)",&args)?;
            Ok(true)
        }))
    }
    /// Record the proven clipboard change before granting the insertion
    /// step. Replaying this transition cannot produce a second permit.
    pub fn begin_insertion(&self, intent: Uuid, item_index: u32, attempt: u32) -> Result<()> {
        self.check()?;
        self.write(|db| {
            db.0.transaction(|| {
                let args = [
                    Text(&key(intent)),
                    Integer(i64::from(item_index)),
                    Integer(i64::from(attempt)),
                ];
                db.0.run(
                    c"UPDATE delivery_steps SET outcome='confirmed'
                WHERE intent=?1 AND position=?2 AND attempt=?3 AND step=0 AND outcome IS NULL
                AND EXISTS(SELECT 1 FROM deliveries WHERE intent=?1 AND position=?2 AND attempt=?3
                   AND operation IN ('paste','paste@library',?4) AND outcome IS NULL AND acknowledged=0)",
                    &[args[0],args[1],args[2],Text(&format!("paste@{}", self.generation()))],
                )?;
                if db.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                db.0.run(c"INSERT INTO delivery_steps VALUES(?1,?2,?3,1,NULL)", &args)
            })
        })
    }
    /// The clipboard was published, but no paste was sent. The insertion
    /// reservation may have rolled back or committed without a reply. Settle
    /// both facts atomically without ever issuing another insertion permit.
    pub fn finish_unsent_paste(&self, intent: Uuid, item_index: u32, attempt: u32) -> Result<()> {
        self.check()?;
        self.write(|db| {
            db.0.transaction(|| {
                let args = [
                    Text(&key(intent)),
                    Integer(i64::from(item_index)),
                    Integer(i64::from(attempt)),
                ];
                db.0.run(
                    c"UPDATE deliveries SET outcome='failed'
                      WHERE intent=?1 AND position=?2 AND attempt=?3
                        AND operation IN ('paste','paste@library',?4)
                        AND (outcome IS NULL OR outcome='failed')",
                    &[
                        args[0],
                        args[1],
                        args[2],
                        Text(&format!("paste@{}", self.generation())),
                    ],
                )?;
                if db.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                db.0.run(
                    c"UPDATE delivery_steps SET outcome='confirmed'
                      WHERE intent=?1 AND position=?2 AND attempt=?3 AND step=0
                        AND (outcome IS NULL OR outcome='confirmed')",
                    &args,
                )?;
                if db.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                db.0.run(
                    c"INSERT INTO delivery_steps VALUES(?1,?2,?3,1,'failed')
                      ON CONFLICT DO UPDATE SET outcome='failed'
                      WHERE outcome IS NULL OR outcome='failed'",
                    &args,
                )?;
                if db.0.changes() != 1 {
                    return Err(VOLUME_STALE);
                }
                Ok(())
            })
        })
    }
    pub fn finish_delivery(
        &self,
        intent: Uuid,
        item_index: u32,
        attempt: u32,
        outcome: Outcome,
    ) -> Result<()> {
        self.check()?;
        self.write(|db| {
            let state = match outcome {
                Outcome::Sent => "sent",
                Outcome::Confirmed => "confirmed",
                Outcome::Failed => "failed",
                Outcome::Unknown => "unknown",
            };
            db.0.transaction(|| {
            db.0.run(
                c"UPDATE deliveries SET outcome=?1 WHERE intent=?2 AND position=?3 AND attempt=?4
                    AND (outcome=?1 OR outcome IS NULL)",
                &[
                    Text(state),
                    Text(&key(intent)),
                    Integer(i64::from(item_index)),
                    Integer(i64::from(attempt)),
                ],
            )?;
            if db.0.changes() != 1 {
                return Err(VOLUME_STALE);
            }
            db.0.run(c"UPDATE delivery_steps SET outcome=?1 WHERE intent=?2 AND position=?3 AND attempt=?4
                AND step=(SELECT max(step) FROM delivery_steps WHERE intent=?2 AND position=?3 AND attempt=?4)
                AND (outcome IS NULL OR outcome=?1)",
                &[Text(state),Text(&key(intent)),Integer(i64::from(item_index)),Integer(i64::from(attempt))])?;
            if db.0.changes()!=1{return Err(VOLUME_STALE)}
            Ok(())
            })
        })
    }

    pub fn acknowledge_delivery(&self, intent: Uuid, item_index: u32, attempt: u32) -> Result<()> {
        if intent.is_nil() || attempt == 0 {
            return Err(INVALID_ARGUMENT);
        }
        self.check()?;
        self.write(|db| {
            db.0.run(c"UPDATE deliveries SET acknowledged=1, outcome=coalesce(outcome,'unknown')
                WHERE intent=? AND position=? AND attempt=? AND (outcome IS NULL OR outcome IN ('unknown','failed'))",
                &[Text(&key(intent)),Integer(i64::from(item_index)), Integer(i64::from(attempt))])?;
            // Removing a source cascades to its ledger. A stale pending
            // view can still dismiss the vanished item, never a newer attempt.
            if db.0.changes() != 1 && db.0.scalar(
                c"SELECT EXISTS(SELECT 1 FROM deliveries WHERE intent=? AND position=?)",
                &[Text(&key(intent)), Integer(i64::from(item_index))],
            )? != 0 {
                return Err(VOLUME_STALE);
            }
            Ok(())
        })
    }
}

impl Catalog<'_> {
    pub fn delivery_steps(
        &self,
        intent: Uuid,
        position: u32,
        attempt: u32,
    ) -> Result<Vec<Option<Outcome>>> {
        let mut steps = Vec::new();
        self.0.query(c"SELECT step,outcome FROM delivery_steps WHERE intent=? AND position=? AND attempt=? ORDER BY step",
            &[Text(&key(intent)),Integer(position.into()),Integer(attempt.into())],|row|{
                if row.integer(0)!=steps.len() as i64{return Err(VOLUME_STALE)}
                steps.push(match row.bytes(1)?{
                    b"confirmed"=>Some(Outcome::Confirmed),b"sent"=>Some(Outcome::Sent),
                    b"failed"=>Some(Outcome::Failed),b"unknown"=>Some(Outcome::Unknown),
                    b""=>None,_=>return Err(VOLUME_STALE)
                });
                Ok(())
            })?;
        Ok(steps)
    }
    pub fn pending_deliveries(&self) -> Result<Vec<Pending>> {
        let mut pending = Vec::new();
        self.0.query(c"SELECT intent,position,attempt,operation,outcome,
            EXISTS(SELECT 1 FROM delivery_steps s WHERE s.intent=d.intent AND s.position=d.position
                   AND s.attempt=d.attempt AND s.step=0 AND s.outcome='confirmed')
            FROM deliveries d
            WHERE acknowledged=0 AND (outcome IS NULL OR outcome IN ('unknown','failed'))
            ORDER BY intent,position", &[], |row| {
                let mut name = row.bytes(3)?.splitn(2, |byte| *byte == b'@');
                let op = match name.next().ok_or(INVALID_ARGUMENT)? {
                    b"copy" => Delivery::Copy,
                    b"paste" => Delivery::Paste,
                    b"export" => Delivery::Export,
                    b"pin" => Delivery::Pin,
                    _ => return Err(INVALID_ARGUMENT),
                };
                let scope = name.next();
                let mut requires_source = match scope {
                    None | Some(b"library") => false,
                    Some(value) => { parse_uuid(value)?; true }
                };
                let unscoped = scope.is_none();
                let intent=parse_uuid(row.bytes(0)?)?;
                let mut materials=Vec::new();
                let mut unresolved=false;
                self.0.query(c"SELECT item,version,occurrence,member,role,representation,start,end,start IS NOT NULL,ordinal,source_position,ocr_revision,
                    EXISTS(SELECT 1 FROM content c WHERE c.item=delivery_materials.item AND c.origin='import') FROM delivery_materials
                    WHERE intent=? AND position=? ORDER BY ordinal",&[Text(&key(intent)),Integer(row.integer(1))], |material|{
                    if material.bytes(0)?.is_empty(){unresolved=true;return Ok(())}
                    if unresolved{return Ok(())}
                    if material.integer(9)!=materials.len() as i64{return Err(VOLUME_STALE)}
                    // Unscoped imports predate durable evidence distinguishing
                    // a live source from an independent library selection.
                    requires_source |= unscoped && material.integer(12)!=0;
                    let event=material.bytes(2)?;
                    let event=if event.is_empty(){None}else{Some(parse_uuid(event)?)};
                    materials.push(Material{
                        source:reference(material)?,event,member:event.map(|_|material.integer(3) as usize),
                        source_position:material.integer(10) as usize,ocr_revision:read_ocr_revision(material,11)?,
                        role:serde_json::from_value(json!(string(material,4)?)).map_err(|_|INVALID_ARGUMENT)?,
                        representation:serde_json::from_value(json!(string(material,5)?)).map_err(|_|INVALID_ARGUMENT)?,
                        range:(material.integer(8)!=0).then(||material.integer(6) as usize..material.integer(7) as usize)
                    });
                    Ok(())
                })?;
                if unresolved{return Ok(())}
                if materials.is_empty(){return Err(VOLUME_STALE)}
                pending.push(Pending{intent,item_index:u32::try_from(row.integer(1)).map_err(|_|INVALID_ARGUMENT)?,
                    attempt:u32::try_from(row.integer(2)).map_err(|_|INVALID_ARGUMENT)?,op,materials,requires_source,
                    clipboard_confirmed:op==Delivery::Paste && row.integer(5)!=0,
                    outcome:if row.bytes(4)?==b"failed"{Outcome::Failed}else{Outcome::Unknown}});
                Ok(())
            })?;
        Ok(pending)
    }
    pub fn unknown_deliveries(&self) -> Result<usize> {
        Ok(self.0.scalar(
            c"SELECT COUNT(*) FROM deliveries WHERE acknowledged=0 AND (outcome IS NULL OR outcome='unknown')",
            &[],
        )? as usize)
    }
}
