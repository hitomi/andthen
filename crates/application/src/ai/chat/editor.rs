//! GPUI and the result bubble project the same editor and exact stored values.
use super::draft::{Catalog, Edits, Source, Template};
use super::{Chat, Field, Session};
use crate::{
    ai::{composer::Editor, service::Book},
    editor::{
        Entry,
        menu::{option_label, stock_title},
    },
};
use andthen_core::actions::{inputs, library};

fn catalog(editor: &Editor, en: bool, choices: bool) -> Option<Catalog> {
    let b = Book::desktop()?;
    let (_, _, _, parameters) = editor.template.prompt()?;
    let local = |zh: &str, english: &str| if en { english } else { zh }.to_owned();
    let stock = library::builtin_prompts()
        .into_iter()
        .map(Entry::from)
        .collect::<Vec<_>>();
    let selector = stock.first()?.prompt()?.3.first().cloned();
    let (templates, language) = b.inventory(|items, language| {
        let templates = items
            .iter()
            .filter(|_| choices)
            .filter_map(|entry| {
                let (id, name, body, fields) = entry.prompt()?;
                let label = if en && stock.contains(entry) {
                    stock_title(name)
                } else {
                    name
                };
                Some(Template {
                    id: id.to_string().to_ascii_uppercase(),
                    label: label.into(),
                    body: body.into(),
                    parameters: inputs(body, fields.to_vec(), Some(language)),
                })
            })
            .collect();
        (templates, language.to_owned())
    })?;
    Some(Catalog {
        templates,
        language,
        parameters: parameters.to_vec(),
        free_id: super::super::archive::FREE.into(),
        free_title: local("自由提问", "Ask Anything"),
        stock_choices: ["英语", "简体中文", "日语"]
            .into_iter()
            .map(|s| (s.to_owned(), option_label(s, en).to_owned()))
            .collect(),
        stock: selector,
        labels: [
            ("text", local("输入文字", "Input Text")),
            ("image", local("图片", "Image")),
            ("input", local("问题", "Question")),
            ("ocr", local("识别文字", "Recognized Text")),
            ("clipboard", local("剪贴板文字", "Clipboard Text")),
            ("app", local("来源应用", "Source App")),
            ("url", local("网页地址", "Web Address")),
            ("language", local("目标语言", "Target Language")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
        missing: local("〔待补充%@〕", "[Enter %@]"),
        clipboard_hint: local(
            "发送时会包含当前剪贴板的纯文本。",
            "Includes the current clipboard text when you send.",
        ),
        ocr_hint: local(
            "当前图片没有可用的 OCR 文字。",
            "No OCR text available for this image.",
        ),
        clipboard: local("〔发送时读取剪贴板〕", "[Read clipboard when sending]"),
        image: local("〔图片〕", "[Image]"),
        on: local("开启", "On"),
        off: local("关闭", "Off"),
    })
}

pub(super) fn apply(s: &Session, editor: &Editor, chat: &mut Chat, en: bool) {
    chat.epoch = editor.epoch;
    if !chat.draft {
        return;
    }
    let Some((id, _, body, _)) = editor.template.prompt() else {
        return;
    };
    chat.title = editor.title(en);
    chat.template_id = id.to_string().to_ascii_uppercase();
    chat.template = if chat.template_id == super::super::archive::FREE {
        if en { "Ask Anything" } else { "自由提问" }.to_owned()
    } else {
        chat.title.clone()
    };
    chat.body = body.into();
    let batch = s.batch.borrow();
    let Some(b) = batch.as_ref() else { return };
    let Some(catalog) = catalog(editor, en, true) else {
        return;
    };
    let count = b.rows.len();
    let label = if en {
        format!("[Images · {count}]")
    } else {
        format!("〔{count} 张图片〕")
    };
    let source = Source {
        text: b.text.as_deref(),
        app: b.app.as_deref(),
        url: b.url.as_deref(),
        ocr: b.ocr.as_deref(),
        can_recognize: b.can_recognize(),
        image_label: &label,
    };
    catalog.apply(
        chat,
        source,
        Edits {
            fields: editor.fields.clone(),
            arguments: editor.arguments.clone(),
        },
    );
}

pub(in crate::ai) fn tip_fields(editor: &Editor, en: bool) -> Option<Vec<Field>> {
    let c = catalog(editor, en, false)?;
    let body = editor.template.prompt()?.2;
    Some(
        inputs(body, c.parameters.clone(), Some(&c.language))
            .into_iter()
            .map(|p| {
                let key = p.key.clone();
                let mut field = c.parameter(p, &editor.arguments);
                field.id = key;
                field
            })
            .collect(),
    )
}
