//! Discovery and submission run the same pure matcher. A plan never has
//! authority to read a device, load an asset or change a selected range.
use super::*;
use crate::{
    ParameterIssue,
    content::{Availability, Retention, Selected, Selection},
    intelligence,
};
use Status::{Forbidden, Unavailable};
use std::collections::HashMap;

impl Operation {
    pub fn offer(&self, selection: &Selection, caps: &Capabilities) -> Offer {
        let (status, plans) = match self.plans(selection, caps) {
            Ok(plans) if self.parameters.is_empty() => (Status::Ready, plans),
            Ok(plans) => (
                Status::Parameters(self.parameters.iter().map(|f| f.key.clone()).collect()),
                plans,
            ),
            Err(status) if self.can_change_branch(selection, caps, &status) => (
                Status::Parameters(self.parameters.iter().map(|f| f.key.clone()).collect()),
                Vec::new(),
            ),
            Err(status) => (status, Vec::new()),
        };
        Offer {
            id: self.id,
            revision: self.revision,
            status,
            plans,
        }
    }

    pub fn preflight(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        values: &HashMap<String, String>,
    ) -> Status {
        match self
            .plans_with_arguments(selection, caps, values)
            .and_then(|_| self.arguments(values))
        {
            Ok(_) => Status::Ready,
            Err(status) => status,
        }
    }

    pub fn arguments(
        &self,
        values: &HashMap<String, String>,
    ) -> Result<HashMap<String, actions::script::Argument>, Status> {
        actions::script::arguments(&self.parameters, values).map_err(|issue| match issue {
            ParameterIssue::Required(i) => Status::Parameters(vec![self.parameters[i].key.clone()]),
            _ => Forbidden(Reason::InvalidParameters),
        })
    }

    /// The caller must validate the entire selection before preflighting.
    /// Each item still refers to its position in that original selection.
    pub fn preflight_each(
        &self,
        selection: &Selection,
        caps: &Capabilities,
    ) -> Result<Vec<Offer>, Status> {
        if !selection.allows(self.purpose.permission())
            || (self.purpose == UsePurpose::Ai && !selection.allows(Permission::Save))
        {
            return Err(Forbidden(Reason::Stale));
        }
        Ok(selection
            .items()
            .iter()
            .enumerate()
            .map(|(position, item)| {
                let mut offer = self.offer(&Selection::from(item.clone()), caps);
                for slot in offer.plans.iter_mut().flat_map(|plan| &mut plan.uses) {
                    slot.position = position;
                }
                offer
            })
            .collect())
    }

    pub fn plans(&self, selection: &Selection, caps: &Capabilities) -> Result<Vec<Plan>, Status> {
        self.plans_with_arguments(selection, caps, &HashMap::new())
    }

    pub fn plans_with_arguments(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        values: &HashMap<String, String>,
    ) -> Result<Vec<Plan>, Status> {
        self.match_plans(selection, caps, values, None)
    }

    /// A chat draft may contain typed text or inline attachments with no
    /// library identity. Only revalidate the sources in its chosen branch.
    pub fn draft_plan(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        usage: &intelligence::TemplateUsage,
    ) -> Result<Plan, Status> {
        if self.template.is_none() {
            return Err(Forbidden(Reason::InvalidDefinition));
        }
        self.match_plans(selection, caps, &HashMap::new(), Some(usage))?
            .pop()
            .ok_or(Forbidden(Reason::TemplateInput))
    }

    fn match_plans(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        values: &HashMap<String, String>,
        draft: Option<&intelligence::TemplateUsage>,
    ) -> Result<Vec<Plan>, Status> {
        if !self.enabled {
            return Err(Forbidden(Reason::Disabled));
        }
        if !self.valid() {
            return Err(Forbidden(Reason::InvalidDefinition));
        }
        if !selection.allows(self.purpose.permission())
            || (self.purpose == UsePurpose::Ai && !selection.allows(Permission::Save))
        {
            return Err(Forbidden(Reason::Stale));
        }
        let items = selection.items();
        let plans = match self.shape {
            Shape::List(count, representations) => {
                if !count.accepts(items.len()) {
                    return Err(Forbidden(Reason::Quantity));
                }
                let plan = if self.purpose == UsePurpose::Ai {
                    let plan = self.ai_plan(selection, caps, values, draft)?;
                    if plan
                        .uses
                        .iter()
                        .any(|slot| !representations.contains(&slot.representation))
                    {
                        return Err(Forbidden(Reason::Representation));
                    }
                    plan
                } else {
                    let mut uses = Vec::with_capacity(items.len());
                    for (position, selected) in items.iter().enumerate() {
                        let rep = representations
                            .iter()
                            .copied()
                            // Ordinary text actions only read OCR after the user
                            // selects the text field. Image requests stay images.
                            .find(|&rep| {
                                selected.supports(rep)
                                    && !(caps.plain_text_only
                                        && rep == Rep::RichText
                                        && matches!(
                                            self.purpose,
                                            UsePurpose::Deliver(Delivery::Copy | Delivery::Paste)
                                        ))
                                    && (rep != Rep::OcrText || selected.restriction() == Some(rep))
                            })
                            .ok_or(Forbidden(Reason::Representation))?;
                        uses.push(self.slot(selected, position, Role::Primary, rep)?);
                    }
                    Plan { uses }
                };
                vec![plan]
            }
            Shape::Ordered(signature) => vec![self.ordered(items, signature)?],
            Shape::Alternatives(variants) => {
                let mut plans = Vec::new();
                let mut failure = Forbidden(Reason::Representation);
                for signature in variants {
                    match self.ordered(items, signature) {
                        Ok(plan) if !plans.contains(&plan) => plans.push(plan),
                        Ok(_) => (),
                        Err(status) => failure = status,
                    }
                }
                if plans.is_empty() {
                    return Err(failure);
                }
                plans
            }
        };
        self.check_capabilities(selection, caps)?;
        let produces_images = match self.outputs {
            Outputs::Content(Kind::Image, _) => true,
            Outputs::Ordered(kinds) => kinds.contains(&Kind::Image),
            _ => false,
        };
        if self.purpose == UsePurpose::Transform
            && produces_images
            && plans.iter().any(|p| {
                !p.uses
                    .iter()
                    .any(|u| u.representation == Rep::RenderedImage)
                    && !p.uses.iter().all(|u| TEXT.contains(&u.representation))
            })
        {
            return Err(Forbidden(Reason::Representation));
        }
        Ok(plans)
    }

    fn ordered(&self, items: &[Selected], signature: &[(Role, Rep)]) -> Result<Plan, Status> {
        if items.len() != signature.len() {
            return Err(Forbidden(Reason::Quantity));
        }
        let uses = items
            .iter()
            .zip(signature)
            .enumerate()
            .map(|(position, (item, &(role, rep)))| self.slot(item, position, role, rep))
            .collect::<Result<_, _>>()?;
        Ok(Plan { uses })
    }

    pub(crate) fn slot(
        &self,
        item: &Selected,
        position: usize,
        role: Role,
        representation: Rep,
    ) -> Result<Use, Status> {
        if item
            .role_restriction()
            .is_some_and(|required| required != role)
        {
            return Err(Forbidden(Reason::Role));
        }
        if !item.supports(representation)
            || (representation == Rep::OcrText
                && self.purpose != UsePurpose::Ai
                && item.restriction() != Some(Rep::OcrText))
        {
            return Err(Forbidden(Reason::Representation));
        }
        let ocr_revision = if representation == Rep::OcrText {
            Some(item.ocr_revision().ok_or(Unavailable(Reason::Ocr))?)
        } else {
            // A path explicitly selected as text is usable without opening
            // the referenced file. A verified OCR field needs no pixels.
            if representation != Rep::FilePaths {
                match item.availability() {
                    Availability::Ready => (),
                    Availability::Offline => return Err(Unavailable(Reason::Offline)),
                    Availability::Missing => return Err(Unavailable(Reason::Missing)),
                    Availability::Replaced => return Err(Forbidden(Reason::Replaced)),
                    Availability::Unreadable => return Err(Unavailable(Reason::Unreadable)),
                }
            }
            None
        };
        Ok(Use {
            position,
            role,
            representation,
            purpose: self.purpose,
            ocr_revision,
        })
    }

    fn check_capabilities(&self, selection: &Selection, caps: &Capabilities) -> Result<(), Status> {
        if let Some(limit) = self.byte_limit {
            let mut used = 0usize;
            for item in selection.items() {
                let bytes = item
                    .text()
                    .map(str::len)
                    .or_else(|| item.byte_len())
                    .ok_or(Unavailable(Reason::UnknownSize))?;
                used = used
                    .checked_add(bytes)
                    .filter(|&n| n <= limit)
                    .ok_or(Forbidden(Reason::TooLarge))?;
            }
        }
        match self.purpose {
            UsePurpose::Recognition
                if selection
                    .items()
                    .iter()
                    .any(|item| !item.recognition_allowed()) =>
            {
                return Err(Forbidden(Reason::Ocr));
            }
            UsePurpose::Ai | UsePurpose::Script if caps.automatic => {
                return Err(Forbidden(Reason::ExplicitInvocation));
            }
            UsePurpose::Script if !caps.scripts => return Err(Forbidden(Reason::Scripts)),
            UsePurpose::Ai if !caps.ai => return Err(Forbidden(Reason::Ai)),
            UsePurpose::Ai | UsePurpose::Save if !caps.library => {
                return Err(Unavailable(Reason::Library));
            }
            UsePurpose::Script | UsePurpose::Transform
                if !caps.library && selection.retention() == Retention::Library =>
            {
                return Err(Unavailable(Reason::Library));
            }
            UsePurpose::Deliver(Delivery::Copy) if !caps.clipboard_write => {
                return Err(Forbidden(Reason::ClipboardWrite));
            }
            UsePurpose::Deliver(Delivery::Paste) if !caps.paste_target => {
                return Err(Unavailable(Reason::PasteTarget));
            }
            UsePurpose::Deliver(Delivery::Pin) if !caps.pin => {
                return Err(Unavailable(Reason::Pin));
            }
            UsePurpose::Deliver(Delivery::Export) if !caps.export_target => {
                return Err(Unavailable(Reason::ExportTarget));
            }
            _ => (),
        }
        for requirement in self.requirements {
            use Requirement::*;
            match requirement {
                WritableNote if selection.items().iter().any(|i| i.range().is_some()) => {
                    return Err(Forbidden(Reason::Fragment));
                }
                WritableNote if !selection.items().iter().all(Selected::writable_note) => {
                    return Err(Forbidden(Reason::ReadOnly));
                }
                Library if !caps.library => return Err(Unavailable(Reason::Library)),
                ClipboardWrite if !caps.clipboard_write => {
                    return Err(Forbidden(Reason::ClipboardWrite));
                }
                Ocr if !caps.ocr => return Err(Unavailable(Reason::Ocr)),
                Barcode if !caps.barcode => return Err(Unavailable(Reason::Barcode)),
                Editor if !caps.editor => return Err(Unavailable(Reason::Disabled)),
                Video if !caps.video => return Err(Unavailable(Reason::Video)),
                NonBlank
                    if selection
                        .items()
                        .iter()
                        .any(|i| i.text().is_none_or(|s| s.trim().is_empty())) =>
                {
                    return Err(Forbidden(Reason::Empty));
                }
                NonEmpty if selection.items().iter().any(|i| i.text() == Some("")) => {
                    return Err(Forbidden(Reason::Empty));
                }
                _ => (),
            }
        }
        Ok(())
    }
}
