//! Recoverable image results retain their approved source links in the
//! catalog, separate from the media intent and its portable pixel bytes.
use super::*;
use crate::documents::ImageRecord;
use andthen_core::content::access::{Access, Purpose};

#[derive(Clone)]
pub struct Derivation {
    pub key: Uuid,
    pub execution: Uuid,
    pub operation: String,
    pub definition: u64,
    pub inputs: Selection,
}

impl Derivation {
    fn plan(&self, time: f64) -> Result<Publication<'_>> {
        if self.inputs.retention() != Retention::Library {
            return Err(INVALID_ARGUMENT);
        }
        let plan = Publication {
            key: self.key,
            execution: self.execution,
            operation: &self.operation,
            definition: self.definition,
            frame_seconds: None,
            grant: Access::publish(&self.inputs, Purpose::Derived).map_err(|_| INVALID_ARGUMENT)?,
            outputs: &[],
            time,
        };
        plan.validate()?;
        Ok(plan)
    }
}

impl Catalog<'_> {
    fn begin_image(&self, record: &ImageRecord) -> Result<Option<String>> {
        let Some(derivation) = &record.derivation else {
            return Ok(None);
        };
        if record.kind != "capture" {
            return Err(INVALID_ARGUMENT);
        }
        let plan = derivation.plan(record.created)?;
        self.start_execution(&plan, &plan.fingerprint()?)?;
        Ok(Some(key(plan.execution)))
    }

    pub(crate) fn stage_derivation(&self, record: &ImageRecord) -> Result<()> {
        if let Some(execution) = self.begin_image(record)? {
            self.0.run(
                c"INSERT INTO pending_derivations(item,execution,version,digest) VALUES(?,?,?,?)",
                &[
                    Text(&record.id),
                    Text(&execution),
                    Integer(record.version),
                    Text(&record.digest),
                ],
            )?;
            if self.0.changes() != 1 {
                return Err(VOLUME_STALE);
            }
        }
        Ok(())
    }

    pub fn verify_derivation(&self, id: &str, expected: Option<&Derivation>) -> Result<()> {
        let mut found = false;
        self.0.query(
            c"SELECT x.id,x.publication,x.created,x.receipt FROM pending_derivations p
            JOIN executions x ON x.id=p.execution WHERE p.item=?",
            &[Text(id)],
            |row| {
                let plan = expected.ok_or(VOLUME_STALE)?.plan(row.real(2))?;
                if row.bytes(0)? != key(plan.execution).as_bytes()
                    || row.bytes(1)? != key(plan.key).as_bytes()
                    || row.bytes(3)? != plan.fingerprint()?
                {
                    return Err(VOLUME_STALE);
                }
                for (_, input) in plan.persistent_inputs() {
                    self.validate_frozen_input(input)?
                }
                found = true;
                Ok(())
            },
        )?;
        if found != expected.is_some() {
            return Err(VOLUME_STALE);
        }
        Ok(())
    }

    pub(crate) fn render_execution(
        &self,
        record: &ImageRecord,
        staged: bool,
    ) -> Result<Option<String>> {
        if !staged {
            return self.begin_image(record);
        }
        if record.derivation.is_some() {
            self.verify_derivation(&record.id, record.derivation.as_ref())?;
        }
        let mut execution = None;
        self.0.query(
            c"SELECT execution,version,digest FROM pending_derivations WHERE item=?",
            &[Text(&record.id)],
            |row| {
                if record.kind != "capture"
                    || record.version != row.integer(1)
                    || row.bytes(2)? != record.digest.as_bytes()
                {
                    return Err(VOLUME_STALE);
                }
                execution = Some(string(row, 0)?);
                Ok(())
            },
        )?;
        Ok(execution)
    }
}
