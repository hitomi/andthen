use super::*;
use crate::ui::components::form;
use gpui_component::{group_box::GroupBox, scroll::ScrollableElement, separator::Separator};

fn panel(id: EntityId, group: Option<GroupBox>) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .children(group)
        .overflow_y_scrollbar()
        .id(("edit-action", id))
        .into_any_element()
}

pub(super) fn settings(fields: &Entity<Fields>, cx: &App) -> AnyElement {
    let settings = form::group("script-settings", cx)
        .child(fields.clone())
        .child(
            div()
                .px_4()
                .pb_3()
                .type_style(theme::DESCRIPTION)
                .text_color(cx.theme().muted_foreground)
                .child(t!("actions.shared").into_owned()),
        );
    panel(fields.entity_id(), Some(settings))
}

impl Preset {
    pub(super) fn new((s, index): Id, window: &mut Window, cx: &mut Context<Actions>) -> Self {
        let preset = cx.update_global::<Catalog, _>(|catalog, cx| {
            let script = &catalog.scripts[s];
            let empty = Action::default();
            let action = script.actions.get(index).unwrap_or(&empty);
            let original = action.name.text();
            let name = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(t!("actions.name").into_owned())
                    .default_value(original.clone())
            });
            Self {
                original,
                name,
                params: cx.new(|cx| {
                    Fields::new(
                        &script.meta.params,
                        Some(&action.params),
                        window,
                        cx,
                        move |export, values, cx| {
                            let catalog = cx.global::<Catalog>();
                            let script = &catalog.scripts[s];
                            cx.background_spawn(script.suggestions(
                                export,
                                &script.settings,
                                values,
                                &catalog.variables,
                            ))
                        },
                    )
                }),
                preserve: action
                    .preserve_breaks
                    .unwrap_or(script.meta.output.preserve_breaks),
            }
        });
        cx.subscribe(&preset.name, Actions::edited).detach();
        cx.subscribe(&preset.params, Actions::edited).detach();
        preset
    }

    pub(super) fn form(&self, script: &Script, cx: &Context<Actions>) -> AnyElement {
        let fields = !script.meta.params.is_empty();
        let markdown = script.meta.output.format == "markdown";
        let mut group = form::group("action-parameters", cx);
        if fields {
            group = group.child(self.params.clone());
        }
        if markdown {
            let toggle = form::toggle(
                "actions.preserve_breaks",
                None,
                self.preserve,
                cx.listener(|this, checked, _, cx| {
                    if let Some(Draft::Preset(_, Some(p))) = &mut this.draft {
                        p.preserve = *checked;
                        this.importing = None;
                        cx.notify();
                    }
                }),
                cx,
            );
            group = group
                .when(fields, |d| {
                    d.child(
                        Separator::horizontal()
                            .color(theme::settings::divider(cx))
                            .mx_4(),
                    )
                })
                .child(form::rows([toggle], cx));
        }
        panel(
            self.params.entity_id(),
            (fields || markdown).then_some(group),
        )
    }

    pub(super) fn action(&self, (s, index): Id, cx: &App) -> Action {
        let script = &cx.global::<Catalog>().scripts[s];
        let saved = script.actions.get(index);
        let name = self.name.read(cx).value();
        let name = name.trim();
        let params = self.params.read(cx).values(cx);
        Action {
            name: match saved {
                _ if name.is_empty() => script.meta.name.clone(),
                Some(old) if self.original == name => old.name.clone(),
                _ => Localized::Text(name.to_owned()),
            },
            params: match saved {
                Some(old) if *old.params == params => old.params.clone(),
                _ => Arc::new(params),
            },
            preserve_breaks: (self.preserve != script.meta.output.preserve_breaks)
                .then_some(self.preserve),
        }
    }
}

impl Actions {
    pub(super) fn open_settings(&mut self, s: usize, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.draft, Some(Draft::Settings { script, .. }) if script == s)
            || self.saving_script(s, cx)
        {
            return;
        }
        let fields = cx.update_global::<Catalog, _>(|catalog, cx| {
            let script = &catalog.scripts[s];
            cx.new(|cx| {
                Fields::new(
                    &script.meta.settings,
                    Some(&script.settings),
                    window,
                    cx,
                    move |export, values, cx| {
                        let catalog = cx.global::<Catalog>();
                        cx.background_spawn(catalog.scripts[s].suggestions(
                            export,
                            values,
                            &Values::new(),
                            &catalog.variables,
                        ))
                    },
                )
            })
        });
        cx.subscribe(&fields, Self::edited).detach();
        self.select(Some(Draft::Settings { script: s, fields }), cx);
    }

    pub(super) fn open_preset(&mut self, id: Id, cx: &mut Context<Self>) {
        if !self.selected_preset(id) && !self.saving_script(id.0, cx) {
            self.select(Some(Draft::Preset(id, None)), cx);
        }
    }

    pub(super) fn selected_preset(&self, id: Id) -> bool {
        matches!(self.draft, Some(Draft::Preset(current, _)) if current == id)
    }

    pub(super) fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Draft::Preset((script, index), Some(preset))) = &mut self.draft else {
            return;
        };
        self.importing = None;
        *index = cx.global::<Catalog>().scripts[*script].actions.len();
        let name = &preset.name;
        let copy = t!(
            "actions.copy_name",
            name = name.read(cx).value().to_string()
        );
        name.update(cx, |name, cx| name.set_value(copy.into_owned(), window, cx));
        cx.notify();
    }
}
