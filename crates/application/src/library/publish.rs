//! Immutable batches survive scheduler rejection, cancellation of a write
//! attempt and loss of its receipt. Only Publish can retry storage.
use crate::{
    content::{self, media, *},
    operations::{
        execution::{self, Completion, Run},
        processors, *,
    },
    script::Cancellation,
    workspace::tasks::*,
};
use andthen_storage::live::Live;
use std::sync::Arc;
use uuid::Uuid;

use access::{Grant, Purpose};
use andthen_storage::content::{CommitFact, Output, Publication};
use processors::Produced;
use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Default)]
pub(crate) struct Slot(Arc<Mutex<Option<Arc<Save>>>>);
impl Slot {
    pub fn current(&self) -> Option<Arc<Save>> {
        self.0.lock().unwrap().clone()
    }
    pub fn accept(&self, save: Arc<Save>, cancel: &Cancellation) -> bool {
        let mut slot = self.0.lock().unwrap();
        if slot.is_some() || cancel.cancelled() {
            return false;
        }
        *slot = Some(save);
        true
    }
    pub fn cancel_before_freeze(&self, cancel: &Cancellation) {
        // The latch serializes cancellation with handoff. Once Publish
        // accepts the batch it only checks its own write authority.
        let _lock = self.0.lock().unwrap();
        cancel.cancel();
    }
    pub fn release(&self) {
        self.0.lock().unwrap().take();
    }
}

pub(crate) struct Save {
    pub key: Uuid,
    scope: Uuid,
    execution: Uuid,
    operation: String,
    definition: u64,
    outputs: Vec<(Uuid, Produced)>,
    grant: Grant,
    pub ready: Results,
    time: f64,
    frame_seconds: Option<f64>,
}

#[cfg(feature = "operation-probe")]
impl crate::workspace::tasks::Tasks {
    /// Fail just the note sink in the isolated GPUI probe. Other writes,
    /// including AI registration, continue to use the real library.
    pub fn fail_note_writes(&self, fail: bool) {
        self.content
            .fail_notes
            .store(fail, std::sync::atomic::Ordering::Release);
    }
}

impl Save {
    pub(crate) fn inputs(&self) -> &Selection {
        self.grant.inputs()
    }

    /// A new target derives its exact payload from the authorized positions.
    /// No user function or Worker receives a second copy of the selection.
    pub(crate) fn selected(
        run: &Run,
        binding: &execution::Verified<'_>,
    ) -> Result<Vec<Produced>, Error> {
        let mut budget = processors::Budget::default();
        let mut values = Vec::with_capacity(binding.uses().len());
        for index in 0..binding.uses().len() {
            if run.cancel.cancelled() {
                return Err(Error::Stale);
            }
            let item = binding.authorized_slot(index)?;
            let value = match item.kind() {
                Kind::Text => {
                    let text = item.text().ok_or(Error::Invalid)?;
                    budget.text(text.len())?;
                    Produced::Text(text.into())
                }
                Kind::Image => {
                    let frame = media::rendered(&run.live, item)?;
                    budget.image(frame.pixels.len())?;
                    let seal = media::checked_seal(&frame.pixels, frame.markup.as_deref())?;
                    Produced::Image {
                        input: crate::operations::processors::PixelSource::Reuse(index),
                        pixels: frame.pixels,
                        seal,
                    }
                }
                Kind::Files => Produced::Files {
                    files: item.files().ok_or(Error::Missing)?.into(),
                },
                Kind::Video => Produced::Video {
                    file: item
                        .files()
                        .and_then(|f| f.first())
                        .ok_or(Error::Missing)?
                        .clone(),
                },
            };
            values.push(value);
        }
        Ok(values)
    }

    pub fn freeze(
        run: &Run,
        binding: &Binding,
        grant: Grant,
        values: Vec<Produced>,
    ) -> Result<Self, Error> {
        let key = Uuid::new_v4();
        let ready = run.content.pending(key, Produced::previews(&values)?)?;
        let outputs = values
            .into_iter()
            .map(|value| (Uuid::new_v4(), value))
            .collect::<Vec<_>>();
        Ok(Self {
            key,
            scope: run.scope,
            execution: run.id.uuid(),
            operation: binding.operation().id().key(),
            definition: binding.operation().revision(),
            outputs,
            grant,
            ready,
            frame_seconds: run.frame_seconds,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64(),
        })
    }
    /// A fresh commit names the exact values we just submitted. Replays and
    /// recovery still read storage because the records may have changed since.
    fn published(
        &self,
        run: &Run,
        receipt: &andthen_storage::content::Receipt,
    ) -> Result<Results, Error> {
        if receipt.replayed() {
            return run.content.stored(&run.live, receipt.outputs());
        }
        if receipt.key() != self.key || receipt.outputs().len() != self.outputs.len() {
            return Err(Error::Invalid);
        }
        let items = receipt
            .outputs()
            .iter()
            .zip(&self.outputs)
            .enumerate()
            .map(|(i, (&r, (id, value)))| {
                if *id != r.id() || r.version() != Some(1) {
                    return Err(Error::Invalid);
                }
                let origin = Origin::Operation;
                let revision = match value {
                    Produced::Text(text) if self.grant.purpose() == Purpose::SaveNote => {
                        Revision::note(r, origin, text.clone(), r)
                    }
                    Produced::Text(text) => {
                        Revision::text(r, origin, Retention::Library, text.clone())
                    }
                    Produced::Image { .. } => {
                        let mut asset = self
                            .ready
                            .items()
                            .get(i)
                            .and_then(Selected::asset)
                            .ok_or(Error::Invalid)?
                            .clone();
                        asset.bytes = None;
                        Revision::image(r, origin, Retention::Library, asset)
                    }
                    Produced::Files { files } => {
                        Revision::files(r, origin, Retention::Library, files.to_vec())?
                    }
                    Produced::Video { file } => {
                        Revision::video(r, origin, Retention::Library, file.clone())
                    }
                };
                run.content.certified_item(revision.select())
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Selection::new(items)?.into())
    }
    fn outputs(&self) -> Result<Vec<Output<'_>>, Error> {
        self.outputs
            .iter()
            .map(|(id, value)| {
                let id = *id;
                Ok(match value {
                    Produced::Text(text) if self.grant.purpose() == Purpose::SaveNote => {
                        Output::Note { id, text }
                    }
                    Produced::Text(text) => Output::Text { id, text },
                    Produced::Image {
                        input: crate::operations::processors::PixelSource::Reuse(input),
                        seal,
                        ..
                    } if self
                        .grant
                        .inputs()
                        .items()
                        .get(*input)
                        .is_some_and(|s| s.reference().version().is_some()) =>
                    {
                        Output::Image {
                            id,
                            input: *input,
                            seal: seal.as_deref(),
                        }
                    }
                    Produced::Image {
                        input,
                        pixels,
                        seal,
                    } => {
                        let source = match input {
                            processors::PixelSource::Transform(source) => Some(*source),
                            _ => None,
                        };
                        Output::Rendered {
                            id,
                            input: source,
                            bytes: pixels,
                            seal: seal.as_deref().or_else(|| source.map(|_| &[][..])),
                        }
                    }
                    Produced::Files { files, .. } => Output::Files { id, files },
                    Produced::Video { file, .. } => Output::Video { id, file },
                })
            })
            .collect()
    }
    fn committed(&self, result: Result<Results, Error>) -> State {
        match result {
            Ok(results) => State::Complete(results),
            Err(error) => State::CommittedUnavailable(Committed::batch(
                self.scope,
                self.key,
                self.ready.clone(),
                error,
            )),
        }
    }
    pub fn resolve(&self, live: &Live, content: &content::Content) -> Result<Option<State>, Error> {
        match live.commit_fact(self.key)? {
            CommitFact::Uncommitted => Ok(None),
            CommitFact::Retired => Ok(Some(State::Complete(self.ready.clone()))),
            CommitFact::Committed => {
                // A confirmed commit permanently terminates the write, even
                // if a volume or an individual output is no longer readable.
                let result = live
                    .receipt(self.key)
                    .map_err(Error::Storage)
                    .and_then(|receipt| receipt.ok_or(Error::Deleted))
                    .and_then(|receipt| content.stored(live, receipt.outputs()));
                Ok(Some(self.committed(result)))
            }
        }
    }
    fn persist(&self, run: &Run) -> Result<State, Error> {
        if run.attempt > 1
            && let Some(s) = self.resolve(&run.live, &run.content)?
        {
            return Ok(s);
        }
        let authorized = || run.writes.valid() && self.inputs().valid();
        if !authorized() {
            return Err(Error::Denied);
        }
        let outputs = self.outputs()?;
        let publication = Publication {
            key: self.key,
            execution: self.execution,
            operation: &self.operation,
            definition: self.definition,
            grant: self.grant.clone(),
            outputs: &outputs,
            time: self.time,
            frame_seconds: self.frame_seconds,
        };
        #[cfg(any(test, feature = "operation-probe"))]
        if self.grant.purpose() == Purpose::SaveNote
            && run
                .content
                .fail_notes
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(Error::Storage(-13));
        }
        // Initial publication already validates inputs and reserves its key
        // in the transaction. Only a retry can replace an expired grant.
        if run.attempt > 1 {
            run.content.frozen(&run.live, self.inputs())?;
            run.live
                .authorize_batch(&publication, true, || run.writes.valid())?;
        }
        let receipt = run
            .live
            .publish_content(&publication, || !run.writes.valid());
        match receipt {
            Ok(receipt) => Ok(self.committed(self.published(run, &receipt))),
            Err(_) if !authorized() => Err(Error::Denied),
            Err(code) => Err(Error::Storage(code)),
        }
    }
    pub fn write(self: Arc<Self>, run: Run) -> Completion {
        match self.persist(&run) {
            Ok(state) => run.settle(state),
            Err(error) => {
                let state = self
                    .resolve(&run.live, &run.content)
                    .ok()
                    .flatten()
                    .unwrap_or(State::PendingSave(error));
                run.settle(state)
            }
        }
    }
}
