use super::*;
use gpui_component::{
    Disableable,
    input::Textarea,
    resizable::{resizable_panel, v_resizable},
};

const TRIAL_HEIGHT: Pixels = px(168.);
const TRIAL_MIN: Pixels = px(106.);
const EDIT_MIN: Pixels = px(164.);

impl Actions {
    fn pick_image(&mut self, cx: &mut Context<Self>) {
        let path = Self::pick_file(t!("editor.pick").into_owned(), cx);
        self.load_image(
            async move {
                let Some(path) = path.await else {
                    return Ok(None);
                };
                let bytes = std::fs::read(&path)?;
                let format = image_mime(&path, &bytes)
                    .and_then(ImageFormat::from_mime_type)
                    .with_context(|| t!("editor.invalid").into_owned())?;
                Ok(Some(Image::from_bytes(format, bytes)))
            },
            cx,
        );
    }

    fn load_image(
        &mut self,
        source: impl Future<Output = anyhow::Result<Option<Image>>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let renderer = cx.svg_renderer();
        let load = cx.background_spawn(async move {
            let Some(image) = source.await? else {
                return Ok(None);
            };
            let preview = image
                .to_image_data(renderer)
                .map_err(|_| anyhow::anyhow!("{}", t!("editor.invalid")))?;
            let input = Content::Image {
                bytes: Arc::new(image.bytes),
                mime: image.format.mime_type(),
            };
            Ok::<_, anyhow::Error>(Some((input, preview)))
        });
        self.loading_image = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_image = None;
                match result {
                    Ok(Some(image)) => {
                        this.clear_image(cx);
                        this.image = Some(image);
                        this.error = None;
                    }
                    Ok(None) => {}
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn clear_image(&mut self, cx: &mut Context<Self>) {
        self.loading_image = None;
        if let Some((_, preview)) = self.image.take() {
            cx.drop_image(preview, None);
        }
    }

    fn run(&mut self, input: Content, cx: &mut Context<Self>) {
        if self.loading_image.is_some() {
            return;
        }
        match self.begin(cx) {
            Some(Draft::Preset(id, _)) => {
                let (s, slot) = *id;
                let script = cx.global::<Catalog>().scripts[s].clone();
                self.run_trial(s, slot, script, input, cx);
            }
            Some(Draft::Source(_)) => self.run_source(input, cx),
            _ => {}
        }
    }

    pub(super) fn apply_settings(&self, s: usize, script: &mut Script, cx: &App) {
        for draft in self.pending.iter().chain(&self.draft) {
            if let Draft::Settings {
                script: index,
                fields,
            } = draft
                && *index == s
            {
                fields.read(cx).apply(
                    &script.meta.settings,
                    &mut script.settings,
                    &mut script.credentials,
                    cx,
                );
            }
        }
    }

    // Trial runs share the current form values, without committing them to the catalog.
    pub(super) fn run_trial(
        &self,
        s: usize,
        slot: Slot,
        mut script: Script,
        input: Content,
        cx: &mut App,
    ) {
        self.apply_settings(s, &mut script, cx);
        let index = slot.index(&script).unwrap_or(script.actions.len());
        let action = self
            .pending
            .iter()
            .chain(&self.draft)
            .find_map(|draft| match draft {
                Draft::Preset(id, Some(p)) if *id == (s, slot) => Some(p.action(&script, slot, cx)),
                _ => None,
            })
            .or_else(|| {
                script
                    .actions
                    .get(index)
                    .or_else(|| script.actions.first())
                    .cloned()
            })
            .unwrap_or_default();
        result::open(
            script.invocation(index, Some(action)),
            input,
            result::options(None, cx),
            cx,
        );
    }

    pub(super) fn with_trial(
        &mut self,
        content: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trial = self.trial(window, cx);
        container_query(move |size, _, _| {
            let max_trial = (size.height - EDIT_MIN).max(TRIAL_MIN);
            v_resizable("action-split")
                .child(
                    resizable_panel()
                        .size_range(EDIT_MIN..Pixels::MAX)
                        .child(content),
                )
                .child(
                    resizable_panel()
                        .size(TRIAL_HEIGHT)
                        .size_range(TRIAL_MIN..max_trial)
                        .fixed()
                        .child(trial),
                )
        })
        .into_any_element()
    }

    fn trial(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let sample = self
            .sample
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .soft_wrap(true)
                        .placeholder(t!("actions.sample").into_owned())
                })
            })
            .clone();
        let input = if let Some((_, preview)) = &self.image {
            img(preview.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            let view = cx.weak_entity();
            Textarea::new(&sample)
                .h(relative(1.))
                .appearance(false)
                .aria_label(t!("actions.trial").into_owned())
                .on_paste(move |item, _, cx| {
                    for entry in item.entries() {
                        if let ClipboardEntry::Image(image) = entry {
                            return view
                                .update(cx, |this, cx| {
                                    this.load_image(
                                        std::future::ready(Ok(Some(image.clone()))),
                                        cx,
                                    );
                                })
                                .is_ok();
                        }
                    }
                    false
                })
                .into_any_element()
        };
        let toolbar = h_flex()
            .flex_none()
            .px_4()
            .py_1p5()
            .gap_2()
            .bg(cx.theme().group_box)
            .child(
                Icon::new(IconName::FlaskConical)
                    .size(theme::ICON)
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(t!("actions.trial").into_owned()),
            )
            .child(icon_button(
                "image",
                IconName::FileImage,
                t!("editor.pick").into_owned(),
                cx.listener(|this, _, _, cx| this.pick_image(cx)),
            ))
            .when(self.image.is_some(), |row| {
                row.child(icon_button(
                    "clear-image",
                    IconName::X,
                    t!("global.dismiss").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.clear_image(cx);
                        cx.notify();
                    }),
                ))
            })
            .child(
                Button::new("run")
                    .disabled(self.busy() || self.loading_image.is_some())
                    .loading(self.loading_image.is_some())
                    .small()
                    .icon(IconName::Play)
                    .label(t!("actions.run").into_owned())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let input = if let Some((input, _)) = &this.image {
                            input.clone()
                        } else {
                            Content::Text(sample.read(cx).value().as_ref().into())
                        };
                        this.run(input, cx);
                    })),
            );
        v_flex().size_full().child(toolbar).child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px_3()
                .py_2()
                .child(input),
        )
    }
}
