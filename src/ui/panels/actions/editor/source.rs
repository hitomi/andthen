use super::*;
use gpui_component::input::Editor;

const EXAMPLE: &str = "export default ({ input }) => input.text.trim()";

pub(super) fn editor(body: &Entity<EditorState>, cx: &App) -> Div {
    v_flex()
        .size_full()
        .child(
            div().flex_1().min_h_0().overflow_hidden().child(
                Editor::new(body)
                    .h(relative(1.))
                    .appearance(false)
                    .aria_label(t!("actions.source").into_owned()),
            ),
        )
        .child(
            div()
                .px_4()
                .py_2()
                .type_style(theme::DESCRIPTION)
                .text_color(cx.theme().muted_foreground)
                .child(t!("actions.script_hint").into_owned()),
        )
}

impl Source {
    pub(super) fn unchanged(&self, cx: &App) -> Option<usize> {
        self.script.filter(|&s| {
            cx.global::<Catalog>().scripts[s].source.as_ref() == self.body.read(cx).value().as_ref()
        })
    }

    fn load(
        &self,
        name: String,
        cx: &App,
    ) -> impl Future<Output = anyhow::Result<Option<(usize, Script)>>> + use<> {
        let code = self.body.read(cx).value();
        let previous = self.script.map(|s| cx.global::<Catalog>().scripts[s].id);
        let renamed = name != self.original;
        let cx = cx.to_async();
        async move {
            let mut script = Script::load(name.clone(), code.to_string()).await?;
            Ok(cx.read_global::<Catalog, _>(|catalog, _| {
                // A saved script may have moved or been removed while evaluating JS.
                let index = if let Some(old) = previous {
                    let i = catalog.scripts.iter().position(|s| s.id == old)?;
                    script.replace(&catalog.scripts[i]);
                    i
                } else {
                    catalog.scripts.len()
                };
                if renamed {
                    script.meta.name = Localized::Text(name);
                }
                Some((index, script))
            }))
        }
    }
}

impl Actions {
    pub(super) fn import_script(&mut self, window: &Window, cx: &mut Context<Self>) {
        let path = Self::pick_file(t!("actions.import").into_owned(), cx);
        let read = cx.background_spawn(async move {
            let path = path.await?;
            let name = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            Some((name, std::fs::read_to_string(path)))
        });
        self.importing = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.importing = None;
                match result {
                    Some((name, Ok(source))) => this.open_source(None, name, source, window, cx),
                    Some((_, Err(error))) => {
                        this.error = Some(error.to_string());
                        cx.notify();
                    }
                    None => {}
                }
            });
        }));
    }

    pub(super) fn edit_script(&mut self, s: usize, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.draft, Some(Draft::Source(d)) if d.script == Some(s))
            || self.resume(|d| matches!(d, Draft::Source(d) if d.script == Some(s)), cx)
        {
            return;
        }
        let script = &cx.global::<Catalog>().scripts[s];
        self.open_source(
            Some(s),
            script.meta.name.text(),
            script.source.to_string(),
            window,
            cx,
        );
    }

    pub(super) fn new_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_source(
            None,
            t!("actions.new_script").into_owned(),
            EXAMPLE.into(),
            window,
            cx,
        );
    }

    pub(super) fn open_source(
        &mut self,
        s: Option<usize>,
        original: String,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("actions.script_name").into_owned())
                .default_value(original.clone())
        });
        let body = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("javascript")
                .soft_wrap(true)
                .default_value(source)
        });
        cx.subscribe(&name, Self::edited).detach();
        cx.subscribe(&body, Self::edited).detach();
        self.select(
            Some(Draft::Source(Source {
                script: s,
                original,
                name,
                body,
            })),
            cx,
        );
    }

    pub(super) fn save_source(&mut self, cx: &mut Context<Self>) {
        let Some(Draft::Source(draft)) = &self.draft else {
            return;
        };
        let name = draft.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            self.error = Some(t!("actions.required").into_owned());
            return;
        }
        if let Some(s) = draft.unchanged(cx) {
            let mut catalog = cx.global::<Catalog>().clone();
            catalog.scripts[s].meta.name = Localized::Text(name.clone());
            if catalog.commit(cx) {
                self.saved(draft.body.entity_id(), Some((s, name)), cx);
            }
            return;
        }
        let editor = draft.body.entity_id();
        let load = draft.load(name.clone(), cx);
        self.saving.insert(editor);
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&editor);
                cx.notify();
                let (index, script) = match result {
                    Ok(Some(saved)) => saved,
                    Ok(None) => return,
                    Err(error) => {
                        if this.draft.as_ref().and_then(Draft::editor) == Some(editor) {
                            this.error = Some(error.to_string());
                        } else {
                            crate::ui::warn(&error.to_string(), cx);
                        }
                        return;
                    }
                };
                let mut catalog = cx.global::<Catalog>().clone();
                if index == catalog.scripts.len() {
                    catalog.scripts.push(script);
                } else {
                    let old = &catalog.scripts[index];
                    let empty = Values::new();
                    let conflict =
                        this.pending
                            .iter()
                            .chain(&this.draft)
                            .any(|draft| match draft {
                                Draft::Settings { script: s, fields } if *s == index => fields
                                    .read(cx)
                                    .would_lose_edits(&old.settings, &script.meta.settings, cx),
                                Draft::Preset((s, i), Some(p)) if *s == index => {
                                    let saved = i
                                        .index(old)
                                        .and_then(|index| old.actions.get(index))
                                        .map_or(&empty, |a| a.params.as_ref());
                                    p.params.read(cx).would_lose_edits(
                                        saved,
                                        &script.meta.params,
                                        cx,
                                    )
                                }
                                _ => false,
                            });
                    if conflict {
                        this.error = Some(t!("actions.unsaved_fields").into_owned());
                        return;
                    }
                    catalog.scripts[index] = script;
                }
                if catalog.commit(cx) {
                    this.saved(editor, Some((index, name)), cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn run_source(&mut self, input: Content, cx: &mut Context<Self>) {
        let Some(Draft::Source(draft)) = &self.draft else {
            return;
        };
        let slot = draft
            .script
            .and_then(|s| self.selected.get(&cx.global::<Catalog>().scripts[s].id))
            .copied()
            .unwrap_or(Slot::Saved(Uuid::nil()));
        if let Some(s) = draft.unchanged(cx) {
            let script = cx.global::<Catalog>().scripts[s].clone();
            return self.run_trial(s, slot, script, input, cx);
        }
        let name = draft.name.read(cx).value();
        let name = if name.trim().is_empty() {
            draft.original.clone()
        } else {
            name.trim().to_owned()
        };
        let load = draft.load(name, cx);
        self.trial = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.trial = None;
                cx.notify();
                match result {
                    Ok(None) => {}
                    Ok(Some((s, script))) => this.run_trial(s, slot, script, input, cx),
                    Err(error) => this.error = Some(error.to_string()),
                }
            });
        }));
    }
}
