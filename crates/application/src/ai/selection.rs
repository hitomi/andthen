//! Freeze material once before calling the GPUI presenter. The same selection
//! accompanies the prompt until its request has been durably accepted.
use super::{
    delivery::{Attachment, ImageFields, Link, Material},
    presenter,
    session::{LibraryInput, Origin},
};
use crate::{
    content::Kind, content::Representation, content::Retention, content::Selection, editor::pad,
    workspace::Application, workspace::DesktopWorkspace,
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
        for item in selection.items() {
            match item.kind() {
                Kind::Text if item.representation() == Representation::OcrText => {
                    recognized.push(item.text()?)
                }
                Kind::Text => texts.push(item.text()?),
                Kind::Image if item.representation() == Representation::RenderedImage => {
                    let reference = item.reference();
                    let inline = item.retention() == Retention::Session;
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
                            app: item.occurrence().and_then(|e| e.app.clone()),
                            url: item.occurrence().and_then(|e| e.url.clone()),
                            ocr: item.ocr().map(str::to_owned),
                        },
                        attachment: Some(Attachment::Selected(item.clone())),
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
            let remaining = selection
                .items()
                .iter()
                .filter(|item| item.kind() == Kind::Text)
                .cloned()
                .collect::<Vec<_>>();
            if !remaining.is_empty() {
                input.selection = Some(Selection::new(remaining).ok()?);
            }
        }
        Some(input)
    }
}

impl Application {
    pub fn open_script(&self, selection: Selection) -> bool {
        if !DesktopWorkspace::application().is_some_and(|app| std::ptr::eq(app.as_ref(), self)) {
            return false;
        }
        pad::open(pad::Request::default(), selection)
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
            template,
            values,
            preview,
            None,
        )
    }

    pub fn ask_answer(&self, selection: Selection) -> bool {
        self.open_material(selection, Origin::Answer, None, None, true, None)
    }

    pub(crate) fn open_shortcut(
        &self,
        selection: Selection,
        label: &str,
        template: Uuid,
        values: Option<HashMap<String, String>>,
        intent: Uuid,
        revision: u64,
    ) -> bool {
        self.open_material(
            selection,
            Origin::Native(label.to_owned()),
            Some(template),
            values,
            false,
            Some((template, intent, revision)),
        )
    }

    fn open_material(
        &self,
        selection: Selection,
        origin: Origin,
        template: Option<Uuid>,
        values: Option<HashMap<String, String>>,
        preview: bool,
        shortcut: Option<(Uuid, Uuid, u64)>,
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
        let ticket = self.conversations.stage(input);
        if !presenter::open(ticket, template, values, preview) {
            self.conversations.take_images(ticket);
            return false;
        }
        true
    }
}
