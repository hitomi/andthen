//! Resolve a draft against the actual template grammar. The clipboard
//! placeholder is presentation-only; this code never asks for pasteboard data.
use super::{Chat, Choice, Field};
use andthen_core::{
    ActionParameter, ParameterKind,
    actions::inputs,
    intelligence::{
        template_allowed, template_preview_with_inputs, template_references, template_usage,
    },
};
use std::collections::HashMap;
type Values = HashMap<String, String>;

pub(super) struct Template {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) body: String,
    pub(super) parameters: Vec<ActionParameter>,
}

pub(super) struct Catalog {
    pub(super) templates: Vec<Template>,
    pub(super) parameters: Vec<ActionParameter>,
    pub(super) language: String,
    pub(super) free_id: String,
    pub(super) free_title: String,
    pub(super) stock: Option<ActionParameter>,
    pub(super) stock_choices: Values,
    pub(super) labels: Values,
    pub(super) missing: String,
    pub(super) clipboard_hint: String,
    pub(super) ocr_hint: String,
    pub(super) clipboard: String,
    pub(super) image: String,
    pub(super) on: String,
    pub(super) off: String,
}

#[derive(Default)]
pub(super) struct Edits {
    pub(super) fields: Values,
    pub(super) arguments: Values,
}

pub(super) struct Source<'a> {
    pub(super) text: Option<&'a str>,
    pub(super) app: Option<&'a str>,
    pub(super) url: Option<&'a str>,
    pub(super) ocr: Option<&'a str>,
    pub(super) can_recognize: bool,
    pub(super) image_label: &'a str,
}

fn present(s: &str) -> bool {
    s.chars().any(|c| !c.is_whitespace() && c != '\u{200b}')
}

impl Catalog {
    fn label(&self, key: &str) -> String {
        self.labels
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_owned())
    }

    pub(super) fn parameter(&self, p: ActionParameter, overrides: &Values) -> Field {
        // A user option may happen to spell a stock translation. Only the
        // actual unmodified built-in selector receives localized labels.
        let stock = self.stock.as_ref().is_some_and(|source| {
            source.id == p.id
                && source.key == p.key
                && source.kind == p.kind
                && source.label == p.label
                && source.default_source == p.default_source
                && p.options.starts_with(&source.options)
        });
        let options = match p.kind {
            ParameterKind::Text => vec![],
            ParameterKind::Toggle => vec![
                Choice {
                    id: "true".into(),
                    label: self.on.clone(),
                },
                Choice {
                    id: "false".into(),
                    label: self.off.clone(),
                },
            ],
            ParameterKind::Choice => p
                .options
                .into_iter()
                .map(|id| {
                    let label = if stock {
                        self.stock_choices.get(&id).unwrap_or(&id).clone()
                    } else {
                        id.clone()
                    };
                    Choice { id, label }
                })
                .collect(),
        };
        Field {
            id: format!("param.{}", p.key),
            label: if stock {
                self.label("language")
            } else {
                p.label
            },
            value: overrides.get(&p.key).cloned().unwrap_or(p.default_value),
            options,
        }
    }

    pub(super) fn apply(&self, chat: &mut Chat, source: Source<'_>, edits: Edits) {
        let body = &chat.body;
        let text = source
            .text
            .or_else(|| edits.fields.get("text").map(String::as_str));
        let has_text = text.is_some_and(present);
        let images = chat.images.len();
        let ocr = source.ocr.map(present);
        let language = edits
            .fields
            .get("language")
            .filter(|_| template_references(body, "language"))
            .unwrap_or(&self.language);
        let parameters = inputs(body, self.parameters.clone(), Some(language));
        let placeholder = |name: &str| self.missing.replacen("%@", name, 1);
        let arguments = ActionParameter::values(&parameters, &edits.arguments, Some(&placeholder));
        chat.fields = parameters
            .into_iter()
            .map(|p| self.parameter(p, &edits.arguments))
            .collect();
        let has_ocr = ocr == Some(true);
        let usage = arguments.as_ref().ok().and_then(|args| {
            template_usage(body, &self.parameters, has_text, images, has_ocr, args).ok()
        });
        let used = |key: &str| usage.as_ref().is_some_and(|u| u.contains(key));
        chat.can_ask = used("input");
        chat.can_paste = chat.can_attach && source.text.is_none();
        chat.material = source.text.unwrap_or_default().into();
        chat.templates = vec![Choice {
            id: self.free_id.clone(),
            label: self.free_title.clone(),
        }];
        chat.templates.extend(
            self.templates
                .iter()
                .filter(|t| {
                    let available = if source.can_recognize {
                        Some(true)
                    } else {
                        ocr
                    };
                    template_allowed(&t.body, &t.parameters, has_text, images, available)
                })
                .map(|item| Choice {
                    id: item.id.clone(),
                    label: item.label.clone(),
                }),
        );
        let mut values = Values::new();
        for (key, original) in [
            ("text", source.text),
            ("app", source.app),
            ("url", source.url),
            ("language", None),
        ] {
            if !used(key) {
                continue;
            }
            let current = original
                .or_else(|| edits.fields.get(key).map(String::as_str))
                .unwrap_or(if key == "language" {
                    &self.language
                } else {
                    ""
                });
            if original.is_none() {
                chat.fields.push(Field {
                    id: key.into(),
                    label: self.label(key),
                    value: current.into(),
                    options: vec![],
                });
            }
            values.insert(key.into(), current.into());
        }
        for hint in [
            used("ocr").then_some(source.ocr.filter(|s| present(s)).unwrap_or(&self.ocr_hint)),
            used("clipboard").then_some(self.clipboard_hint.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            if !chat.material.is_empty() {
                chat.material.push('\n');
            }
            chat.material.push_str(hint);
        }
        if chat.template_id == self.free_id || ActionParameter::validate(&self.parameters).is_err()
        {
            return;
        }
        for (key, raw) in [
            ("input", chat.question.as_str()),
            ("ocr", source.ocr.unwrap_or_default()),
        ] {
            if used(key) {
                values.insert(key.into(), raw.into());
            }
        }
        for (key, value) in &mut values {
            if !present(value) {
                *value = placeholder(&self.label(key));
            }
        }
        values.insert("clipboard".into(), self.clipboard.clone());
        let image = if chat.images.is_empty() {
            self.image.as_str()
        } else {
            source.image_label
        };
        // The preview labels stand in for missing values only after choosing
        // the branch. For example "[Enter Input]" must never win over image.
        chat.preview = arguments
            .ok()
            .and_then(|args| {
                template_preview_with_inputs(
                    body,
                    &self.parameters,
                    values,
                    args,
                    image,
                    (has_text, images, has_ocr),
                )
                .ok()
            })
            .unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::chat::Picture;

    fn catalog() -> Catalog {
        let template = |id: &str, label: &str, body: &str| Template {
            id: id.into(),
            label: label.into(),
            body: body.into(),
            parameters: vec![],
        };
        Catalog {
            language: "Deutsch".into(),
            free_id: "free".into(),
            free_title: "Ask".into(),
            stock: None,
            stock_choices: Values::new(),
            labels: [("input", "Question"), ("app", "App"), ("text", "Input")]
                .into_iter()
                .map(|(key, label)| (key.into(), label.into()))
                .collect(),
            missing: "[Enter %@]".into(),
            clipboard_hint: "Read on send".into(),
            ocr_hint: "No OCR".into(),
            clipboard: "[Clipboard]".into(),
            image: "[Image]".into(),
            on: "On".into(),
            off: "Off".into(),
            parameters: vec![ActionParameter {
                id: uuid::Uuid::from_u128(0x00000000_0000_4000_8000_000000000201),
                key: "lang".into(),
                kind: ParameterKind::Choice,
                label: "Custom".into(),
                options: vec!["中文".into()],
                default_value: "中文".into(),
                default_source: Some(andthen_core::DefaultSource::TargetLanguage),
            }],
            templates: vec![
                template("pic", "Picture", "{{image}}"),
                template("read", "Read", "{{ocr}}"),
            ],
        }
    }

    #[test]
    fn draft_preserves_material_and_expands_only_original_tokens() {
        let mut chat = Chat {
            body: "{{param.lang}} {{text}} {{app}} {{ocr}} {{clipboard}} {{input}}".into(),
            question: "?".into(),
            can_attach: true,
            ..Chat::default()
        };
        let source = Source {
            text: Some("中文\0{{image}}"),
            app: None,
            url: None,
            ocr: Some("OCR"),
            can_recognize: false,
            image_label: "",
        };
        let mut edits = Edits::default();
        edits.fields.insert("app".into(), "Browser".into());
        catalog().apply(&mut chat, source, edits);
        assert!(chat.can_ask && !chat.can_paste);
        assert_eq!(chat.fields[0].value, "Deutsch");
        assert_eq!(chat.fields[0].options[1].id, "Deutsch");
        assert_eq!(chat.fields[1].id, "app");
        assert_eq!(chat.material, "中文\0{{image}}\nOCR\nRead on send");
        assert_eq!(
            chat.preview,
            "Deutsch 中文\0{{image}} Browser OCR [Clipboard] ?"
        );
        assert_eq!(chat.templates[1].id, "read");
    }
    #[test]
    fn preview_follows_the_live_parameter_and_only_shows_selected_fields() {
        let render = |text, language: &str| {
            let mut chat = Chat {
                body: concat!(
                    "{% if text %}{{ text }}",
                    "{% elif param.lang == \"Deutsch\" %}{{ image }}",
                    "{% else %}{{ ocr }} {{ clipboard }} {{ input }}{% endif %}",
                )
                .into(),
                question: "Q".into(),
                images: vec![Picture {
                    key: 1,
                    title: String::new(),
                    png: None,
                }],
                ..Chat::default()
            };
            let source = Source {
                text,
                app: None,
                url: None,
                ocr: Some("OCR"),
                can_recognize: false,
                image_label: "[photo]",
            };
            let mut edits = Edits::default();
            edits.arguments.insert("lang".into(), language.into());
            catalog().apply(&mut chat, source, edits);
            chat
        };
        let text = render(Some(" {{ image }} "), "中文");
        assert_eq!(text.preview, " {{ image }} ");
        assert_eq!(text.material, text.preview);
        assert!(!text.can_ask);
        let photo = render(None, "Deutsch");
        assert_eq!(photo.preview, "[photo]");
        assert!(photo.material.is_empty());
        assert!(!photo.can_ask);
        assert_eq!(photo.fields.len(), 1);
        assert_eq!(photo.fields[0].id, "param.lang");
        let recognized = render(None, "中文");
        assert_eq!(recognized.preview, "OCR [Clipboard] Q");
        assert_eq!(recognized.material, "OCR\nRead on send");
        assert!(recognized.can_ask);
    }

    #[test]
    fn missing_field_labels_do_not_select_a_branch() {
        let mut chat = Chat {
            body: r#"{{ text or "default" }} / {{ text }} / {% if image %}photo{% else %}none{% endif %}"#.into(),
            ..Chat::default()
        };
        let source = Source {
            text: None,
            app: None,
            url: None,
            ocr: None,
            can_recognize: false,
            image_label: "",
        };
        catalog().apply(&mut chat, source, Edits::default());
        assert_eq!(chat.preview, "default / [Enter Input] / none");
    }

    #[test]
    fn multi_image_preview_keeps_group_in_place_and_never_reads_clipboard() {
        let mut chat = Chat {
            body: "{{app}} {{image}} {{clipboard}}".into(),
            images: vec![
                Picture {
                    key: 1,
                    title: String::new(),
                    png: None
                };
                2
            ],
            ..Chat::default()
        };
        let source = Source {
            text: None,
            app: None,
            url: None,
            ocr: Some("text"),
            can_recognize: false,
            image_label: "[2 images]",
        };
        catalog().apply(&mut chat, source, Edits::default());
        assert_eq!(chat.preview, "[Enter App] [2 images] [Clipboard]");
        assert_eq!(chat.images.len(), 2);
        assert_eq!(chat.templates.len(), 2);
        assert_eq!(chat.templates[1].id, "pic");
    }
}
