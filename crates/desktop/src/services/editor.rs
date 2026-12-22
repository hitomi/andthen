use super::*;

pub(super) struct ModelDraft {
    pub(super) id: String,
    pub(super) name: Entity<InputState>,
    pub(super) context: Entity<InputState>,
    pub(super) direct: Option<String>,
    pub(super) images: usize,
    pub(super) multi: usize,
}

pub(super) struct Draft {
    // A native quit can arrive outside a GPUI borrow. The application sees
    // the editor's lifetime even when the settings window isn't key.
    _activity: Option<andthen_application::pages::delivery::media::Activity>,
    pub(super) token: String,
    pub(super) initial: Service,
    pub(super) name: Entity<InputState>,
    pub(super) address: Entity<InputState>,
    pub(super) key: Entity<InputState>,
    pub(super) remove_key: bool,
    pub(super) models: Vec<ModelDraft>,
    pub(super) original_endpoint: String,
    pub(super) endpoint: String,
    pub(super) scroll: ScrollHandle,
    checked_address: String,
}

fn input(
    text: &str,
    hint: &'static str,
    masked: bool,
    w: &mut Window,
    cx: &mut Context<Services>,
) -> Entity<InputState> {
    let field = cx.new(|cx| {
        InputState::new(w, cx)
            .default_value(text.to_owned())
            .placeholder(hint)
            .masked(masked)
    });
    cx.subscribe_in(&field, w, |s, field, event: &InputEvent, w, cx| {
        if s.draft.is_none() || field.read(cx).is_composing() {
            return;
        }
        match event {
            InputEvent::Change => {
                s.message.clear();
                if let Some(d) = s.draft.as_mut()
                    && *field == d.address
                {
                    d.verify(w, cx)
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => s.save(w, cx),
            _ => {}
        }
    })
    .detach();
    field
}

fn model_hint(address: &str) -> &'static str {
    match address.trim() {
        OLLAMA => label(
            "本机模型名，如 qwen3.5:0.8b",
            "Local model, e.g. qwen3.5:0.8b",
        ),
        OPENROUTER => label("提供方/模型名", "provider/model"),
        _ => label("服务提供的模型名", "Provider's model ID"),
    }
}

impl ModelDraft {
    fn new(model: &Model, address: &str, w: &mut Window, cx: &mut Context<Services>) -> Self {
        Self {
            id: model.id.clone(),
            name: input(&model.name, model_hint(address), false, w, cx),
            context: input(
                &model.context_characters.to_string(),
                "128000",
                false,
                w,
                cx,
            ),
            direct: model.direct_answers.clone(),
            images: model.max_images,
            multi: if model.max_images > 1 {
                model.max_images
            } else {
                8
            },
        }
    }
}

impl Draft {
    pub(super) fn new(
        initial: Service,
        original_endpoint: String,
        w: &mut Window,
        cx: &mut Context<Services>,
    ) -> Self {
        let name = input(&initial.name, label("工作室", "Studio"), false, w, cx);
        let address = input(&initial.address, "https://example.org/v1", false, w, cx);
        let models = initial
            .models
            .iter()
            .map(|m| ModelDraft::new(m, &initial.address, w, cx))
            .collect::<Vec<_>>();
        let mut draft = Self {
            _activity: andthen_application::workspace::DesktopWorkspace::library()
                .map(|l| l.begin_transfer()),
            token: token(),
            name,
            address,
            models,
            key: input("", "", true, w, cx),
            remove_key: false,
            checked_address: initial.address.clone(),
            endpoint: original_endpoint.clone(),
            original_endpoint,
            initial,
            scroll: ScrollHandle::new(),
        };
        if draft.endpoint.is_empty() && !draft.checked_address.is_empty() {
            draft.check_address();
        }
        draft.update_hints(w, cx);
        let first = if draft.initial.id.is_empty() && !draft.initial.name.is_empty() {
            if draft.initial.address == OLLAMA {
                draft.models.first().map(|m| &m.name)
            } else {
                Some(&draft.key)
            }
        } else {
            None
        };
        w.focus(&first.unwrap_or(&draft.name).focus_handle(cx), cx);
        draft
    }

    pub(super) fn add_model(&mut self, w: &mut Window, cx: &mut Context<Services>) {
        let field = ModelDraft::new(&Model::default(), &self.checked_address, w, cx);
        w.focus(&field.name.focus_handle(cx), cx);
        self.models.push(field);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn focused_input(&self, w: &Window, cx: &App) -> Option<Entity<InputState>> {
        [&self.name, &self.address]
            .into_iter()
            .chain((!self.remove_key && !self.endpoint.is_empty()).then_some(&self.key))
            .chain(self.models.iter().flat_map(|m| [&m.name, &m.context]))
            .find(|field| field.focus_handle(cx).is_focused(w))
            .cloned()
    }

    pub(super) fn dirty(&self, cx: &App) -> bool {
        self.remove_key
            || !self.key.read(cx).value().is_empty()
            || self.initial.name != self.name.read(cx).value().as_str()
            || self.initial.address != self.address.read(cx).value().as_str()
            || self.initial.models.len() != self.models.len()
            || self.models.iter().zip(&self.initial.models).any(|(a, b)| {
                a.id != b.id
                    || a.images != b.max_images
                    || a.direct != b.direct_answers
                    || a.name.read(cx).value().as_str() != b.name
                    || a.context.read(cx).value().as_str() != b.context_characters.to_string()
            })
    }

    fn check_address(&mut self) {
        self.endpoint = endpoint(&self.checked_address).unwrap_or_default();
    }

    fn verify(&mut self, w: &mut Window, cx: &mut Context<Services>) {
        let address = self.address.read(cx).value();
        if address.as_str() == self.checked_address {
            return;
        }
        self.checked_address = address.to_string();
        self.endpoint.clear();
        self.remove_key = false;
        // Drop the undo buffer together with the key when switching destinations.
        self.key = input("", "", true, w, cx);
        if !self.checked_address.trim().is_empty() {
            self.check_address();
        }
        self.update_hints(w, cx);
    }

    pub(super) fn update_hints(&self, w: &mut Window, cx: &mut Context<Services>) {
        let key_hint = if !self.endpoint.is_empty() && self.original_endpoint == self.endpoint {
            label(
                "留空保留同一地址的密钥",
                "Leave blank to keep this endpoint’s key",
            )
        } else {
            match self.checked_address.trim() {
                OLLAMA => label("本机服务可留空", "Optional for local services"),
                OPENROUTER => label("输入 OpenRouter API Key", "Enter your OpenRouter API key"),
                _ => label(
                    "无认证服务可留空",
                    "Optional if authentication is not required",
                ),
            }
        };
        self.key
            .update(cx, |field, cx| field.set_placeholder(key_hint, w, cx));
        for model in &self.models {
            model.name.update(cx, |field, cx| {
                field.set_placeholder(model_hint(&self.checked_address), w, cx)
            });
        }
    }

    pub(super) fn submission(
        &self,
        w: &mut Window,
        cx: &mut Context<Services>,
    ) -> Result<Edit, String> {
        let name = self.name.read(cx).value();
        let address = self.address.read(cx).value();
        if name.trim().is_empty() {
            w.focus(&self.name.focus_handle(cx), cx);
            return Err(label("请输入服务名称。", "Enter a service name.").into());
        }
        if self.endpoint.is_empty() || self.checked_address != address.as_str() {
            w.focus(&self.address.focus_handle(cx), cx);
            return Err(label(
                "请使用 HTTPS 或本地回环地址。",
                "Use HTTPS or a loopback address.",
            )
            .into());
        }
        let mut models = Vec::new();
        for (index, m) in self.models.iter().enumerate() {
            let n = index + 1;
            let model_name = m.name.read(cx).value();
            if model_name.trim().is_empty() {
                w.focus(&m.name.focus_handle(cx), cx);
                return Err(if crate::english() {
                    format!("Enter an ID for model {n}.")
                } else {
                    format!("请输入第 {n} 个模型的 ID。")
                });
            }
            let Some(limit) = m
                .context
                .read(cx)
                .value()
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|n| *n > 0)
            else {
                w.focus(&m.context.focus_handle(cx), cx);
                return Err(if crate::english() {
                    format!("Model {n} needs a positive whole number for its context limit.")
                } else {
                    format!("第 {n} 个模型的上下文字符上限必须为正整数。")
                });
            };
            models.push(Model {
                id: m.id.clone(),
                name: model_name.trim().to_owned(),
                max_images: m.images,
                context_characters: limit,
                direct_answers: m.direct.clone(),
            });
        }
        let key = self.key.read(cx).value();
        Ok(Edit {
            original: (!self.initial.id.is_empty()).then(|| self.initial.clone()),
            name: name.trim().to_owned(),
            address: address.trim().to_owned(),
            endpoint: self.endpoint.clone(),
            key: if self.remove_key {
                String::new()
            } else {
                key.trim().to_owned()
            },
            remove_key: self.remove_key,
            models,
        })
    }
}
