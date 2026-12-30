mod forms;
mod sidebar;
mod source;
mod trial;

use super::*;
use crate::ui::{
    components::{icon_button, icon_menu},
    theme::Typography,
};
use gpui_component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input as Field, InputEvent, InputState, TextareaState},
    v_flex,
};
use std::{collections::HashMap, path::PathBuf};

#[derive(Default)]
pub(super) struct Actions {
    draft: Option<Draft>,
    sample: Option<Entity<TextareaState>>,
    image: Option<(Input, Arc<RenderImage>)>,
    loading_image: Option<Task<()>>,
    trial: Option<Task<()>>,
    importing: Option<Task<()>>,
    saving: HashMap<EntityId, Option<Arc<str>>>,
    error: Option<String>,
}

enum Draft {
    Source(Source),
    Settings {
        script: usize,
        fields: Entity<Fields>,
    },
    // The catalog can finish loading before GPUI has a window for the controls.
    Preset(Id, Option<Preset>),
}

struct Source {
    script: Option<usize>,
    original: String,
    name: Entity<InputState>,
    body: Entity<EditorState>,
}

struct Preset {
    original: String,
    name: Entity<InputState>,
    params: Entity<Fields>,
    preserve: bool,
}

impl Actions {
    fn busy(&self) -> bool {
        self.trial.is_some()
            || matches!(&self.draft, Some(Draft::Source(d)) if self.saving.contains_key(&d.body.entity_id()))
    }

    fn saving_script(&self, script: usize, cx: &App) -> bool {
        self.saving
            .values()
            .flatten()
            .any(|source| Arc::ptr_eq(source, &cx.global::<Catalog>().scripts[script].source))
    }

    fn select(&mut self, draft: Option<Draft>, cx: &mut Context<Self>) {
        self.draft = draft;
        self.trial = None;
        self.importing = None;
        self.error = None;
        cx.notify();
    }

    pub(super) fn first_preset(&mut self, script: usize, cx: &mut Context<Self>) {
        let count = cx.global::<Catalog>().scripts.len();
        let available = (script..count)
            .chain(0..script.min(count))
            .find(|&s| !self.saving_script(s, cx));
        self.select(available.map(|s| Draft::Preset((s, 0), None)), cx);
    }

    fn begin(&mut self, cx: &mut Context<Self>) -> Option<&mut Draft> {
        if self.busy() {
            return None;
        }
        self.error = None;
        self.importing = None;
        cx.notify();
        self.draft.as_mut()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.begin(cx) else { return };
        match draft {
            Draft::Settings { script, fields } => {
                let s = *script;
                let values = fields.read(cx).values(cx);
                if cx
                    .global_mut::<Catalog>()
                    .save_field(values, |c| &mut c.scripts[s].settings)
                {
                    self.first_preset(s, cx);
                    cx.refresh_windows();
                }
            }
            Draft::Preset(id, form) => {
                let Some(preset) = form else { return };
                let name = preset.name.read(cx).value();
                let name = name.trim();
                if name.is_empty() {
                    self.error = Some(t!("actions.required").into_owned());
                    return;
                }
                let (s, index) = *id;
                let action = preset.action(*id, cx);
                if cx
                    .global_mut::<Catalog>()
                    .save_item(index, Some(action), |c| &mut c.scripts[s].actions)
                {
                    name.clone_into(&mut preset.original);
                    cx.refresh_windows();
                }
            }
            Draft::Source(_) => self.save_source(cx),
        }
    }

    fn remove(&self, s: usize, action: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let message = if action.is_some() {
            t!("actions.confirm_delete")
        } else {
            t!("actions.delete_script")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &message,
            None,
            &[
                PromptButton::Ok(t!("actions.delete").into_owned().into()),
                PromptButton::Cancel(t!("global.cancel").into_owned().into()),
            ],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| {
                    let catalog = cx.global_mut::<Catalog>();
                    let removed = match action {
                        Some(a) => catalog.save_item(a, None, |c| &mut c.scripts[s].actions),
                        None => catalog.save_item(s, None, |c| &mut c.scripts),
                    };
                    if removed {
                        let next = if action.is_none() {
                            s.saturating_sub(1)
                        } else {
                            s
                        };
                        this.first_preset(next, cx);
                        cx.refresh_windows();
                    }
                });
            }
        })
        .detach();
    }

    fn edited<T: 'static>(&mut self, _: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            self.importing = None;
            if self.trial.take().is_some() {
                cx.notify();
            }
        }
    }

    fn pick_file(prompt: String, cx: &App) -> impl Future<Output = Option<PathBuf>> + use<> {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        async move {
            let Ok(Ok(Some(mut paths))) = paths.await else {
                return None;
            };
            paths.pop()
        }
    }

    fn more(s: usize, action: Option<usize>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        icon_menu(
            "more",
            IconName::Ellipsis,
            t!("actions.more").into_owned(),
            move |mut menu, _, _| {
                if action.is_some() {
                    let view = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(t!("actions.duplicate").into_owned())
                                .icon(IconName::Copy)
                                .on_click(move |_, w, cx| {
                                    let _ = view.update(cx, |this, cx| this.duplicate(w, cx));
                                }),
                        )
                        .separator();
                }
                let view = view.clone();
                menu.item(
                    PopupMenuItem::new(t!("actions.delete").into_owned())
                        .icon(IconName::Trash)
                        .danger()
                        .on_click(move |_, w, cx| {
                            let _ = view.update(cx, |this, cx| this.remove(s, action, w, cx));
                        }),
                )
            },
        )
    }

    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = &mut self.draft else {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(cx.theme().muted_foreground)
                .child(Icon::new(IconName::CodeXml).large())
                .child(
                    Button::new("new-script")
                        .small()
                        .label(t!("actions.new_script").into_owned())
                        .on_click(cx.listener(|this, _, w, cx| this.new_script(w, cx))),
                )
                .when_some(self.error.clone(), |d, e| {
                    d.child(div().text_color(cx.theme().danger).child(e))
                })
                .into_any_element();
        };
        let divider = theme::settings::divider(cx);
        let hover = cx.theme().group_box;
        let radius = cx.theme().radius_tokens().md;
        let name = |state: &Entity<InputState>, label: String| {
            div()
                .rounded(radius)
                .hover(move |d| d.bg(hover))
                .cursor_text()
                .child(
                    Field::new(state)
                        .aria_label(label)
                        .appearance(false)
                        .small()
                        .px_0()
                        .type_style(theme::EMPHASIS),
                )
                .into_any_element()
        };
        let mut buttons = h_flex().flex_none().gap_2();
        let show_trial = !matches!(draft, Draft::Settings { .. });
        let (symbol, title, content) = match draft {
            Draft::Settings { script, fields } => {
                let title = div()
                    .truncate()
                    .type_style(theme::EMPHASIS)
                    .child(cx.global::<Catalog>().scripts[*script].meta.name.text());
                (
                    Icon::new(IconName::Settings2),
                    title.into_any_element(),
                    forms::settings(fields, cx),
                )
            }
            Draft::Source(source) => {
                if let Some(s) = source.script {
                    buttons = buttons.child(Self::more(s, None, cx));
                }
                (
                    Icon::new(IconName::CodeXml),
                    name(&source.name, t!("actions.script_name").into_owned()),
                    source::editor(&source.body, cx).into_any_element(),
                )
            }
            Draft::Preset(id, form) => {
                let (s, index) = *id;
                let preset = form.get_or_insert_with(|| Preset::new(*id, window, cx));
                let script = &cx.global::<Catalog>().scripts[s];
                if index < script.actions.len() {
                    buttons = buttons.child(Self::more(s, Some(index), cx));
                }
                (
                    icon(&script.meta),
                    name(
                        &preset.name,
                        t!("actions.preset", script = script.meta.name.text()).into_owned(),
                    ),
                    preset.form(script, cx),
                )
            }
        };
        let header = h_flex()
            .h(theme::LIBRARY_HEADER_HEIGHT)
            .flex_none()
            .gap_2()
            .px_4()
            .border_b_1()
            .border_color(divider)
            .child(
                h_flex()
                    .flex_none()
                    .size(theme::CONTROL_HEIGHT)
                    .justify_center()
                    .rounded(cx.theme().radius_tokens().lg)
                    .bg(cx.theme().sidebar_accent)
                    .child(
                        symbol
                            .size(theme::ICON)
                            .text_color(cx.theme().sidebar_primary),
                    ),
            )
            .child(div().flex_1().min_w_0().child(title))
            .child(
                buttons.child(
                    Button::new("save")
                        .small()
                        .primary()
                        .bg(cx.theme().blue)
                        .label(t!("library.save").into_owned())
                        .loading(self.busy())
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                ),
            );
        let body = if show_trial {
            self.with_trial(content, window, cx)
        } else {
            content
        };
        v_flex()
            .size_full()
            .child(header)
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .id("action-error")
                        .px_4()
                        .py_2()
                        .max_h(theme::CAPTION.metrics().1 * 3.)
                        .overflow_y_scroll()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().danger)
                        .child(e),
                )
            })
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

impl Render for Actions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(message) = unavailable(cx) {
            return v_flex()
                .size_full()
                .justify_center()
                .text_center()
                .type_style(theme::BODY)
                .text_color(cx.theme().muted_foreground)
                .child(message)
                .into_any_element();
        }
        h_flex()
            .size_full()
            .bg(theme::settings::background(cx))
            .text_color(cx.theme().foreground)
            .type_style(theme::LABEL)
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .border_l_1()
                    .border_color(theme::settings::divider(cx))
                    .child(self.edit(window, cx)),
            )
            .into_any_element()
    }
}
