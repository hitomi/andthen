use super::*;
use crate::{
    clipboard,
    ui::{
        components::{icon_button, icon_menu},
        pin,
        theme::Typography,
        viewer::{TextDisplay, preserve_breaks},
    },
};
use gpui_component::{
    ActiveTheme, Disableable, Selectable, h_flex, label::Label, scroll::ScrollableElement,
    spinner::Spinner, text::TextViewState, v_flex,
};
use serde_json::Value;

const ERROR_HEIGHT: Pixels = px(108.);

pub(super) fn open(invocation: Arc<Invocation>, input: Content, cx: &mut App) {
    let options = pin::Options {
        folded: false,
        zoom: 100,
        initial_size: Some(size(px(460.), px(360.))),
        wheel_opacity: false,
        ..cx.global::<Preferences>().pin
    };
    let view = cx.new(|_| Output {
        preserve: invocation
            .action
            .preserve_breaks
            .unwrap_or(invocation.meta.output.preserve_breaks),
        invocation,
        input,
        fields: None,
        pinned: true,
        text: String::new(),
        display: None,
        job: None,
        formatting: None,
        error: None,
    });
    let open = pin::open(view, options, cx);
    cx.spawn(async move |cx| {
        if let Err(error) = open.await {
            cx.update(|cx| crate::ui::warn(&error.to_string(), cx));
        }
    })
    .detach();
}

struct Output {
    preserve: bool,
    invocation: Arc<Invocation>,
    input: Content,
    fields: Option<Entity<Fields>>,
    pinned: bool,
    text: String,
    display: Option<TextDisplay>,
    job: Option<Task<()>>,
    formatting: Option<Task<()>>,
    error: Option<String>,
}

impl Output {
    fn reset_output(&mut self, cx: &mut Context<Self>) {
        self.formatting = None;
        self.text.clear();
        self.display = Some(if self.invocation.meta.output.format == "markdown" {
            TextDisplay::Markdown(cx.new(|cx| TextViewState::markdown("", cx)))
        } else {
            TextDisplay::Plain(ScrollHandle::new())
        });
    }

    fn refresh_markdown(&mut self, cx: &mut Context<Self>) {
        self.formatting = None;
        let Some(TextDisplay::Markdown(doc)) = &self.display else {
            return;
        };
        if !self.preserve || !self.text.contains(['\r', '\n']) {
            doc.update(cx, |doc, cx| doc.set_text(&self.text, cx));
            return;
        }

        let source = self.text.clone();
        let len = source.len();
        let doc = doc.clone();
        let formatted = cx.background_spawn(async move { preserve_breaks(&source) });
        self.formatting = Some(cx.spawn(async move |this, cx| {
            let mut text = formatted.await;
            let _ = this.update(cx, |view, cx| {
                // Toggling the option during a stream must not lose later chunks.
                text.push_str(&view.text[len..]);
                doc.update(cx, |doc, cx| doc.set_text(&text, cx));
            });
        }));
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.invocation = cx.global::<Catalog>().current(&self.invocation);
        let invocation = self.invocation.clone();
        let call = Catalog::resolve(invocation.clone(), cx);
        self.job = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await.and_then(|call| invocation.prepare(call));
            let _ = this.update_in(cx, |view, window, cx| {
                view.job = None;
                match result {
                    Ok(request) => view.submit(request, window, cx),
                    Err(error) => {
                        view.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn submit(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        // Only rebuild changed controls, keeping compatible user input.
        let defs = &request.inputs;
        let inputs = self
            .fields
            .as_ref()
            .map(|fields| fields.read(cx).values_for(defs, cx))
            .unwrap_or_default();
        if defs.is_empty() {
            self.fields = None;
        } else if self
            .fields
            .as_ref()
            .is_none_or(|fields| fields.read(cx).schema_changed(defs))
        {
            let invocation = self.invocation.clone();
            let fields = cx.new(|cx| {
                Fields::new(
                    defs,
                    &inputs,
                    None,
                    window,
                    cx,
                    move |export, values, _, cx| {
                        let invocation = cx.global::<Catalog>().current(&invocation);
                        let call = Catalog::resolve(invocation.clone(), cx);
                        let values = values.clone();
                        cx.background_spawn(async move {
                            let request = invocation.prepare(call.await?)?;
                            request.suggestions(export, &values).await
                        })
                    },
                )
            });
            cx.subscribe_in(
                &fields,
                window,
                |this, _, _: &fields::Submit, window, cx| {
                    if this.job.is_none() {
                        this.start(window, cx);
                    }
                },
            )
            .detach();
            fields.update(cx, |fields, cx| fields.focus(window, cx));
            self.fields = Some(fields);
            return cx.notify();
        }
        let format = self.invocation.meta.output.format.clone();
        let backend = cx.global::<Preferences>().ocr;
        // Backpressure a fast script without ever blocking the UI thread.
        const BATCH: usize = 64;
        let (tx, rx) = async_channel::bounded(BATCH);
        let input = self.input.clone();
        let work = cx.background_spawn(async move {
            let result = request.run(&input, &inputs, backend, tx).await?;
            Ok::<_, anyhow::Error>(match result {
                Value::Null => (None, format),
                Value::String(text) => (Some(text), format),
                value => (Some(serde_json::to_string_pretty(&value)?), "json".into()),
            })
        });
        // Dropping the window's task also cancels the in-flight JS future.
        self.job = Some(cx.spawn_in(window, async move |this, cx| {
            let mut streamed = false;
            while let Ok(mut chunk) = rx.recv().await {
                for _ in 1..BATCH {
                    let Ok(next) = rx.try_recv() else { break };
                    chunk.push_str(&next);
                }
                if chunk.is_empty() {
                    continue;
                }
                if this
                    .update(cx, |view, cx| {
                        if !streamed {
                            view.reset_output(cx);
                            streamed = true;
                        }
                        view.text.push_str(&chunk);
                        if let Some(display) = &view.display {
                            display.append(&chunk, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
                if !rx.is_empty() {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(16))
                        .await;
                }
            }
            let result = work.await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.job = None;
                match result {
                    Ok((text, format)) => {
                        if !streamed {
                            view.reset_output(cx);
                        }
                        if let Some(text) = text
                            && text != view.text
                        {
                            view.text = text;
                            if let Some(TextDisplay::Plain(scroll)) = &view.display {
                                scroll.set_offset(Point::default());
                            }
                        }
                        if !view.text.is_empty()
                            && format != "markdown"
                            && let Some(language) = code_language(&format)
                        {
                            view.display = Some(TextDisplay::Code(cx.new(|cx| {
                                inline_editor(language, window, cx).default_value(&view.text)
                            })));
                        }
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                view.refresh_markdown(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Output {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.job.is_none()
            && self.fields.is_none()
            && self.display.is_none()
            && self.error.is_none()
        {
            self.start(window, cx);
        }
        let space = cx.theme().spacing_tokens();
        let running = self.job.is_some();
        let empty = self.text.is_empty();

        let mut card = v_flex()
            .size_full()
            .overflow_hidden()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .type_style(theme::LABEL);
        let header = h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                icon(&self.invocation.meta)
                    .size(theme::ICON)
                    .text_color(cx.theme().sidebar_primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(self.invocation.action.name.text()),
            )
            .when(running, |d| d.child(Spinner::new()))
            .child(
                icon_button(
                    "keep",
                    IconName::Pin,
                    t!("actions.keep").into_owned(),
                    cx.listener(|this, _, window, cx| {
                        this.pinned = !this.pinned;
                        pin::set_on_top(window, this.pinned);
                        cx.notify();
                    }),
                )
                .selected(self.pinned),
            )
            .child(icon_button(
                "close",
                IconName::X,
                t!("window.close").into_owned(),
                |_, w, _| w.remove_window(),
            ));
        card = card.child(header);
        let mut body = v_flex().flex_1().min_h_0().px(space.md).cursor_default();
        if let Some(fields) = &self.fields {
            body = body.child(
                div()
                    .id("inputs")
                    .max_h(relative(0.6))
                    .overflow_y_scrollbar()
                    .pb_2()
                    .child(fields.clone()),
            );
        }
        if !empty && let Some(display) = &self.display {
            body = body.child(display.view(&self.text));
        } else if !running && self.error.is_none() && self.display.is_some() {
            body = body.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("actions.empty").into_owned()),
            );
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .id("run-error")
                    .max_h(ERROR_HEIGHT)
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .text_color(cx.theme().danger)
                            .child(Label::new(error.clone()).selectable(true)),
                    ),
            );
        }
        let view = cx.weak_entity();
        let footer = h_flex()
            .flex_none()
            .gap_2()
            .pl_3()
            .pr(theme::PIN_GRIP_SIZE)
            .py_2()
            .child(if running {
                icon_button(
                    "stop",
                    IconName::CircleStop,
                    t!("actions.stop").into_owned(),
                    cx.listener(|this, _, _, cx| {
                        this.job = None;
                        this.error = Some(t!("actions.stopped").into_owned());
                        this.refresh_markdown(cx);
                        cx.notify();
                    }),
                )
                .into_any_element()
            } else {
                icon_button(
                    "retry",
                    if self.fields.is_some() {
                        IconName::Play
                    } else {
                        IconName::RotateCcw
                    },
                    t!("actions.run").into_owned(),
                    cx.listener(|this, _, window, cx| {
                        this.start(window, cx);
                    }),
                )
                .into_any_element()
            })
            .when(
                self.invocation.meta.output.format == "markdown"
                    && !matches!(self.display, Some(TextDisplay::Code(_))),
                |row| {
                    row.child(
                        icon_button(
                            "preserve-breaks",
                            IconName::CornerDownLeft,
                            if !self.preserve {
                                t!("actions.preserve_breaks")
                            } else {
                                t!("actions.reflow")
                            }
                            .into_owned(),
                            cx.listener(|this, _, _, cx| {
                                this.preserve = !this.preserve;
                                this.refresh_markdown(cx);
                                cx.notify();
                            }),
                        )
                        .selected(self.preserve),
                    )
                },
            )
            .child(div().flex_1())
            .child(
                icon_button(
                    "copy",
                    IconName::Copy,
                    t!("global.copy").into_owned(),
                    cx.listener(|this, _, _, cx| clipboard::write(this.text.as_str(), cx)),
                )
                .disabled(empty),
            )
            .when(!empty, |d| {
                d.child(icon_menu(
                    "continue",
                    IconName::Zap,
                    t!("actions.continue").into_owned(),
                    move |popup, _, cx| {
                        let view = view.clone();
                        menu(popup, "text/plain", cx, move |cx| {
                            Some(Content::from(view.upgrade()?.read(cx).text.as_str()))
                        })
                    },
                ))
            });
        card.child(body).child(footer)
    }
}
