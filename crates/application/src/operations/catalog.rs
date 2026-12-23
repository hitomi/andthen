//! An operation's contract and handler enter and leave the directory together.
//! Only the workspace can convert a menu choice into a binding.
use super::*;
use crate::script::Runner;
use andthen_core::actions::script;
mod builtins;
#[cfg(test)]
mod tests;

pub type Arguments = HashMap<String, script::Argument>;

fn single_argument(arguments: &Arguments) -> Result<&str, Error> {
    if arguments.len() != 1 {
        return Err(Error::Invalid);
    }
    match arguments.values().next() {
        Some(script::Argument::Text(value)) => Ok(value),
        Some(script::Argument::Toggle(value)) => Ok(if *value { "true" } else { "false" }),
        None => Err(Error::Invalid),
    }
}

fn texts<'a>(items: &[Input<'a>]) -> Result<Vec<&'a str>, Error> {
    items.iter().map(Input::text).collect()
}

type ListTransform = fn(&[&str], &str, &Context<'_>) -> Result<Vec<Product>, Error>;

pub struct Context<'a> {
    pub(crate) pool: &'a Arc<media::transform::Pool>,
    pub(crate) generator: Option<&'a Arc<media::transform::Pool>>,
    pub(crate) cancellation: &'a Cancellation,
}
impl Context<'_> {
    pub fn cancelled(&self) -> bool {
        self.cancellation.cancelled()
    }
}

pub type Processor = fn(&[Input<'_>], &Arguments, &Context<'_>) -> Result<Vec<Product>, Error>;
type Handler =
    dyn Fn(&[Input<'_>], &Arguments, &Context<'_>) -> Result<Vec<Product>, Error> + Send + Sync;
pub(crate) type Start = fn(&std::rc::Rc<Tasks>, Admission) -> Result<(), Error>;
#[derive(Clone)]
pub(crate) enum Implementation {
    Native(Arc<Handler>),
    Script(Arc<str>),
    Save,
    Interactive(Start),
    Delivery(Delivery),
}
#[derive(Clone)]
pub struct Definition {
    pub(crate) operation: Operation,
    name: String,
    english: Option<&'static str>,
    pub(crate) implementation: Implementation,
    publication: access::Purpose,
}

impl Definition {
    pub(crate) fn ordinary(&self) -> bool {
        matches!(
            self.implementation,
            Implementation::Native(_) | Implementation::Script(_) | Implementation::Save
        )
    }

    fn native(
        operation: Operation,
        label: (&str, &'static str),
        handler: impl Fn(&[Input<'_>], &Arguments, &Context<'_>) -> Result<Vec<Product>, Error>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, Error> {
        if !matches!(operation.id(), OperationId::Native(_))
            || !operation.valid()
            || operation.purpose() != UsePurpose::Transform
            || label.0.trim().is_empty()
            || label.1.trim().is_empty()
            || !valid_shape(operation.shape())
            || !matches!(
                operation.outputs(),
                Outputs::Content(Kind::Text | Kind::Image, _) | Outputs::Ordered(_)
            )
        {
            return Err(Error::Invalid);
        }
        if let Outputs::Ordered(kinds) = operation.outputs()
            && (kinds.is_empty() || !kinds.iter().all(|k| matches!(k, Kind::Text | Kind::Image)))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            operation,
            name: label.0.to_owned(),
            english: Some(label.1),
            implementation: Implementation::Native(Arc::new(handler)),
            publication: access::Purpose::Derived,
        })
    }

    /// A stateless processor receives only the materials requested in its definition.
    pub fn processor(
        operation: Operation,
        label: (&str, &'static str),
        handler: Processor,
    ) -> Result<Self, Error> {
        Self::native(operation, label, handler)
    }

    pub fn transform(
        key: &'static str,
        revision: u64,
        label: (&str, &'static str),
        outputs: Quantity,
        handler: fn(&str, &Context<'_>) -> Result<Vec<Product>, Error>,
    ) -> Result<Self, Error> {
        let operation = Operation::text_transform(key, revision, outputs).ok_or(Error::Invalid)?;
        Self::native(operation, label, move |items, _, cx| {
            let [item] = items else {
                return Err(Error::Invalid);
            };
            handler(item.text()?, cx)
        })
    }

    /// A single text input and one validated field. The directory handles
    /// argument binding and the same material limits as other text operations.
    pub fn parameterized_text(
        key: &'static str,
        revision: u64,
        label: (&str, &'static str),
        outputs: Quantity,
        field: ActionParameter,
        handler: fn(&str, &str, &Context<'_>) -> Result<Vec<Product>, Error>,
    ) -> Result<Self, Error> {
        let operation = Operation::text_transform(key, revision, outputs)
            .ok_or(Error::Invalid)?
            .with_parameters(vec![field])
            .with_limit(media::transform::TEXT_LIMIT);
        Self::native(operation, label, move |items, args, cx| {
            let [item] = items else {
                return Err(Error::Invalid);
            };
            handler(item.text()?, single_argument(args)?, cx)
        })
    }

    /// Items are in the user's chosen order, including repeats.
    pub fn parameterized_text_list(
        key: &'static str,
        revision: u64,
        label: (&str, &'static str),
        inputs: Quantity,
        outputs: Quantity,
        field: ActionParameter,
        handler: ListTransform,
    ) -> Result<Self, Error> {
        let operation = Operation::new(
            OperationId::Native(key),
            revision,
            Shape::List(inputs, TEXT),
            Outputs::Content(Kind::Text, outputs),
            UsePurpose::Transform,
        )
        .with_parameters(vec![field])
        .with_limit(media::transform::TEXT_LIMIT);
        Self::native(operation, label, move |items, args, cx| {
            handler(&texts(items)?, single_argument(args)?, cx)
        })
    }

    pub fn ordered(
        key: &'static str,
        revision: u64,
        label: (&str, &'static str),
        inputs: &'static [(Role, Representation)],
        outputs: &'static [Kind],
        handler: fn(&[Input<'_>], &Context<'_>) -> Result<Vec<Product>, Error>,
    ) -> Result<Self, Error> {
        let operation = Operation::new(
            OperationId::Native(key),
            revision,
            Shape::Ordered(inputs),
            Outputs::Ordered(outputs),
            UsePurpose::Transform,
        );
        Self::native(operation, label, move |items, _, cx| handler(items, cx))
    }

    pub fn script(
        id: Uuid,
        name: String,
        revision: u64,
        code: String,
        fields: Vec<ActionParameter>,
        enabled: bool,
    ) -> Self {
        Self {
            operation: Operation::script(id, revision, fields).with_enabled(enabled),
            english: None,
            name,
            implementation: Implementation::Script(code.into()),
            publication: access::Purpose::Derived,
        }
    }
    pub fn template(
        id: Uuid,
        name: String,
        revision: u64,
        body: String,
        fields: Vec<ActionParameter>,
        enabled: bool,
    ) -> Self {
        Self {
            operation: Operation::template(id, revision, &body, fields, None).with_enabled(enabled),
            english: None,
            name,
            implementation: Implementation::Interactive(Tasks::start_ai),
            publication: access::Purpose::Ai,
        }
    }

    fn script_metadata(&self) -> Option<script::Script> {
        let (OperationId::Script(id), Implementation::Script(code)) =
            (self.operation.id(), &self.implementation)
        else {
            return None;
        };
        Some(script::Script {
            id,
            name: self.name.clone(),
            code_bytes: code.len(),
            blank: code
                .chars()
                .all(|ch| ch.is_whitespace() || ch == '\u{200b}'),
            parameters: self.operation.parameters().to_owned(),
        })
    }
}

fn valid_shape(shape: Shape) -> bool {
    let supported = |rep| rep == Representation::RenderedImage || TEXT.contains(&rep);
    let ordered = |ports: &[(Role, Representation)]| {
        ports.iter().any(|(role, _)| *role == Role::Primary)
            && ports.iter().all(|(_, r)| supported(*r))
    };
    match shape {
        Shape::List(_, reps) => reps.iter().copied().all(supported),
        Shape::Ordered(ports) => ordered(ports),
        Shape::Alternatives(variants) => variants.iter().all(|v| ordered(v)),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Trial {
    pub instance: Uuid,
    pub revision: Uuid,
    pub baseline: Option<u64>,
    pub intent: Uuid,
}
#[derive(Clone)]
pub struct Choice {
    pub offer: Offer,
    pub(crate) selection: Selection,
    pub(crate) definition: Arc<Definition>,
    trial: Option<Trial>,
    alternative: Option<usize>,
    ai_model: Option<Uuid>,
}
impl Choice {
    pub fn purpose(&self) -> UsePurpose {
        self.definition.operation.purpose()
    }

    pub fn can_configure(&self) -> bool {
        matches!(self.offer.status, Status::Ready | Status::Parameters(_))
    }
    pub fn needs_folder(&self) -> bool {
        matches!(
            self.definition.implementation,
            Implementation::Delivery(Delivery::Export)
        )
    }
    pub fn alternative(&self) -> Option<usize> {
        self.alternative
    }
    pub fn applies_to(&self, selection: &Selection) -> bool {
        self.selection.same_instance(selection) && selection.items().iter().all(Selected::current)
    }
    fn candidates(
        definition: &Arc<Definition>,
        selection: &Selection,
        caps: &Capabilities,
    ) -> Vec<Self> {
        let mut base = Self {
            offer: definition.operation.offer(selection, caps),
            selection: selection.clone(),
            definition: definition.clone(),
            trial: None,
            alternative: None,
            ai_model: caps.ai_model,
        };
        if base.offer.plans.len() <= 1 {
            return vec![base];
        }
        std::mem::take(&mut base.offer.plans)
            .into_iter()
            .enumerate()
            .map(|(index, plan)| {
                let mut choice = base.clone();
                choice.alternative = Some(index);
                choice.offer.plans.push(plan);
                choice
            })
            .collect()
    }
    pub fn uses(&self) -> Option<&[Use]> {
        self.offer.plans.first().map(|plan| plan.uses.as_slice())
    }
    pub fn label(&self, english: bool) -> &str {
        if english && let Some(label) = self.definition.english {
            return label;
        }
        &self.definition.name
    }
    pub fn parameters(&self) -> &[ActionParameter] {
        self.definition.operation.parameters()
    }
    pub(crate) fn trial(&self) -> Option<Trial> {
        self.trial
    }
}

/// One validated mapping and its concrete typed parameter values. The source
/// positions are kept intact alongside the projection used to record lineage.
pub struct Binding {
    definition: Arc<Definition>,
    materials: Selection,
    plan: Plan,
    arguments: Arguments,
}
impl Binding {
    /// The single material list follows the use slots, including repeated
    /// positions. Only the originating Choice retains the user's selection.
    pub fn selection(&self) -> &Selection {
        &self.materials
    }
    pub fn uses(&self) -> &[Use] {
        &self.plan.uses
    }
    pub fn slots(&self) -> impl ExactSizeIterator<Item = (&Use, &Selected)> {
        self.uses().iter().zip(self.materials.items())
    }
    pub(crate) fn authorized_slot(&self, index: usize) -> Result<&Selected, Error> {
        let item = self.materials.items().get(index).ok_or(Error::Invalid)?;
        if !item.valid() {
            return Err(Error::Stale);
        }
        Ok(item)
    }

    pub fn arguments(&self) -> &Arguments {
        &self.arguments
    }
    pub fn operation(&self) -> &Operation {
        &self.definition.operation
    }
    pub fn purpose(&self) -> access::Purpose {
        self.definition.publication
    }

    pub(crate) fn compute(
        &self,
        items: &[Input<'_>],
        runner: Option<&Runner>,
        context: &Context<'_>,
    ) -> Result<Vec<Product>, Error> {
        match &self.definition.implementation {
            Implementation::Native(handler) => handler(items, &self.arguments, context),
            Implementation::Script(code) => {
                let [item] = items else {
                    return Err(Error::Invalid);
                };
                let runner = runner.ok_or(Error::Invalid)?;
                let job = crate::script::Job {
                    code,
                    text: item.text()?,
                    arguments: &self.arguments,
                };
                let output = runner
                    .execute(job, context.cancellation)
                    .map_err(|e| Error::Script(e.message(runner.english)))?;
                Ok(vec![context.text(output)?])
            }
            Implementation::Save | Implementation::Interactive(_) | Implementation::Delivery(_) => {
                Err(Error::Invalid)
            }
        }
    }
}

impl Default for Tasks {
    fn default() -> Self {
        Self::with_directory(builtins::definitions())
    }
}

impl Tasks {
    pub(crate) fn attach(&self, live: Arc<Live>) {
        assert!(self.live.set(live).is_ok(), "workspace already attached");
    }
    pub fn register_transform(&self, definition: Definition) -> Result<(), Error> {
        self.check_open()?;
        if !matches!(definition.implementation, Implementation::Native(_)) {
            return Err(Error::Invalid);
        }
        let mut directory = self.directory.try_borrow_mut().map_err(|_| Error::Stale)?;
        if directory
            .iter()
            .any(|d| d.operation.id() == definition.operation.id())
        {
            return Err(Error::Duplicate);
        }
        directory.push(Arc::new(definition));
        Ok(())
    }
    pub fn replace_scripts(&self, scripts: Vec<Definition>) -> Result<(), Error> {
        self.replace_scripts_with(scripts, || Ok(()))
    }
    pub fn replace_scripts_with(
        &self,
        scripts: Vec<Definition>,
        save: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let checks = scripts
            .iter()
            .map(Definition::script_metadata)
            .collect::<Option<Vec<_>>>()
            .ok_or(Error::Invalid)?;
        if script::validate(&checks).is_some() {
            return Err(Error::Invalid);
        }
        self.install(scripts, true, save)
    }
    pub fn replace_templates_with(
        &self,
        entries: Vec<Definition>,
        save: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.install(entries, false, save)
    }

    fn install(
        &self,
        entries: Vec<Definition>,
        scripts: bool,
        save: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.check_open()?;
        let mut ids = HashSet::new();
        let mut catalog = self.directory.try_borrow_mut().map_err(|_| Error::Stale)?;
        let replaced = |entry: &Definition| {
            matches!(
                (entry.operation.id(), scripts),
                (OperationId::Script(_), true) | (OperationId::Template(_), false)
            )
        };
        let mut updated = catalog
            .iter()
            .filter(|d| !replaced(d))
            .cloned()
            .collect::<Vec<_>>();
        for entry in entries {
            let id = entry.operation.id();
            if !replaced(&entry)
                || !entry.operation.valid()
                || entry.name.trim().is_empty()
                || !ids.insert(id)
            {
                return Err(Error::Invalid);
            }
            let existing = catalog.iter().find(|d| {
                d.operation.id() == id && d.operation.revision() == entry.operation.revision()
            });
            if let Some(stored) = existing {
                if stored.name != entry.name
                    || stored.operation != entry.operation
                    || !matches!(
                        (&stored.implementation, &entry.implementation),
                        (
                            Implementation::Interactive(_),
                            Implementation::Interactive(_)
                        )
                    ) && !matches!((&stored.implementation,&entry.implementation),
                    (Implementation::Script(a),Implementation::Script(b)) if a==b)
                {
                    return Err(Error::Stale);
                }
                updated.push(stored.clone());
            } else {
                updated.push(Arc::new(entry));
            }
        }
        save()?;
        *catalog = updated;
        Ok(())
    }

    pub fn lookup(&self, id: OperationId) -> Option<u64> {
        self.check_open().ok()?;
        self.directory
            .try_borrow()
            .ok()?
            .iter()
            .find(|d| d.operation.id() == id && d.operation.enabled())
            .map(|d| d.operation.revision())
    }

    pub fn available(&self, selection: &Selection, caps: &Capabilities) -> Vec<Choice> {
        self.offers(selection, |_| *caps)
    }

    /// Direct commands skip the menu's evaluation of unrelated operations.
    pub(crate) fn choice_for(
        &self,
        id: OperationId,
        selection: &Selection,
        capabilities: impl FnOnce(&Operation) -> Capabilities,
    ) -> Option<Choice> {
        self.check_open().ok()?;
        if !self.content.owns(selection) {
            return None;
        }
        let directory = self.directory.try_borrow().ok()?;
        let definition = directory.iter().find(|d| d.operation.id() == id)?;
        let caps = self
            .writes
            .snapshot()
            .effective(&capabilities(&definition.operation));
        Choice::candidates(definition, selection, &caps)
            .into_iter()
            .next()
    }

    pub(crate) fn offers(
        &self,
        selection: &Selection,
        capabilities: impl Fn(&Operation) -> Capabilities,
    ) -> Vec<Choice> {
        if self.check_open().is_err() || !self.content.owns(selection) {
            return Vec::new();
        }
        let writes = self.writes.snapshot();
        let Ok(directory) = self.directory.try_borrow() else {
            return Vec::new();
        };
        directory
            .iter()
            .flat_map(|definition| {
                let caps = writes.effective(&capabilities(&definition.operation));
                Choice::candidates(definition, selection, &caps)
            })
            .collect()
    }

    pub fn preflight_each(
        &self,
        id: OperationId,
        selection: &Selection,
        caps: &Capabilities,
    ) -> Result<Vec<Offer>, Error> {
        self.check_open()?;
        if !self.content.owns(selection) {
            return Err(Error::Stale);
        }
        let caps = self.writes.snapshot().effective(caps);
        let directory = self.directory.try_borrow().map_err(|_| Error::Stale)?;
        let definition = directory
            .iter()
            .find(|d| d.operation.id() == id)
            .ok_or(Error::Missing)?;
        definition
            .operation
            .preflight_each(selection, &caps)
            .map_err(Error::Rejected)
    }

    pub(crate) fn trial(
        &self,
        trial: Trial,
        mut definition: Definition,
        selection: &Selection,
        caps: &Capabilities,
    ) -> Result<Choice, Error> {
        self.check_open()?;
        if trial.instance.is_nil()
            || trial.revision.is_nil()
            || trial.intent.is_nil()
            || !self.content.owns(selection)
            || !definition.operation.valid()
        {
            return Err(Error::Invalid);
        }
        if definition.name.trim().is_empty() {
            definition.name = "试运行".into();
            definition.english = Some("Trial");
        }
        definition.publication = access::Purpose::Trial;
        let metadata = definition.script_metadata().ok_or(Error::Invalid)?;
        if script::validate(&[metadata]).is_some() {
            return Err(Error::Invalid);
        }
        let directory = self.directory.try_borrow().map_err(|_| Error::Stale)?;
        if directory
            .iter()
            .find(|d| d.operation.id() == definition.operation.id())
            .map(|d| d.operation.revision())
            != trial.baseline
        {
            return Err(Error::Stale);
        }
        Ok(Choice {
            offer: definition.operation.offer(selection, caps),
            definition: Arc::new(definition),
            selection: selection.clone(),
            trial: Some(trial),
            alternative: None,
            ai_model: None,
        })
    }

    pub(crate) fn bind_choice(
        &self,
        choice: &Choice,
        selection: &Selection,
        values: &HashMap<String, String>,
        caps: &Capabilities,
    ) -> Result<Binding, Error> {
        self.check_open()?;
        if !self.content.owns(selection) || !choice.selection.same_instance(selection) {
            return Err(Error::Stale);
        }
        let definition = &choice.definition;
        let op = &definition.operation;
        if op.id() != choice.offer.id || op.revision() != choice.offer.revision {
            return Err(Error::Stale);
        }
        let directory = self.directory.try_borrow().map_err(|_| Error::Stale)?;
        let installed = directory.iter().find(|d| d.operation.id() == op.id());
        if let Some(trial) = choice.trial {
            if installed.map(|d| d.operation.revision()) != trial.baseline {
                return Err(Error::Stale);
            }
        } else if !installed.is_some_and(|d| Arc::ptr_eq(d, definition)) {
            return Err(Error::Stale);
        }
        let caps = self.writes.snapshot().effective(caps);
        if op.purpose() == UsePurpose::Ai && choice.ai_model != caps.ai_model {
            return Err(Error::Stale);
        }
        let plans = op
            .plans_with_arguments(selection, &caps, values)
            .map_err(Error::Rejected)?;
        let plan =
            if op.template_body().is_some() && choice.alternative.is_none() && plans.len() == 1 {
                // Explicit arguments can change the used fields even when the
                // default branch had no executable plan.
                plans.into_iter().next().ok_or(Error::Stale)?
            } else {
                // The display index may have moved. Compare the exact meaning.
                plans
                    .into_iter()
                    .find(|plan| Some(plan) == choice.offer.plans.first())
                    .ok_or(Error::Stale)?
            };
        Self::project_binding(definition, selection, values, plan)
    }

    /// The draft already chose its template branch before filtering the
    /// source list. Re-evaluating against only that list can flip a condition.
    pub(crate) fn bind_template(
        &self,
        id: Uuid,
        selection: &Selection,
        values: &HashMap<String, String>,
        caps: &Capabilities,
        usage: &andthen_core::intelligence::TemplateUsage,
    ) -> Result<Binding, Error> {
        self.check_open()?;
        if !self.content.owns(selection) {
            return Err(Error::Stale);
        }
        let directory = self.directory.try_borrow().map_err(|_| Error::Stale)?;
        let definition = directory
            .iter()
            .find(|d| d.operation.id() == OperationId::Template(id))
            .ok_or(Error::Missing)?;
        let caps = self.writes.snapshot().effective(caps);
        let plan = definition
            .operation
            .draft_plan(selection, &caps, usage)
            .map_err(Error::Rejected)?;
        Self::project_binding(definition, selection, values, plan)
    }

    fn project_binding(
        definition: &Arc<Definition>,
        selection: &Selection,
        values: &HashMap<String, String>,
        plan: Plan,
    ) -> Result<Binding, Error> {
        let op = &definition.operation;
        let arguments = op.arguments(values).map_err(Error::Rejected)?;
        // Never collapse by input position. The same image can supply
        // pixels and protected OCR text with independent material checks.
        let projected = plan
            .uses
            .iter()
            .map(|slot| {
                let source = selection.items().get(slot.position).ok_or(Error::Invalid)?;
                if slot.purpose != op.purpose()
                    || slot.representation == Representation::OriginalImage
                    || !source.supports(slot.representation)
                    || source
                        .role_restriction()
                        .is_some_and(|role| role != slot.role)
                    || (slot.representation == Representation::OcrText
                        && (slot.ocr_revision.is_none()
                            || slot.ocr_revision != source.ocr_revision()))
                {
                    return Err(Error::Denied);
                }
                Ok(source
                    .clone()
                    .restrict(slot.representation)?
                    .with_role(slot.role))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let sources = plan
            .uses
            .iter()
            .map(|slot| selection.source_position(slot.position))
            .collect();
        Ok(Binding {
            definition: definition.clone(),
            materials: Selection::bound(projected, sources)?,
            plan,
            arguments,
        })
    }
}
