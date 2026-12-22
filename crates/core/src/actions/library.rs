//! The stock catalog and definition editor are independent of UI language.
//! Editing returns an index plan: the host keeps exact stored definitions and
//! executable source, including empty optional lists and decomposed Unicode.
use super::script;
use crate::{ActionParameter, DefaultSource, ParameterKind, whitespace};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

pub const STARTER_CODE: &str = "return input.trim()";
const BASE: u128 = 0x00000000_0000_4000_8000_000000000000;
pub(crate) const DECODE_BASE64: u128 = 0x102;
pub(crate) const FORMAT_JSON: u128 = 0x103;
const FREE_NAME: &str = "自由提问";

pub(crate) fn id(suffix: u128) -> Uuid {
    Uuid::from_u128(BASE + suffix)
}

#[derive(Serialize)]
pub struct Prompt {
    pub id: Uuid,
    pub name: &'static str,
    pub body: String,
    pub pinned: bool,
    pub parameters: Option<Vec<ActionParameter>>,
}

fn prompt(suffix: u128, name: &'static str, body: &str, pinned: bool) -> Prompt {
    Prompt {
        id: id(suffix),
        name,
        body: body.into(),
        pinned,
        parameters: None,
    }
}

#[derive(Serialize)]
struct StockScript {
    id: Uuid,
    name: &'static str,
    code: &'static str,
    enabled: bool,
}

fn builtin(suffix: u128, name: &'static str, code: &'static str) -> StockScript {
    StockScript {
        id: id(suffix),
        name,
        code,
        enabled: true,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stock {
    templates: Vec<Prompt>,
    scripts: Vec<StockScript>,
    script_toolbar: Vec<Uuid>,
    starter_code: &'static str,
    free: Prompt,
}

pub(super) fn stock() -> Stock {
    let mut translation = prompt(
        1,
        "翻译",
        "将以下内容译成{{param.language}}，保留段落和代码。只输出译文。\n{{ text or image }}",
        true,
    );
    translation.parameters = Some(vec![ActionParameter {
        id: id(0x201),
        key: "language".into(),
        label: "目标语言".into(),
        kind: ParameterKind::Choice,
        options: vec!["英语".into(), "简体中文".into(), "日语".into()],
        default_value: "简体中文".into(),
        default_source: Some(DefaultSource::TargetLanguage),
    }]);
    let starter_code = STARTER_CODE;
    Stock {
        templates: vec![
            translation,
            prompt(
                2,
                "提炼要点",
                "从以下内容提炼最多三条要点，保留关键数字。\n{{text}}",
                true,
            ),
            prompt(
                3,
                "解释报错",
                "请阅读这张截图，优先关注圈出的地方。解释报错并给出第一步排查建议。\n{{image}}",
                false,
            ),
            prompt(
                4,
                "看图回答",
                "请根据图片回答我的问题。\n{{image}}\n问题是 {{input}}",
                false,
            ),
            prompt(
                5,
                "整理截图文字",
                "按原有层级整理以下识别内容。\n{{ocr}}",
                false,
            ),
        ],
        scripts: vec![
            builtin(0x101, "Base64 编码", "return base64.encode(input)"),
            builtin(DECODE_BASE64, "Base64 解码", "return base64.decode(input)"),
            builtin(FORMAT_JSON, "整理 JSON", "return json.format(input)"),
            builtin(0x104, "压缩 JSON", "return json.compact(input)"),
            builtin(0x105, "去除首尾空白", starter_code),
        ],
        script_toolbar: vec![id(0x101), id(DECODE_BASE64)],
        starter_code,
        free: free(false, false),
    }
}

pub fn builtin_prompts() -> Vec<Prompt> {
    stock().templates
}

pub fn builtin_scripts() -> impl Iterator<Item = (Uuid, &'static str, &'static str, bool)> {
    let stock = stock();
    stock.scripts.into_iter().map(move |script| {
        (
            script.id,
            script.name,
            script.code,
            stock.script_toolbar.contains(&script.id),
        )
    })
}

pub fn free(text: bool, image: bool) -> Prompt {
    let mut parts = Vec::with_capacity(3);
    if image {
        parts.push("{{image}}");
    }
    if text {
        parts.push("{{text}}");
    }
    parts.push("{{input}}");
    prompt(0, FREE_NAME, &parts.join("\n"), false)
}

#[derive(Deserialize)]
pub struct Item {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    Order,
    Save,
    Remove,
    Validate,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Draft {
    Template {
        body: String,
        parameters: Vec<ActionParameter>,
        bound: bool,
        max_images: Option<i64>,
    },
    Script {
        blank: bool,
        code_bytes: usize,
        parameters: Vec<ActionParameter>,
    },
}

#[derive(Deserialize)]
pub struct Edit {
    pub items: Vec<Item>,
    pub verb: Operation,
    pub id: Option<Uuid>,
    pub name: Option<String>,
    pub draft: Option<Draft>,
}

#[derive(Default, Serialize)]
pub struct Plan {
    // None denotes the edited object. Other entries refer to the original list.
    pub order: Vec<Option<usize>>,
    pub name: Option<String>,
    pub failure: Option<&'static str>,
    pub script: Option<script::Issue>,
}

fn validate_prompt(
    items: &[Item],
    key: Uuid,
    name: &str,
    body: &str,
    parameters: &[ActionParameter],
    bound: bool,
    max_images: Option<i64>,
) -> Option<&'static str> {
    if name.is_empty()
        || name == FREE_NAME
        || items
            .iter()
            .any(|v| v.id != key && v.name.nfc().eq(name.nfc()))
    {
        return Some("name");
    }
    if ActionParameter::validate(parameters).is_err() {
        return Some("parameters");
    }
    let Some(image) = crate::intelligence::template_image_field(body, parameters) else {
        return Some("syntax");
    };
    match (bound, max_images) {
        (true, None) => Some("model"),
        (true, Some(0)) if image => Some("image"),
        _ => None,
    }
}

impl Edit {
    pub fn plan(self) -> Option<Plan> {
        use Operation::*;
        let mut result = Plan::default();
        if matches!(self.verb, Order) {
            let mut indices: Vec<_> = (0..self.items.len()).collect();
            indices.sort_by_key(|i| !self.items[*i].pinned);
            result.order = indices.into_iter().map(Some).collect();
            return Some(result);
        }
        let key = self.id?;
        if matches!(self.verb, Remove) {
            result.order = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, v)| v.id != key)
                .map(|(i, _)| Some(i))
                .collect();
            if result.order.len() == self.items.len() {
                result.failure = Some("missing");
            }
            return Some(result);
        }
        let raw = self.name?;
        let name = raw.trim_matches(whitespace);
        match self.draft? {
            Draft::Template {
                body,
                parameters,
                bound,
                max_images,
            } => {
                result.failure = validate_prompt(
                    &self.items,
                    key,
                    name,
                    &body,
                    &parameters,
                    bound,
                    max_images,
                );
            }
            Draft::Script {
                blank,
                code_bytes,
                parameters,
            } => {
                let draft = script::Script {
                    id: key,
                    name: name.to_owned(),
                    blank,
                    code_bytes,
                    parameters,
                };
                let conflict = self
                    .items
                    .iter()
                    .any(|v| v.id != key && v.name.trim_matches(whitespace).nfc().eq(name.nfc()));
                result.script = script::validate_one(&draft, conflict)
                    .map(|failure| script::Issue { index: 0, failure });
            }
        }
        if result.failure.is_some() || result.script.is_some() || matches!(self.verb, Validate) {
            return Some(result);
        }
        result.name = Some(name.to_owned());
        result.order = (0..self.items.len()).map(Some).collect();
        if let Some(index) = self.items.iter().position(|v| v.id == key) {
            result.order[index] = None;
        } else {
            result.order.push(None);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn edit(data: serde_json::Value) -> Plan {
        serde_json::from_value::<Edit>(data)
            .unwrap()
            .plan()
            .unwrap()
    }

    #[test]
    fn stock_matches_the_persisted_keys() {
        let catalog = stock();
        assert_eq!(catalog.templates[0].id, id(1));
        assert_eq!(catalog.script_toolbar, [id(0x101), id(0x102)]);
        assert_eq!(catalog.scripts[2].id, super::super::FORMAT_JSON);
        assert_eq!(catalog.scripts[3].id, super::super::COMPACT_JSON);
        assert_eq!(free(true, true).body, "{{image}}\n{{text}}\n{{input}}");
    }

    #[test]
    fn pinned_items_come_first_without_reordering_either_group() {
        let result = edit(json!({
            "verb":"order",
            "items":[
                {"id":id(4),"name":"first"},
                {"id":id(1),"name":"renamed","pinned":true},
                {"id":id(3),"name":"third"},
                {"id":id(2),"name":"fourth","pinned":true}
            ]
        }));
        assert_eq!(result.order, [Some(1), Some(3), Some(0), Some(2)]);
    }

    #[test]
    fn updates_keep_source_indices_and_original_unicode() {
        let mut input = json!({"verb":"save","id":id(2),"name":"  e\u{301}  ",
            "items":[{"id":id(2),"name":"before"},{"id":id(1),"name":"second"}],
            "draft":{"kind":"template","body":"{{image}}","parameters":[],"bound":true,"maxImages":0}});
        assert_eq!(edit(input.clone()).failure, Some("image"));
        input["draft"]["maxImages"] = json!(1);
        let result = edit(input.clone());
        assert_eq!(result.order, [None, Some(1)]);
        assert_eq!(result.name.as_deref(), Some("e\u{301}"));
        input["draft"] = json!({"kind":"script","codeBytes":3,"blank":false,"parameters":[]});
        input["items"][1]["name"] = json!("é");
        assert_eq!(
            edit(input.clone()).script.unwrap().failure,
            script::Failure::DuplicateName
        );
        input["verb"] = json!("remove");
        assert_eq!(edit(input).order, [Some(1)]);
    }
}
