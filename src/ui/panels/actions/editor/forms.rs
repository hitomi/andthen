use super::*;
use crate::ui::components::form;
use andthen_next::actions::Credentials;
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

pub(super) fn script_fields(
    s: usize,
    preset: bool,
    draft: Option<(&Values, &Credentials)>,
    window: &mut Window,
    cx: &mut Context<Actions>,
) -> Entity<Fields> {
    let editor = cx.weak_entity();
    let fields = cx.update_global::<Catalog, _>(|catalog, cx| {
        let script = &catalog.scripts[s];
        let id = script.id;
        let defs = if preset {
            &script.meta.params
        } else {
            &script.meta.settings
        };
        let (saved, credentials) = draft.unwrap_or((&script.settings, &script.credentials));
        cx.new(|cx| {
            Fields::new(
                defs,
                saved,
                Some(credentials),
                window,
                cx,
                move |export, values, keys, cx| {
                    let catalog = cx.global::<Catalog>();
                    let Some((index, script)) = catalog
                        .scripts
                        .iter()
                        .enumerate()
                        .find(|(_, item)| item.id == id)
                    else {
                        return Task::ready(Ok(Vec::new()));
                    };
                    let mut script = script.clone();
                    let mut action = Action::default();
                    if preset {
                        if let Some(editor) = editor.upgrade() {
                            editor.read(cx).apply_settings(index, &mut script, cx);
                        }
                        action.params = Arc::new(values.clone());
                        action.credentials = keys;
                    } else {
                        script.settings = values.clone();
                        script.credentials = keys;
                    }
                    let invocation = script.invocation(0, Some(action));
                    let call = Catalog::resolve(invocation.clone(), cx);
                    cx.background_spawn(
                        async move { invocation.suggestions(export, call.await?).await },
                    )
                },
            )
        })
    });
    cx.subscribe(&fields, Actions::edited).detach();
    fields
}

impl Preset {
    pub(super) fn new(
        (s, slot): (usize, Slot),
        window: &mut Window,
        cx: &mut Context<Actions>,
    ) -> Self {
        let script = &cx.global::<Catalog>().scripts[s];
        let action = slot
            .index(script)
            .and_then(|i| script.actions.get(i))
            .cloned()
            .unwrap_or_default();
        Self::from_action(s, action, window, cx)
    }

    fn from_action(
        s: usize,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Actions>,
    ) -> Self {
        let original = action.name.text();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("actions.name").into_owned())
                .default_value(original.clone())
        });
        cx.subscribe(&name, Actions::edited).detach();
        Self {
            original,
            name,
            params: script_fields(
                s,
                true,
                Some((&action.params, &action.credentials)),
                window,
                cx,
            ),
            preserve: action.preserve_breaks.unwrap_or(
                cx.global::<Catalog>().scripts[s]
                    .meta
                    .output
                    .preserve_breaks,
            ),
        }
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

    pub(super) fn action(&self, script: &Script, slot: Slot, cx: &App) -> Action {
        let saved = slot.index(script).and_then(|i| script.actions.get(i));
        let name = self.name.read(cx).value();
        let name = name.trim();
        let mut action = saved.cloned().unwrap_or_else(|| Action {
            id: Uuid::new_v4(),
            ..Action::default()
        });
        self.params.read(cx).apply(
            &script.meta.params,
            Arc::make_mut(&mut action.params),
            &mut action.credentials,
            cx,
        );
        action.name = match saved {
            _ if name.is_empty() => script.meta.name.clone(),
            Some(old) if self.original == name => old.name.clone(),
            _ => Localized::Text(name.to_owned()),
        };
        action.preserve_breaks =
            (self.preserve != script.meta.output.preserve_breaks).then_some(self.preserve);
        action
    }
}

impl Actions {
    pub(super) fn open_settings(&mut self, s: usize, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.draft, Some(Draft::Settings { script, .. }) if script == s)
            || self.resume(
                |d| matches!(d, Draft::Settings { script, .. } if *script == s),
                cx,
            )
        {
            return;
        }
        let fields = script_fields(s, false, None, window, cx);
        self.select(Some(Draft::Settings { script: s, fields }), cx);
    }

    pub(super) fn open_preset(&mut self, id: (usize, Slot), cx: &mut Context<Self>) {
        if !self.selected_preset(id)
            && !self.resume(
                |d| matches!(d, Draft::Preset(current, _) if *current == id),
                cx,
            )
        {
            self.select(Some(Draft::Preset(id, None)), cx);
        }
    }

    pub(super) fn selected_preset(&self, id: (usize, Slot)) -> bool {
        matches!(self.draft, Some(Draft::Preset(current, _)) if current == id)
    }

    pub(super) fn new_preset(
        &mut self,
        s: usize,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preset = Preset::from_action(s, action, window, cx);
        let slot = Slot::New(preset.name.entity_id());
        self.select(Some(Draft::Preset((s, slot), Some(preset))), cx);
    }

    pub(super) fn duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Draft::Preset((s, slot), Some(preset))) = &self.draft else {
            return;
        };
        let mut action = preset.action(&cx.global::<Catalog>().scripts[*s], *slot, cx);
        action.name =
            Localized::Text(t!("actions.copy_name", name = action.name.text()).into_owned());
        let s = *s;
        if action.credentials.is_empty() {
            return self.new_preset(s, action, window, cx);
        }
        let reads: Vec<_> = action
            .credentials
            .iter()
            .map(|(k, &id)| (k.clone(), credentials::read(id, cx)))
            .collect();
        self.importing = Some(cx.spawn_in(window, async move |this, cx| {
            for (key, read) in reads {
                if let Ok(value) = read.await {
                    action.credentials.remove(&key);
                    Arc::make_mut(&mut action.params).insert(key, value.into());
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let missing = !action.credentials.is_empty();
                this.new_preset(s, action, window, cx);
                if missing {
                    this.error = Some(t!("actions.duplicate_key_failed").into_owned());
                }
            });
        }));
    }
}
