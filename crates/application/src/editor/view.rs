use super::*;
use andthen_core::{ParameterIssue, intelligence::template_preview};

#[derive(Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub shortcut: String,
    pub script: bool,
    pub enabled: bool,
    pub pinned: bool,
    pub parameters: usize,
}
pub struct Field {
    pub key: String,
    pub label: String,
    pub value: String,
    pub options: Vec<(String, String)>,
}

#[derive(Default)]
pub struct View {
    pub items: Vec<Action>,
    pub definitions: Vec<ActionParameter>,
    pub fields: Vec<Field>,
    pub targets: Vec<(String, String)>,
    pub model: String,
    pub preview: String,
    pub parameter_issue: String,
    pub variables: Vec<String>,
    pub id: String,
    pub name: String,
    pub body: String,
    pub input: String,
    pub output: Option<String>,
    pub script_state: Option<String>,
    pub can_restore: bool,
    pub issue: String,
    pub dirty: bool,
    pub enabled: bool,
    pub script: bool,
    pub saved: bool,
    pub running: bool,
    pub pinned: bool,
}

pub(crate) fn parameter_issue(
    issue: ParameterIssue,
    fields: &[ActionParameter],
    english: bool,
) -> String {
    use ParameterIssue::*;
    let label = |i: usize| fields.get(i).map_or("", |field| field.label.as_str());
    let text = |zh: &'static str, en: &'static str| if english { en } else { zh };
    match issue {
        Duplicate => text("参数标识不能重复。", "Parameter keys must be unique."),
        MissingLabel => text("请填写参数名称。", "Enter a parameter name."),
        InvalidKey => text(
            "参数标识请使用英文字母、数字和下划线，不能以数字开头。",
            "Use letters, digits and underscores. Start with a letter or underscore.",
        ),
        InvalidOptions => text(
            "请填写不重复的选项，并选择默认值。",
            "Enter unique choices and choose a default.",
        ),
        InvalidDefault => text("请选择开关默认值。", "Choose a default for the switch."),
        InvalidChoice(i) => {
            return if english {
                format!("Choose {} again.", label(i))
            } else {
                format!("请重新选择「{}」。", label(i))
            };
        }
        InvalidToggle(i) => {
            return if english {
                format!("Reset {}.", label(i))
            } else {
                format!("请重新设置「{}」。", label(i))
            };
        }
        Required(i) => {
            return if english {
                format!("Enter {}.", label(i))
            } else {
                format!("请填写「{}」。", label(i))
            };
        }
        UnknownOverride => text(
            "参数已变更，请重新选择。",
            "Parameters changed. Select them again.",
        ),
    }
    .into()
}

impl Catalog {
    pub(super) fn stale(&self, script: bool) -> &'static str {
        if script {
            self.text(
                "此脚本已在其他窗口更新或删除，请重新选择。",
                "This script changed in another window. Select it again.",
            )
        } else {
            self.text(
                "模板已更新或删除，请重新选择。",
                "This template changed or was deleted. Select it again.",
            )
        }
    }

    pub(super) fn field_issue(&self, issue: ParameterIssue, fields: &[ActionParameter]) -> String {
        parameter_issue(issue, fields, self.english)
    }

    fn example(&self, entry: &Entry, arguments: &Values) -> Result<String, String> {
        let Body::Prompt { body, .. } = &entry.body else {
            return Ok(String::new());
        };
        let fields = entry.inputs(Some(&self.language));
        let placeholder = |name: &str| {
            if self.english {
                format!("[Enter {name}]")
            } else {
                format!("〔待补充{name}〕")
            }
        };
        // The draft keeps trial values while the user rewrites the prompt.
        // A removed parameter must stop affecting its sample immediately.
        let overrides = fields
            .iter()
            .filter_map(|f| arguments.get_key_value(&f.key))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let arguments = ActionParameter::values(&fields, &overrides, Some(&placeholder))
            .map_err(|problem| self.field_issue(problem, &fields))?;
        let preview = |text: bool, image: bool| {
            let mut values: Values = [
                ("input", self.text("如何裁切？", "How do I crop this?")),
                ("app", "Safari"),
                ("url", "https://example.org/"),
                ("clipboard", self.text("日落 18:25", "Sunset 18:25")),
                ("language", self.language.as_str()),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
            if text {
                values.insert("text".into(), "A morning by the sea.".into());
            }
            let image_label = if image {
                values.insert("ocr".into(), self.text("沿海步道", "Coastal path").into());
                self.text("〔1 张图片〕", "[Images · 1]")
            } else {
                ""
            };
            template_preview(body, entry.fields(), values, arguments.clone(), image_label)
        };
        // Never seed a photo with sample text. Try mixed input only when
        // both separate examples lack a required field.
        match (preview(true, false), preview(false, true)) {
            (Ok(text), Ok(image)) if text != image => Ok(format!(
                "{}\n{text}\n\n{}\n{image}",
                self.text("文字示例", "Text sample"),
                self.text("图片示例", "Image sample")
            )),
            (Err(("missing", _)), Err(("missing", _))) => preview(true, true),
            (Err(("missing", _)), result) | (result, Err(("missing", _))) => result,
            (Err(error), _) | (_, Err(error)) => Err(error),
            (Ok(text), Ok(_)) => Ok(text),
        }
        .map_err(|(issue, key)| match issue {
            "braces" => self
                .text(
                    "请检查变量括号和条件分支是否完整。",
                    "Check variable braces and condition blocks.",
                )
                .into(),
            "empty" => self
                .text("请插入至少一个变量。", "Insert at least one variable.")
                .into(),
            "images" => self
                .text(
                    "每次只能插入一组图片，图片按所选顺序发送。",
                    "Each request can include one group of images, in selection order.",
                )
                .into(),
            "unknown" if self.english => format!("Unknown variable {{{{{key}}}}}."),
            "unknown" => format!("未知变量 {{{{{key}}}}}。"),
            "parameter" => self
                .text("请检查模板参数。", "Check the template parameters.")
                .into(),
            _ => self
                .text(
                    "请检查模板语法、变量和条件分支。",
                    "Check the template syntax, variables and conditions.",
                )
                .into(),
        })
    }

    pub(super) fn plan(
        &self,
        entry: &Entry,
        verb: library::Operation,
    ) -> Result<library::Plan, String> {
        use library::{Draft, Edit, Item};
        use script::Failure;
        let parameters = entry.parameters.clone().unwrap_or_default();
        let draft = match &entry.body {
            Body::Prompt { body, model, .. } => Draft::Template {
                body: body.clone(),
                parameters,
                bound: model.is_some(),
                max_images: model.and_then(|id| self.target(id)).map(|v| v.max_images),
            },
            Body::Script { code, .. } => Draft::Script {
                blank: code.chars().all(|c| c.is_whitespace() || c == '\u{200b}'),
                code_bytes: code.len(),
                parameters,
            },
        };
        let items = self
            .group(entry.script())
            .iter()
            .map(|e| Item {
                id: e.id,
                name: e.name.clone(),
                pinned: e.pinned(),
            })
            .collect();
        let plan = Edit {
            items,
            verb,
            id: Some(entry.id),
            name: Some(entry.name.clone()),
            draft: Some(draft),
        }
        .plan()
        .ok_or_else(|| self.stale(entry.script()).to_owned())?;
        let field_issue = || {
            ActionParameter::validate(entry.fields())
                .err()
                .map(|issue| self.field_issue(issue, entry.fields()))
                .unwrap_or_else(|| {
                    self.text("请检查模板参数。", "Check the parameters.")
                        .into()
                })
        };
        if let Some(failure) = plan.failure {
            return Err(match failure {
                "name" => self.text("请输入未使用的模板名称。", "Enter an unused template name."),
                "syntax" => {
                    return Err(self
                        .example(entry, &Values::new())
                        .err()
                        .unwrap_or_else(|| {
                            self.text("请先修正变量", "Fix the variables first").into()
                        }));
                }
                "parameters" => return Err(field_issue()),
                "model" => self.text(
                    "指定的模型已不可用，请重新选择。",
                    "The selected model is no longer available.",
                ),
                "image" => self.text(
                    "此模型只支持文字，请选择图像模型。",
                    "Choose a model that accepts images.",
                ),
                _ => self.stale(entry.script()),
            }
            .into());
        }
        if let Some(issue) = &plan.script {
            return Err(match issue.failure {
                Failure::DuplicateId => self.text("脚本标识重复。", "Duplicate script ID."),
                Failure::MissingName => self.text("请填写脚本名称。", "Enter a script name."),
                Failure::DuplicateName => self.text(
                    "已存在同名脚本。",
                    "A script with this name already exists.",
                ),
                Failure::EmptyCode => {
                    self.text("请填写 JavaScript 正文。", "Enter JavaScript code.")
                }
                Failure::InvalidFields => return Err(field_issue()),
                Failure::TooLong => self.text("脚本超过 128 KiB。", "Script exceeds 128 KiB."),
            }
            .into());
        }
        Ok(plan)
    }

    fn action(&self, entry: &Entry) -> Action {
        let key = entry.key();
        Action {
            shortcut: crate::workspace::DesktopWorkspace::application()
                .and_then(|app| {
                    app.preferences
                        .get()
                        .map(|p| p.key_title(&key, self.english))
                })
                .unwrap_or_else(|| self.shortcuts.get(&key).cloned().unwrap_or_default()),
            pinned: self.toolbar.contains(&key),
            id: key,
            title: self.title(entry).to_owned(),
            kind: if entry.script() {
                self.text("本地脚本", "Local script")
            } else {
                "AI"
            }
            .into(),
            script: entry.script(),
            enabled: !matches!(entry.body, Body::Script { enabled: false, .. }),
            parameters: entry.inputs(None).len(),
        }
    }

    pub(super) fn fields(&self, draft: &Draft) -> Vec<Field> {
        use andthen_core::ParameterKind;
        draft
            .entry
            .inputs(Some(&self.language))
            .into_iter()
            .map(|field| {
                // Translate only the stock language selector and stock choices.
                let builtin = self.english && super::menu::language_selector(&field);
                let options = match field.kind {
                    ParameterKind::Text => Vec::new(),
                    ParameterKind::Toggle => vec![
                        ("true".into(), self.text("开启", "On").into()),
                        ("false".into(), self.text("关闭", "Off").into()),
                    ],
                    ParameterKind::Choice => field
                        .options
                        .into_iter()
                        .map(|id| {
                            let label = super::menu::option_label(&id, builtin).to_owned();
                            (id, label)
                        })
                        .collect(),
                };
                Field {
                    value: draft
                        .arguments
                        .get(&field.key)
                        .cloned()
                        .unwrap_or(field.default_value),
                    key: field.key,
                    label: if builtin {
                        "Target language".into()
                    } else {
                        field.label
                    },
                    options,
                }
            })
            .collect()
    }
}

impl Editor {
    pub(super) fn view(&self) -> View {
        let c = &self.catalog;
        let mut view = View {
            items: c
                .ordered()
                .into_iter()
                .map(|entry| c.action(entry))
                .collect(),
            issue: if self.issue.is_empty() {
                c.issue.clone()
            } else {
                self.issue.clone()
            },
            parameter_issue: self.parameter_issue.clone(),
            ..View::default()
        };
        let Some(draft) = &self.draft else {
            return view;
        };
        let entry = &draft.entry;
        view.id = entry.key();
        view.name.clone_from(&entry.name);
        view.dirty = draft.dirty();
        view.saved = c.saved(entry).is_some();
        view.pinned = c.toolbar.contains(&view.id);
        view.definitions = entry.fields().to_vec();
        view.fields = c.fields(draft);
        if !view.saved {
            view.items.insert(0, c.action(entry));
        }
        match &entry.body {
            Body::Script { code, enabled } => {
                view.script = true;
                view.enabled = *enabled;
                view.variables = entry
                    .fields()
                    .iter()
                    .map(ActionParameter::script_expression)
                    .collect();
                view.body.clone_from(code);
                view.input.clone_from(&draft.input);
                view.output = draft.output().map(str::to_owned);
                view.running = draft.running();
                view.script_state = Some(draft.revision.to_string());
                view.can_restore = draft.original_input.is_some();
            }
            Body::Prompt {
                body,
                pinned,
                model,
            } => {
                view.enabled = *pinned;
                view.body.clone_from(body);
                view.variables = [
                    "text",
                    "image",
                    "input",
                    "ocr",
                    "clipboard",
                    "app",
                    "url",
                    "language",
                ]
                .into_iter()
                .map(|key| format!("{{{{{key}}}}}"))
                .chain(entry.fields().iter().map(ActionParameter::token))
                .collect();
                view.model = model.map(|id| id.to_string()).unwrap_or_default();
                view.targets.push((String::new(), c.default_label.clone()));
                view.targets.extend(
                    c.targets
                        .iter()
                        .map(|t| (t.id.to_string(), t.label.clone())),
                );
                view.preview = c
                    .example(entry, &draft.arguments)
                    .unwrap_or_else(|_| c.text("请先修正变量", "Fix the variables first").into());
                if self.issue.is_empty()
                    && let Err(error) = c.plan(entry, library::Operation::Validate)
                {
                    view.issue = error;
                }
            }
        }
        view
    }
}
