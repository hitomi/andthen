//! Private, linear work issued by the workspace after admission.
use super::*;
use crate::script::Runner;
use access::Access;
use processors::Produced;
use publish::Save;

pub(crate) enum Work {
    Compute(Box<Binding>),
    Save(Arc<Save>),
}
#[must_use]
pub(crate) struct Run {
    pub(crate) scope: Uuid,
    pub(crate) intent: Uuid,
    pub(crate) id: ExecutionId,
    pub(crate) attempt: u64,
    pub(crate) live: Arc<Live>,
    pub(crate) writes: WriteSnapshot,
    pub(crate) cancel: Arc<Cancellation>,
    pub(crate) work: Work,
    pub(crate) frame_seconds: Option<f64>,
    pub(crate) verified: std::sync::OnceLock<()>,
    pub(crate) content: content::Content,
    pub(crate) publication: publish::Slot,
    pub(crate) guard: runtime::Guard,
}

#[must_use]
pub(crate) struct Completion {
    pub(crate) scope: Uuid,
    pub(crate) id: ExecutionId,
    pub(crate) attempt: u64,
    pub(crate) state: State,
    pub(crate) guard: runtime::Guard,
}

/// Only a registered job that passed its live check can lend a slot.
pub(crate) struct Verified<'a>(&'a Binding);
impl std::ops::Deref for Verified<'_> {
    type Target = Binding;
    fn deref(&self) -> &Binding {
        self.0
    }
}
impl Run {
    pub(crate) fn verify(&self) -> Result<Verified<'_>, Error> {
        let Work::Compute(binding) = &self.work else {
            return Err(Error::Invalid);
        };
        if self.cancel.cancelled() {
            return Err(Error::Stale);
        }
        if !binding
            .operation()
            .purpose()
            .permitted(|p| binding.selection().allows(p))
        {
            return Err(Error::Denied);
        }
        if self.verified.get().is_none() {
            self.content.check(&self.live, binding.selection())?;
            let _ = self.verified.set(());
        }
        Ok(Verified(binding))
    }
    pub fn id(&self) -> ExecutionId {
        self.id
    }
    pub fn selection(&self) -> &Selection {
        match &self.work {
            Work::Compute(binding) => binding.selection(),
            Work::Save(save) => save.inputs(),
        }
    }
    pub fn execute(self, runner: &Runner) -> Completion {
        self.evaluate(Some(runner), None)
    }
    pub fn execute_builtin(self) -> Completion {
        self.evaluate(None, None)
    }
    pub(crate) fn settle(mut self, state: State) -> Completion {
        self.guard.preserve(&state);
        Completion {
            scope: self.scope,
            id: self.id,
            attempt: self.attempt,
            state,
            guard: self.guard,
        }
    }

    pub(crate) fn evaluate(
        self,
        runner: Option<&Runner>,
        provided: Option<Vec<Produced>>,
    ) -> Completion {
        let Work::Compute(binding) = &self.work else {
            let Work::Save(save) = &self.work else {
                unreachable!()
            };
            return save.clone().write(self);
        };
        if self.cancel.cancelled() {
            return self.settle(State::Cancelled);
        }
        let selection = binding.selection();
        let Ok(grant) = Access::publish(selection, binding.purpose()) else {
            return self.settle(State::Failed(Error::Denied));
        };
        if grant.retention() == Retention::Library && !self.writes.valid() {
            return self.settle(State::Failed(Error::Denied));
        }
        let result = (|| {
            let verified = self.verify()?;
            let values = match provided {
                Some(values) => values,
                None if matches!(
                    binding.purpose(),
                    access::Purpose::SaveNote | access::Purpose::SaveSelected
                ) =>
                {
                    Save::selected(&self, &verified)?
                }
                None => {
                    processors::execute(&verified, &self.content, &self.live, runner, &self.cancel)?
                }
            };
            self.content.frozen(&self.live, selection)?;
            if !binding
                .operation()
                .purpose()
                .permitted(|p| selection.allows(p))
                || (grant.retention() == Retention::Library
                    && !selection.allows(andthen_core::content::Permission::Save))
            {
                return Err(Error::Denied);
            }
            if values.len() > 4096 {
                return Err(Error::OutputLimit(4096));
            }
            let mut budget = processors::Budget::default();
            for product in &values {
                match product {
                    Produced::Image { pixels, seal, .. } => {
                        budget.image(pixels.len())?;
                        if let Some(seal) = seal {
                            budget.image(seal.len())?;
                        }
                    }
                    Produced::Text(s) => budget.text(s.len())?,
                    _ => (),
                }
            }
            if !binding
                .operation()
                .accepts_content(selection, values.iter().map(Produced::kind))
            {
                return Err(Error::Invalid);
            }
            if values.is_empty() {
                return Ok(None);
            }
            Save::freeze(&self, binding, grant, values)
                .map(Arc::new)
                .map(Some)
        })();
        if self.cancel.cancelled() {
            return self.settle(State::Cancelled);
        }
        let save = match result {
            Ok(Some(save)) => save,
            Ok(None) => return self.settle(State::Complete(Results::default())),
            Err(e) => return self.settle(State::Failed(e)),
        };
        if !self.publication.accept(save.clone(), &self.cancel) {
            return self.settle(State::Cancelled);
        }
        if save.transient() {
            return self.settle(State::Complete(save.ready.clone()));
        }
        self.guard.frozen();
        save.write(self)
    }
}
/// Only raw output or a sealed receipt may settle this authorization.
/// A consumer cannot declare a fabricated durable selection successful.
#[must_use]
pub(crate) struct Admission(pub(crate) Run);
impl Admission {
    pub fn id(&self) -> ExecutionId {
        self.0.id
    }
    pub fn cancelled(&self) -> bool {
        self.0.cancel.cancelled()
    }
    pub fn selection(&self) -> &Selection {
        self.0.selection()
    }
    pub(crate) fn binding(&self) -> &Binding {
        let Work::Compute(binding) = &self.0.work else {
            unreachable!("only initial attempts are interactive")
        };
        binding
    }
    pub fn operation(&self) -> &Operation {
        self.binding().operation()
    }
    pub(crate) fn parameter(&self, key: &str) -> Result<&str, Error> {
        match self.binding().arguments().get(key) {
            Some(andthen_core::actions::script::Argument::Text(value)) => Ok(value),
            _ => Err(Error::Invalid),
        }
    }
    pub fn fail(self, error: Error) -> Completion {
        self.0.settle(State::Failed(error))
    }
    pub fn publish_texts(self, texts: Vec<Arc<str>>) -> Completion {
        self.0
            .evaluate(None, Some(texts.into_iter().map(Produced::Text).collect()))
    }
    pub(crate) fn publish_image(self, encoded: media::transform::Encoded) -> Completion {
        let image = ContentRef::session(Uuid::new_v4())
            .and_then(|r| Revision::session_image(r, Origin::Operation, encoded.png, None));
        match image {
            Ok(revision) => self.finish_image(Selection::one(revision)),
            Err(_) => self.fail(Error::Invalid),
        }
    }
    pub(crate) fn finish_image(self, image: Selection) -> Completion {
        let state = if !self
            .operation()
            .accepts_content(self.selection(), std::iter::once(Kind::Image))
            || !image.single().is_some_and(|s| s.kind() == Kind::Image)
        {
            State::Failed(Error::Invalid)
        } else if self.cancelled() && image.retention() == Retention::Session {
            State::Cancelled
        } else {
            match if self.0.content.owns(&image) {
                Ok(image)
            } else {
                self.0.content.accept(image)
            } {
                Ok(s) => State::Complete(s.into()),
                Err(_) => State::Failed(Error::Retired),
            }
        };
        self.0.settle(state)
    }
}
