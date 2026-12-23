//! Freeze material once before calling the GPUI presenter. The same selection
//! accompanies the prompt until its request has been durably accepted.
use super::{
    delivery::{Attachment, ImageFields, Link, Material},
    presenter,
    session::{LibraryInput, Origin},
};
use crate::{
    content::Kind,
    content::Representation,
    content::Selection,
    editor::pad,
    workspace::{Application, DesktopWorkspace, tasks::Error},
};
use std::collections::HashMap;
use uuid::Uuid;

impl LibraryInput {
    pub(crate) fn selected(selection: Selection, origin: Origin) -> Option<Self> {
        let mut input = Self {
            origin,
            ..Default::default()
        };
        let mut texts = Vec::new();
        let mut recognized = Vec::new();
        if let Some(event) = selection.single().and_then(|item| item.occurrence()) {
            input.app.clone_from(&event.app);
            input.url.clone_from(&event.url);
        }
        for (i, item) in selection.items().iter().enumerate() {
            let position = selection.source_position(i);
            match item.kind() {
                Kind::Text if item.representation() == Representation::OcrText => {
                    recognized.push(item.text()?)
                }
                Kind::Text => texts.push(item.text()?),
                Kind::Image if item.representation() == Representation::RenderedImage => {
                    let reference = item.reference();
                    let inline = item.reference().version().is_none();
                    let (link, id) = if inline {
                        item.session_image()?;
                        (Link::default(), None)
                    } else {
                        (
                            Link {
                                record: Some(reference.id().to_string().to_uppercase()),
                                version: Some(reference.version()?.try_into().ok()?),
                            },
                            Some(item.asset()?.digest.clone()),
                        )
                    };
                    input.rows.push(Material {
                        title: format!("Image {}", input.rows.len() + 1),
                        id,
                        inline,
                        link,
                        fields: ImageFields {
                            position: Some(position),
                            app: item.occurrence().and_then(|e| e.app.clone()),
                            url: item.occurrence().and_then(|e| e.url.clone()),
                            ocr: item.ocr().map(str::to_owned),
                        },
                        attachment: Some(Attachment::Selected(Box::new(item.clone()))),
                    });
                }
                _ => return None,
            }
        }
        if !texts.is_empty() {
            input.text = Some(texts.join("\n"));
        }
        if !recognized.is_empty() {
            input.ocr = Some(recognized.join("\n"));
            if input.text.is_none() && input.rows.is_empty() {
                input.text.clone_from(&input.ocr);
            }
        } else if let Some(item) = selection.single()
            && item.kind() == Kind::Image
        {
            input.ocr = item.ocr().map(str::to_owned);
        }
        if input.rows.is_empty() {
            input.selection = Some(selection);
        } else {
            input.selection = selection.of_kind(Kind::Text).ok()?;
        }
        Some(input)
    }
}

impl Application {
    pub fn open_script(&self, selection: Selection) -> bool {
        if !DesktopWorkspace::application().is_some_and(|app| std::ptr::eq(app.as_ref(), self)) {
            return false;
        }
        pad::open(pad::Request::default(), selection).is_ok()
    }

    pub fn open_ai(
        &self,
        selection: Selection,
        label: &str,
        template: Option<Uuid>,
        values: Option<HashMap<String, String>>,
        preview: bool,
    ) -> bool {
        self.open_material(
            selection,
            Origin::Native(label.to_owned()),
            None,
            |ticket| presenter::open(ticket, template, values, preview),
        )
    }

    pub fn ask_answer(&self, selection: Selection) -> bool {
        self.open_material(selection, Origin::Answer, None, |ticket| {
            presenter::open(ticket, None, None, true)
        })
    }

    pub(crate) fn open_shortcut(
        &self,
        selection: Selection,
        origin: Origin,
        template: crate::editor::menu::Selection,
        intent: Uuid,
        mounted: impl FnOnce() -> bool + 'static,
    ) -> Result<bool, Error> {
        let choice = template.resolve(self, false, &selection)?;
        let id = template.id;
        let revision = choice.offer.revision;
        let writes = self.tasks.writes.snapshot();
        Ok(
            self.open_material(selection, origin, Some((id, intent, revision)), |ticket| {
                presenter::open_checked(ticket, Some(id), template.overrides, false, move |app| {
                    writes.valid()
                        && app.tasks.lookup(choice.offer.id) == Some(revision)
                        && choice.selection.valid()
                        && mounted()
                })
            }),
        )
    }

    pub(super) fn open_material(
        &self,
        selection: Selection,
        origin: Origin,
        shortcut: Option<(Uuid, Uuid, u64)>,
        open: impl FnOnce(Uuid) -> bool,
    ) -> bool {
        if !DesktopWorkspace::application().is_some_and(|app| std::ptr::eq(app.as_ref(), self)) {
            return false;
        }
        let Ok(selection) = self.tasks.bind(selection) else {
            return false;
        };
        let Some(mut input) = LibraryInput::selected(selection, origin) else {
            return false;
        };
        input.shortcut = shortcut;
        open(self.conversations.stage(input))
    }
}
