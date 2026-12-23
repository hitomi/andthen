use super::*;
use crate::ai::{
    archive::FREE,
    session::Attribution,
    submission::{Outcome, Step, Submission},
};
use andthen_core::{
    ActionParameter, actions,
    intelligence::{
        self, TemplateUsage,
        conversation::{ContextTurn, RequestPolicy, Route, Size},
        request::{self, Composition},
    },
};
use unicode_segmentation::UnicodeSegmentation;

fn size(prompt: &Prompt, answer: &str) -> Size {
    let count = |s: &str| s.graphemes(true).count();
    Size {
        images: prompt.images.len() as isize,
        characters: (count(&prompt.before) + count(&prompt.after) + count(answer)) as isize,
    }
}

fn present(value: &str) -> bool {
    value.chars().any(|c| !c.is_whitespace() && c != '\u{200b}')
}

impl Input {
    fn has_text(&self) -> bool {
        self.text
            .as_ref()
            .or_else(|| self.fields.get("text"))
            .is_some_and(|s| present(s))
    }

    fn resolve_template(
        &mut self,
        fields: &[ActionParameter],
        language: &str,
    ) -> Result<TemplateUsage, String> {
        let body = self.template["body"].as_str().unwrap_or_default();
        if !self.fields.contains_key("language")
            || !intelligence::template_references(body, "language")
        {
            self.fields.insert("language".into(), language.to_owned());
        }
        let used = actions::inputs(
            body,
            fields.to_vec(),
            self.fields.get("language").map(String::as_str),
        );
        self.arguments = ActionParameter::values(&used, &self.arguments, None)
            .map_err(|error| errors::parameter(error, &used, self.english))?;
        intelligence::template_usage(
            body,
            fields,
            self.has_text(),
            self.images.len(),
            self.ocr.as_deref().is_some_and(present),
            &self.arguments,
        )
        .map_err(|(kind, key)| errors::template(kind, &key, self.english))
    }

    // Keep only the material actually expanded in the frozen request.
    // User-added images can be removed or reordered before submission.
    /// Bind only material actually requested by the expanded branch. Preserve
    /// the user's ordering independently of repeated representation uses.
    pub(super) fn used_selection(
        &self,
        usage: &TemplateUsage,
        reader: &crate::content::Reader,
    ) -> Option<Option<crate::content::Selection>> {
        use crate::content::{ContentRef, Kind, Representation, Selection};
        let text = usage.contains("text") && self.text.is_some();
        let ocr = usage.contains("ocr") && self.ocr.as_deref().is_some_and(present);
        let attribution = (usage.contains("app") && self.app.is_some())
            || (usage.contains("url") && self.url.is_some());
        let pixels = usage.contains("image");
        let linked = |link: &Link| {
            let reference = ContentRef::new(
                link.record.as_deref()?.parse().ok()?,
                u64::try_from(link.version?).ok()?,
            )
            .ok()?;
            reader.select(reference, None, None).ok()?.single().cloned()
        };
        let mut uses = Vec::new();
        let mut next = 0;
        for image in &self.images {
            if let Some(position) = image.fields.position {
                next = next.max(position.checked_add(1)?);
            }
        }
        if let Some(selection) = &self.selection {
            for (i, item) in selection.items().iter().enumerate() {
                let position = selection.source_position(i);
                next = next.max(position.checked_add(1)?);
                let selected = match item.representation() {
                    Representation::OcrText if text || ocr => item.clone(),
                    Representation::RenderedImage if ocr && !pixels => {
                        item.clone().represent(Representation::OcrText).ok()?
                    }
                    _ if item.kind() == Kind::Text && (text || attribution) => item.clone(),
                    _ => continue,
                };
                uses.push((position, selected));
            }
        }
        if pixels || (ocr && !self.temporary && self.images.len() == 1) {
            for image in &self.images {
                let position = if let Some(position) = image.fields.position {
                    position
                } else {
                    let free = next;
                    next = next.checked_add(1)?;
                    free
                };
                let (position, item) = match &image.attachment {
                    Some(Attachment::Selected(item)) => (position, item.as_ref().clone()),
                    Some(Attachment::Stored(_)) if image.link.record.is_some() => {
                        (position, linked(&image.link)?)
                    }
                    Some(Attachment::Native(index)) if image.inline && image.id.is_none() => {
                        let Some(bytes) = self.uploads.get(*index) else {
                            if self.images.len() == 1 {
                                continue;
                            }
                            return None;
                        };
                        let revision = crate::content::Revision::session_image(
                            ContentRef::session(Uuid::new_v4()).ok()?,
                            crate::content::Origin::Import,
                            bytes.clone(),
                            None,
                        )
                        .ok()?;
                        let input = reader.content.accept(Selection::one(revision)).ok()?;
                        let mut item = input.single()?.clone();
                        if let Some(grant) = &image.fields.uses {
                            item = reader.content.preview_item(item, grant).ok()?;
                        }
                        (position, item)
                    }
                    _ => return None,
                };
                if image
                    .id
                    .as_deref()
                    .is_some_and(|id| item.asset().is_none_or(|a| a.digest != id))
                {
                    return None;
                }
                if pixels {
                    uses.push((position, item));
                } else {
                    uses.push((position, item.represent(Representation::OcrText).ok()?));
                }
            }
        } else if ocr
            && !self.temporary
            && self.source.record.is_some()
            && !uses
                .iter()
                .any(|(_, item)| item.representation() == Representation::OcrText)
        {
            uses.push((
                next,
                linked(&self.source)?
                    .represent(Representation::OcrText)
                    .ok()?,
            ));
        }
        if uses.is_empty() {
            return Some(None);
        }
        if ocr && !pixels {
            let actual = uses
                .iter()
                .filter(|(_, item)| item.representation() == Representation::OcrText)
                .map(|(_, item)| item.text())
                .collect::<Option<Vec<_>>>()?;
            if !actual.is_empty() && Some(actual.join("\n").as_str()) != self.ocr.as_deref() {
                return None;
            }
        }
        let (positions, items) = uses.into_iter().unzip();
        Some(Some(Selection::bound(items, positions).ok()?))
    }
    fn expand(
        &self,
        question: &str,
        clip: Option<&str>,
        fields: &[ActionParameter],
        usage: &TemplateUsage,
    ) -> Result<Prompt, String> {
        let mut values = self.fields.clone();
        values.remove("image");
        for (name, value) in [
            ("text", self.text.as_deref()),
            ("url", self.url.as_deref()),
            ("app", self.app.as_deref()),
            ("ocr", self.ocr.as_deref()),
            ("input", Some(question)),
            ("clipboard", clip),
        ] {
            if let Some(value) = value {
                values.insert(name.to_owned(), value.to_owned());
            } else if matches!(name, "ocr" | "clipboard") {
                values.remove(name);
            }
        }
        let body = self.template["body"].as_str().unwrap_or_default();
        let expanded = intelligence::expand(
            body,
            fields,
            values,
            self.arguments.clone(),
            self.images.len(),
        )
        .map_err(|(kind, key)| errors::template(kind, &key, self.english))?;
        if expanded.images != usage.contains("image") {
            return Err(errors::template("images", "", self.english));
        }
        Ok(Prompt {
            before: expanded.before,
            after: expanded.after,
            images: if expanded.images {
                self.images
                    .iter()
                    .map(|i| Image {
                        id: i.id.clone(),
                        title: i.title.clone(),
                    })
                    .collect()
            } else {
                vec![]
            },
        })
    }
}

impl Session {
    /// Runs the same admission rules for preview and submission. The clipboard
    /// provider can re-enter; no application borrow spans the callback.
    pub fn admit(
        &self,
        book: &Book,
        mut input: Input,
        preview: bool,
        read: impl FnOnce() -> Option<Clipboard>,
    ) -> Result<Option<Admission>, String> {
        let en = input.english;
        let failed = || {
            t(
                en,
                "输入或设置已变更，请重试。",
                "Input or settings changed. Try again.",
            )
            .to_owned()
        };
        let journal = self.journal.borrow().clone();
        if let Some(existing) = &journal {
            input.template = existing.template.as_ref().clone();
            input.origin.clone_from(&existing.origin);
        } else if let Some(batch) = self.batch.borrow().as_ref() {
            batch.apply(&mut input);
        }
        let prior = journal
            .as_ref()
            .map(|j| j.turns.as_slice())
            .unwrap_or_default();
        let replay = input.retry.is_some();
        let initial = !replay && journal.is_none();
        let retry = input
            .retry
            .and_then(|id| prior.iter().find(|row| Uuid::parse_str(&row.id) == Ok(id)));
        let model = if replay {
            retry.and_then(|row| row.target["model"]["id"].as_str()?.parse().ok())
        } else {
            input.model
        };
        let destination = book
            .destination(model, &input.template)
            .ok_or_else(failed)?;
        let app = self
            .admission_owner(&destination.store)
            .ok_or_else(failed)?;
        if !Book::desktop().is_some_and(|current| std::ptr::eq(current.as_ref(), book)) {
            return Err(failed());
        }
        let access = Access {
            writes: app.tasks.history_access(),
            session: self.instance,
        };
        if !access.valid() || self.recovery().is_some() {
            return Err(failed());
        }
        if !preview
            && let Some(journal) = &journal
            && (!destination
                .store
                .read(|db, _| journal.confirmed(&db))
                .map_err(|_| failed())?
                || prior
                    .last()
                    .is_some_and(|row| row.status == Status::Running))
        {
            return Err(t(
                en,
                "请先保存上一轮回答。",
                "Save the previous answer first.",
            )
            .to_owned());
        }
        let current = destination.selected.as_ref();
        let selected = current.map(|v| &v["model"]).unwrap_or(&Value::Null);
        let preference = selected["directAnswers"].as_str();
        let free = input.template["id"] == FREE;
        let parameters: Vec<ActionParameter> = input
            .template
            .get("parameters")
            .filter(|v| initial && !v.is_null())
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|_| failed())?
            .unwrap_or_default();
        let usage = if initial {
            input.resolve_template(&parameters, &destination.language)?
        } else {
            TemplateUsage::default()
        };
        if initial && !input.authorized(&usage) {
            return Err(failed());
        }
        let body = input.template["body"].as_str().ok_or_else(failed)?;
        let mut registered_definition = None;
        let inputs = if initial {
            let max_images = selected["maxImages"].as_u64().map(|n| n as usize);
            if usage.contains("image")
                && let Some(limit) = max_images
                && input.images.len() > limit
            {
                return Err(errors::image_limit(
                    input.images.len() as isize,
                    limit as isize,
                    en,
                ));
            }
            let reader = app.tasks.reader().map_err(|_| failed())?;
            let mut selection = input.used_selection(&usage, &reader).ok_or_else(failed)?;
            // Resolve the edited draft through the same operation as the
            // menu. One image may contribute both protected pixels and OCR.
            if !free && let Some(raw) = &selection {
                use crate::{content::Representation, operations::Capabilities};
                let id = input.template["id"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(failed)?;
                let caps = Capabilities {
                    ai: current.is_some(),
                    library: access.valid(),
                    clipboard_read: true,
                    max_images,
                    ..Default::default()
                };
                let binding = app
                    .tasks
                    .bind_template(id, raw, &input.arguments, &caps, &usage)
                    .map_err(|_| failed())?;
                if binding.operation().template_body() != Some(body)
                    || binding.operation().parameters()
                        != actions::inputs(body, parameters.clone(), Some(&destination.language))
                {
                    return Err(failed());
                }
                registered_definition = Some(binding.operation().revision());
                for (slot, item) in binding.slots() {
                    if slot.representation == Representation::OcrText
                        && item.text() != input.ocr.as_deref()
                    {
                        return Err(failed());
                    }
                }
                selection = Some(binding.selection().clone());
            }
            selection
        } else {
            None
        };
        let (question, excluded) = {
            let draft = self.draft.borrow();
            (draft.question.clone(), draft.excluded.clone())
        };
        let history = prior
            .iter()
            .map(|row| {
                let id = turn_id(&row.id)?;
                Some(ContextTurn {
                    id,
                    complete: row.status == Status::Complete,
                    has_answer: !row.answer.trim().is_empty(),
                    excluded: excluded.contains(&id),
                    included: false,
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(failed)?;
        let frozen = retry
            .map(|row| {
                row.context
                    .iter()
                    .map(|id| turn_id(id))
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or_else(|| Some(vec![]))
            .ok_or_else(failed)?;
        let multiple = initial && input.images.len() > 1;
        let limits = Size {
            images: selected["maxImages"].as_i64().unwrap_or_default() as isize,
            characters: selected["contextCharacters"].as_i64().unwrap_or_default() as isize,
        };
        let plan = Submission {
            composition: Composition {
                retry: replay,
                unsaved: input.unsaved,
                target: current.is_some(),
                services: destination.services,
                initial,
                current_template: free || destination.current,
                multiple,
                accepts_multiple: multiple
                    && usage.allowed(
                        input.has_text(),
                        input.images.len(),
                        input.ocr.as_deref().map(present),
                    ),
                blank: question.trim().is_empty(),
                clipboard: usage.contains("clipboard"),
            },
            policy: RequestPolicy {
                retry: replay,
                belongs: retry.is_some(),
                running: retry.is_some_and(|row| row.status == Status::Running),
                available: current.is_some(),
                same_endpoint: retry.zip(current).is_some_and(|(r, v)| {
                    r.target["url"] == v["url"] && r.target["serviceID"] == v["serviceID"]
                }),
                same_model: retry.is_some_and(|r| r.target["model"]["name"] == selected["name"]),
                all_direct: preference == Some("all"),
                tools_direct: preference == Some("textTools"),
                first_question: initial,
                text_tool: initial
                    && !free
                    && !input.capture
                    && !input.attached
                    && input.text.as_deref().is_some_and(present)
                    && usage.text_tool(),
            },
            limit: limits,
            history: &history,
            frozen: &frozen,
            preview,
        };
        let mut reader = Some(read);
        let mut clipboard = Clipboard::default();
        let mut context = None;
        let mut prompt = None;
        let mut error = None;
        let decision = plan.run(|step, indices, sizes| {
            if context.is_none() {
                let mut chosen = Vec::with_capacity(indices.len());
                for (&index, slot) in indices.iter().zip(sizes.iter_mut()) {
                    let row = prior.get(index)?;
                    *slot = size(&row.prompt, &row.answer);
                    chosen.push(row.clone());
                }
                context = Some(chosen);
            }
            let part = match step {
                Step::Replay => retry?.prompt.clone(),
                Step::Question => Prompt {
                    before: question.clone(),
                    images: vec![],
                    after: String::new(),
                },
                Step::Read => {
                    clipboard = reader.take()?()?;
                    input.clipboard_uses = clipboard.uses.take();
                    if !input.authorized(&usage) {
                        error = Some(failed());
                        return None;
                    }
                    return Some(Size::default());
                }
                Step::Placeholder | Step::Expand => {
                    let clip = if step == Step::Placeholder {
                        Some("\u{fffc}")
                    } else {
                        clipboard.text.as_deref()
                    };
                    match input.expand(&question, clip, &parameters, &usage) {
                        Ok(part) => part,
                        Err(e) => {
                            error = Some(e);
                            return None;
                        }
                    }
                }
            };
            let total = size(&part, "");
            prompt = Some(part);
            Some(total)
        });
        if let Some(error) = error {
            return Err(error);
        }
        if self.admission_owner(&destination.store).is_none()
            || !access.valid()
            || (initial && !input.authorized(&usage))
            || self.draft.borrow().question != question
            || self.draft.borrow().excluded != excluded
        {
            return Err(failed());
        }
        if decision.outcome == Outcome::Cancelled {
            return Ok(None);
        }
        if decision.outcome != Outcome::Ready {
            return Err(errors::admission(&decision, limits.images, en));
        }
        if preview {
            return Ok(None);
        }
        let mut target = destination.selected.ok_or_else(failed)?;
        if decision.route == Route::Direct {
            target["directAnswer"] = true.into()
        }
        if let Some(row) = retry {
            target = row.target.clone();
        }
        if let Some(selection) = &inputs {
            if !selection.allows(crate::content::Permission::Model)
                || !selection.allows(crate::content::Permission::Save)
            {
                return Err(failed());
            }
            app.tasks.bind(selection.clone()).map_err(|_| failed())?;
            destination
                .store
                .read(|db, _| {
                    for item in selection
                        .items()
                        .iter()
                        .filter(|item| item.reference().version().is_some())
                    {
                        db.validate_input(item)?;
                    }
                    Ok(())
                })
                .map_err(|_| failed())?;
        }
        input.selection.clone_from(&inputs);
        let history = context.ok_or_else(failed)?;
        let uses_image = usage.contains("image") || usage.contains("ocr");
        let uses_origin = usage.contains("app")
            || usage.contains("url")
            || (usage.contains("text") && input.text.is_some())
            || (uses_image && input.text.is_none());
        let sources = Attribution {
            // Context is linked by turn. Copying its sources here would
            // recursively attribute a later request to unselected ancestors.
            history: vec![],
            material: if input.selection.is_some() {
                inputs
                    .iter()
                    .flat_map(|s| s.items())
                    .filter_map(|i| i.occurrence()?.app.clone())
                    .collect()
            } else if uses_image {
                input.apps.clone()
            } else {
                vec![]
            },
            app: input.app.clone().filter(|_| uses_origin),
            clipboard: clipboard.app,
            replay: retry.map(|row| row.sources.clone()),
        }
        .sources();
        let shortcut = if initial {
            self.batch
                .borrow_mut()
                .as_mut()
                .and_then(|input| input.shortcut.take())
        } else {
            None
        };
        let intent = match shortcut {
            Some((template, intent, expected))
                if input.template["id"]
                    .as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    == Some(template) =>
            {
                if registered_definition != Some(expected) {
                    return Err(failed());
                }
                intent
            }
            _ => Uuid::new_v4(),
        };
        let id = TurnId {
            bytes: *intent.as_bytes(),
        };
        let definition = if let Some(original) = retry {
            original.definition
        } else if !initial || free {
            0
        } else if let Some(revision) = registered_definition {
            revision
        } else {
            book.inventory(|entries, _| {
                let id = input.template["id"].as_str()?.parse().ok()?;
                entries
                    .iter()
                    .find(|entry| entry.enabled_as(id))?
                    .operation_revision()
            })
            .flatten()
            .unwrap_or(0)
        };
        let turn = Turn {
            definition,
            inputs,
            recovery: None,
            id: key(id),
            created: 0.,
            target,
            prompt: prompt.ok_or_else(failed)?,
            context: history.iter().map(|r| r.id.clone()).collect(),
            retry_of: retry.map(|row| row.id.clone()),
            status: Status::Running,
            answer: String::new(),
            failure: None,
            sources,
        };
        let call = request::Input {
            id,
            revision: input.revision,
            retry: replay,
            first: initial,
            prompt_input: usage.contains("input"),
            same_question: false,
        };
        let journal = journal.unwrap_or_else(|| Journal {
            id: key(self.id),
            origin: input.origin.clone(),
            template: Arc::new(input.template.clone()),
            turns: vec![],
            english: en,
            display_time: String::new(),
        });
        Ok(Some(Admission {
            access,
            store: destination.store,
            input: call,
            history,
            journal,
            turn,
            capture: input.capture,
            guard: initial.then_some(Proof {
                source: input,
                usage,
            }),
        }))
    }
}
