//! AI definitions own branch resolution, required fields and model limits.
//! The common matcher checks the same material constraints for every slot.
use super::syntax;
use crate::{
    ParameterKind,
    content::{Kind, Representation as Rep, Role, Selected, Selection},
    intelligence,
    operation::{Capabilities, Operation, Plan, Reason, Status, TEXT},
};
use Status::{Forbidden, Unavailable};
use std::collections::HashMap;

pub(super) fn other_branch(
    body: &str,
    fields: &[crate::ActionParameter],
    max_images: Option<usize>,
    possible: impl Fn(&HashMap<String, String>) -> bool,
) -> bool {
    let Ok(definition) = syntax::validate(body, Some(fields)) else {
        return false;
    };
    if definition.conditions.is_empty() || (definition.requires_image && max_images == Some(0)) {
        return false;
    }
    let mut parameters = fields
        .iter()
        .filter(|f| definition.conditions.contains(&f.key));
    let Some(field) = parameters.next() else {
        return false;
    };
    if parameters.next().is_some() {
        // A form rechecks the actual combination on edit. Never expand
        // an unbounded product of possible values to populate a menu.
        return true;
    }
    let possible = |value: &str| possible(&HashMap::from([(field.key.clone(), value.into())]));
    match field.kind {
        ParameterKind::Choice => field.options.iter().any(|s| possible(s)),
        ParameterKind::Toggle => possible("false") || possible("true"),
        ParameterKind::Text => true,
    }
}

impl Operation {
    /// An invalid default does not preclude editing a parameter that
    /// controls an input branch. Hard constraints apply to every branch.
    pub(crate) fn can_change_branch(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        status: &Status,
    ) -> bool {
        let Some(body) = self.template_body() else {
            return false;
        };
        if self.parameters().is_empty()
            || !self.enabled()
            || caps.automatic
            || !caps.ai
            || !caps.library
            || caps.max_images.is_none()
            || !selection.valid()
            || matches!(
                status,
                Forbidden(
                    Reason::InvalidDefinition | Reason::Quantity | Reason::Stale | Reason::Role
                )
            )
        {
            return false;
        }
        other_branch(body, self.parameters(), caps.max_images, |values| {
            self.plans_with_arguments(selection, caps, values).is_ok()
        })
    }

    /// A toolbar can be painted before the authorized selection is ready.
    /// Match the fields known to the view without opening assets or devices.
    /// Admission always binds the actual selection against the live catalog.
    pub fn preview_fields(&self, text: bool, images: usize, ocr: bool) -> bool {
        if !self.enabled() {
            return false;
        }
        let Some(body) = self.template_body() else {
            return text && matches!(self.purpose(), crate::operation::UsePurpose::Script);
        };
        let matches = |values: &HashMap<String, String>| {
            self.preview_option(text, images, ocr, values, None).is_ok()
        };
        matches(&HashMap::new()) || other_branch(body, self.parameters(), None, matches)
    }

    /// Inspect a single branch with the information available before acquisition.
    pub fn preview_option(
        &self,
        text: bool,
        images: usize,
        ocr: bool,
        values: &HashMap<String, String>,
        max_images: Option<usize>,
    ) -> Result<(), Reason> {
        let Some(body) = self.template_body() else {
            return Ok(());
        };
        let usage =
            intelligence::template_usage(body, self.parameters(), text, images, ocr, values)
                .map_err(|_| Reason::InvalidDefinition)?;
        if usage.contains("ocr") && !ocr {
            return Err(Reason::Ocr);
        }
        if !usage.allowed(text, images, ocr.then_some(true))
            || (usage.contains("text") && !text)
            || (usage.contains("image") && images == 0)
        {
            return Err(Reason::TemplateInput);
        }
        if usage.contains("image") && max_images.is_some_and(|max| images > max) {
            return Err(Reason::ImageLimit);
        }
        Ok(())
    }

    pub(crate) fn ai_plan(
        &self,
        selection: &Selection,
        caps: &Capabilities,
        values: &HashMap<String, String>,
        draft: Option<&intelligence::TemplateUsage>,
    ) -> Result<Plan, Status> {
        if let Some(usage) = draft {
            return self.conversation(selection.items(), caps, Some(usage), true);
        }
        let usage = self
            .template_body()
            .map(|body| {
                let items = selection.items();
                let text = items.iter().any(|item| {
                    item.text()
                        .is_some_and(|s| !s.trim_matches(crate::whitespace).is_empty())
                });
                let images = items
                    .iter()
                    .filter(|item| item.kind() == Kind::Image)
                    .count();
                let ocr = items.iter().any(|item| {
                    item.ocr()
                        .is_some_and(|s| !s.trim_matches(crate::whitespace).is_empty())
                });
                intelligence::template_usage(body, self.parameters(), text, images, ocr, values)
                    .map_err(|_| Forbidden(Reason::InvalidDefinition))
            })
            .transpose()?;
        self.conversation(selection.items(), caps, usage.as_ref(), false)
    }

    fn conversation(
        &self,
        items: &[Selected],
        caps: &Capabilities,
        usage: Option<&intelligence::TemplateUsage>,
        draft: bool,
    ) -> Result<Plan, Status> {
        let pixels = usage.is_none_or(|u| u.contains("image"));
        let ocr = usage.is_some_and(|u| u.contains("ocr"));
        let text = usage.is_none_or(|u| u.contains("text"));
        let referenced = |key| {
            self.template_body()
                .is_some_and(|body| intelligence::template_references(body, key))
        };
        if let Some(usage) = usage
            && !draft
            && (usage.contains("app") || usage.contains("url"))
        {
            let [item] = items else {
                return Err(Forbidden(Reason::TemplateInput));
            };
            let event = item.occurrence().ok_or(Forbidden(Reason::TemplateInput))?;
            if (usage.contains("app") && event.app.as_deref().is_none_or(|s| s.trim().is_empty()))
                || (usage.contains("url")
                    && event.url.as_deref().is_none_or(|s| s.trim().is_empty()))
            {
                return Err(Forbidden(Reason::TemplateInput));
            }
        }
        let mut uses = Vec::with_capacity(items.len());
        let mut images = 0;
        let mut texts = 0;
        let mut recognized = false;
        for (position, item) in items.iter().enumerate() {
            let role = item.role_restriction().unwrap_or_else(|| {
                if item.kind() == Kind::Image && items.len() > 1 {
                    Role::Attachment
                } else {
                    Role::Primary
                }
            });
            if item.representation() == Rep::OcrText && text && !pixels {
                if item
                    .text()
                    .is_none_or(|s| s.trim_matches(crate::whitespace).is_empty())
                {
                    return Err(Forbidden(Reason::Empty));
                }
                uses.push(self.slot(item, position, role, Rep::OcrText)?);
                texts += 1;
                recognized |= ocr;
            } else if item.kind() == Kind::Image || item.representation() == Rep::OcrText {
                if !pixels && !ocr {
                    // An explicit fallback may consume the selected text alone.
                    // A text-only template must still reject an unrelated image.
                    if !draft && text && (referenced("image") || referenced("ocr")) {
                        continue;
                    }
                    return Err(Forbidden(Reason::TemplateInput));
                }
                if pixels {
                    uses.push(self.slot(item, position, role, Rep::RenderedImage)?);
                    images += 1;
                }
                if ocr {
                    if recognized
                        || item
                            .ocr()
                            .is_none_or(|s| s.trim_matches(crate::whitespace).is_empty())
                    {
                        return Err(Unavailable(Reason::Ocr));
                    }
                    uses.push(self.slot(item, position, role, Rep::OcrText)?);
                    recognized = true;
                }
            } else {
                if role == Role::Attachment {
                    return Err(Forbidden(Reason::Role));
                }
                if !text
                    && !(draft && usage.is_some_and(|u| u.contains("app") || u.contains("url")))
                {
                    if !draft && (pixels || ocr) && referenced("text") {
                        continue;
                    }
                    return Err(if ocr {
                        Unavailable(Reason::Ocr)
                    } else {
                        Forbidden(Reason::TemplateInput)
                    });
                }
                let rep = TEXT
                    .iter()
                    .copied()
                    .find(|&rep| item.supports(rep))
                    .ok_or(Forbidden(Reason::Representation))?;
                if item
                    .text()
                    .is_none_or(|s| s.trim_matches(crate::whitespace).is_empty())
                {
                    return Err(Forbidden(Reason::Empty));
                }
                uses.push(self.slot(item, position, role, rep)?);
                texts += 1;
            }
        }
        if let Some(usage) = usage {
            if usage.contains("clipboard") && !caps.clipboard_read {
                return Err(Forbidden(Reason::ClipboardRead));
            }
            if !draft && ocr && !recognized {
                return Err(Unavailable(Reason::Ocr));
            }
            if uses.is_empty()
                || texts > 1
                || (!draft
                    && ((text && texts != 1)
                        || pixels != (images > 0)
                        || !usage.allowed(texts > 0, images, recognized.then_some(true))))
            {
                return Err(Forbidden(Reason::TemplateInput));
            }
        }
        if images > caps.max_images.ok_or(Unavailable(Reason::Model))? {
            return Err(Forbidden(Reason::ImageLimit));
        }
        Ok(Plan { uses })
    }
}
