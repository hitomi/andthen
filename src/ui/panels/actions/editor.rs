mod forms;
mod sidebar;
mod source;
mod trial;

use super::*;
use crate::ui::{
    components::{icon_button, icon_menu},
    theme::Typography,
};
use futures_util::future::Either;
use gpui_component::{
    ActiveTheme, Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input as Field, InputEvent, InputState, TextareaState},
    notification::Notification,
    v_flex,
};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Actions {
    draft: Option<Draft>,
    displayed_modified: bool,
    pending: Vec<Draft>,
    selected: HashMap<Uuid, Slot>,
    sample: Option<Entity<TextareaState>>,
    image: Option<(Content, Arc<RenderImage>)>,
    loading_image: Option<Task<()>>,
    trial: Option<Task<()>>,
    importing: Option<Task<()>>,
    saving: HashSet<EntityId>,
    error: Option<String>,
}

#[derive(Clone)]
enum Draft {
    Source(Source),
    Settings {
        script: usize,
        fields: Entity<Fields>,
    },
    // The catalog can finish loading before GPUI has a window for the controls.
    Preset((usize, Slot), Option<Preset>),
}

// Keep the preset identity as other presets are added, removed or restored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Saved(Uuid),
    New(EntityId),
}

impl Slot {
    fn index(self, script: &Script) -> Option<usize> {
        match self {
            Self::Saved(id) => script.actions.iter().position(|a| a.id == id),
            Self::New(_) => None,
        }
    }
}

#[derive(Clone)]
struct Source {
    script: Option<usize>,
    original: String,
    name: Entity<InputState>,
    body: Entity<EditorState>,
}

#[derive(Clone)]
struct Preset {
    original: String,
    name: Entity<InputState>,
    params: Entity<Fields>,
    preserve: bool,
}

impl Draft {
    fn localize_title(&mut self, window: &mut Window, cx: &mut App) {
        let scripts = &cx.global::<Catalog>().scripts;
        let (input, original, saved, hint) = match self {
            Self::Source(d) => (
                &d.name,
                &mut d.original,
                d.script.map(|s| &scripts[s].meta.name),
                "actions.script_name",
            ),
            Self::Preset((s, slot), Some(p)) => {
                let script = &scripts[*s];
                (
                    &p.name,
                    &mut p.original,
                    slot.index(script).map(|i| &script.actions[i].name),
                    "actions.name",
                )
            }
            _ => return,
        };
        if let Some(name @ Localized::Translations(_)) = saved {
            let title = name.text();
            if title != *original && input.read(cx).text() == original.as_str() {
                input.update(cx, |state, cx| state.set_value(title.clone(), window, cx));
                *original = title;
            }
        }
        placeholder(input, t!(hint).into_owned(), window, cx);
    }

    fn editor(&self) -> Option<EntityId> {
        match self {
            Self::Source(d) => Some(d.body.entity_id()),
            Self::Settings { fields, .. } => Some(fields.entity_id()),
            Self::Preset(_, p) => p.as_ref().map(|p| p.name.entity_id()),
        }
    }

    fn script(&self) -> Option<usize> {
        match self {
            Self::Source(d) => d.script,
            Self::Settings { script, .. } | Self::Preset((script, _), _) => Some(*script),
        }
    }

    fn modified(&self, cx: &App) -> bool {
        self.modified_in(&cx.global::<Catalog>().scripts, cx)
    }

    fn modified_in(&self, scripts: &[Script], cx: &App) -> bool {
        match self {
            Self::Source(d) => {
                d.name.read(cx).value().trim() != d.original || d.unchanged(scripts, cx).is_none()
            }
            Self::Settings { script, fields } => {
                fields.read(cx).changed_from(&scripts[*script].settings, cx)
            }
            Self::Preset((_, Slot::New(_)), _) => true,
            Self::Preset((s, Slot::Saved(i)), Some(p)) => {
                let script = &scripts[*s];
                let empty = Action::default();
                let saved = script.actions.iter().find(|a| a.id == *i).unwrap_or(&empty);
                p.name.read(cx).value().trim() != p.original
                    || p.preserve
                        != saved
                            .preserve_breaks
                            .unwrap_or(script.meta.output.preserve_breaks)
                    || p.params.read(cx).changed_from(&saved.params, cx)
            }
            Self::Preset(_, None) => false,
        }
    }

    fn script_mut(&mut self) -> Option<&mut usize> {
        match self {
            Self::Source(s) => s.script.as_mut(),
            Self::Settings { script, .. } | Self::Preset((script, _), _) => Some(script),
        }
    }
}

impl Actions {
    fn busy(&self) -> bool {
        self.trial.is_some()
            || self
                .draft
                .as_ref()
                .and_then(Draft::editor)
                .is_some_and(|id| self.saving.contains(&id))
    }

    fn select(&mut self, draft: Option<Draft>, cx: &mut Context<Self>) {
        if let Some(Draft::Preset((s, slot), _)) = &draft {
            self.selected
                .insert(cx.global::<Catalog>().scripts[*s].id, *slot);
        }
        if let Some(previous) = self.draft.take()
            && (previous.modified(cx)
                || previous
                    .editor()
                    .is_some_and(|id| self.saving.contains(&id)))
        {
            self.pending.push(previous);
        }
        self.draft = draft;
        self.trial = None;
        self.importing = None;
        self.error = None;
        cx.notify();
    }

    fn resume(&mut self, matches: impl Fn(&Draft) -> bool, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.pending.iter().position(matches) else {
            return false;
        };
        let draft = self.pending.remove(index);
        self.select(Some(draft), cx);
        true
    }

    pub(super) fn reloaded(&mut self, old: Vec<Script>, cx: &mut Context<Self>) {
        // Keep edits to temporary built-ins separate from the recovered user's credentials.
        if let Some(draft) = self.draft.take()
            && draft.modified_in(&old, cx)
        {
            self.pending.push(draft);
        }
        self.trial = None;
        self.importing = None;
        self.error = None;
        let catalog = cx.global_mut::<Catalog>();
        let mut copies = HashMap::new();
        for draft in &mut self.pending {
            let Some(script) = draft.script_mut() else {
                continue;
            };
            *script = *copies.entry(*script).or_insert_with(|| {
                let mut copy = old[*script].clone();
                copy.meta.name = Localized::Text(
                    t!("actions.copy_name", name = copy.meta.name.text()).into_owned(),
                );
                catalog.scripts.push(copy);
                catalog.scripts.len() - 1
            });
        }
        self.draft = self.pending.pop();
    }

    pub(super) fn first_preset(&mut self, script: usize, cx: &mut Context<Self>) {
        if self.draft.is_some() {
            return;
        }
        let scripts = &cx.global::<Catalog>().scripts;
        let count = scripts.len();
        let available = (script..count)
            .chain(0..script.min(count))
            .find(|&s| !scripts[s].actions.is_empty());
        if let Some(s) = available {
            self.open_preset((s, Slot::Saved(scripts[s].actions[0].id)), cx);
        } else {
            self.select(None, cx);
        }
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
        let Some(editor) = draft.editor() else { return };
        let save = match draft {
            Draft::Settings { script, fields } => {
                let task = Catalog::save_settings(*script, fields.read(cx).values(cx), cx);
                Either::Left(async move { task.await.map(|()| None) })
            }
            Draft::Preset((s, slot), Some(preset)) => {
                let name = preset.name.read(cx).value().trim().to_owned();
                if name.is_empty() {
                    self.error = Some(t!("actions.required").into_owned());
                    return;
                }
                let script = &cx.global::<Catalog>().scripts[*s];
                let index = slot.index(script).unwrap_or(script.actions.len());
                let action = preset.action(script, *slot, cx);
                let task = Catalog::save_preset((*s, index), action, cx);
                Either::Right(async move { task.await.map(|index| Some((index, name))) })
            }
            Draft::Preset(_, None) => return,
            Draft::Source(_) => return self.save_source(cx),
        };
        self.saving.insert(editor);
        cx.spawn(async move |this, cx| {
            let saved = save.await;
            let _ = this.update(cx, |this, cx| {
                this.saving.remove(&editor);
                cx.notify();
                if let Some(saved) = saved {
                    this.saved(editor, saved, cx);
                }
            });
        })
        .detach();
    }

    // A save can finish after switching tabs or making more edits.
    fn saved(&mut self, editor: EntityId, saved: Option<(usize, String)>, cx: &mut Context<Self>) {
        let draft = self
            .pending
            .iter_mut()
            .chain(&mut self.draft)
            .find(|d| d.editor() == Some(editor));
        match (draft, saved) {
            (Some(Draft::Source(d)), Some((index, name))) => {
                d.script = Some(index);
                d.original = name;
            }
            (Some(Draft::Preset((s, slot), Some(p))), Some((index, name))) => {
                let script = &cx.global::<Catalog>().scripts[*s];
                *slot = Slot::Saved(script.actions[index].id);
                if self.selected.get(&script.id) == Some(&Slot::New(editor)) {
                    self.selected.insert(script.id, *slot);
                }
                p.original = name;
                p.params.update(cx, |fields, cx| {
                    fields.saved(&cx.global::<Catalog>().scripts[*s].actions[index].credentials)
                });
            }
            (Some(Draft::Settings { script, fields }), _) => {
                fields.update(cx, |fields, cx| {
                    fields.saved(&cx.global::<Catalog>().scripts[*script].credentials)
                });
            }
            _ => {}
        }
        self.pending
            .retain(|d| d.editor() != Some(editor) || d.modified(cx));
    }

    fn discard(&mut self, remove: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.clone() else {
            return;
        };
        let s = draft.script();
        let id = s.map(|s| cx.global::<Catalog>().scripts[s].id);
        let view = cx.weak_entity();
        let mut catalog = cx.global::<Catalog>().clone();
        let removed = remove.zip(s).map(|(i, s)| {
            let script = &mut catalog.scripts[s];
            (i, script.actions.remove(i), script.meta.params.clone())
        });
        let title = if removed.is_some() {
            t!("actions.deleted")
        } else {
            t!("actions.discarded")
        };
        let notice = Notification::info(title.into_owned()).on_click(move |_, _, cx| {
            let _ = view.update(cx, |this, cx| {
                let mut draft = draft.clone();
                if let Some(id) = id {
                    let mut catalog = cx.global::<Catalog>().clone();
                    let Some(s) = catalog.scripts.iter().position(|s| s.id == id) else {
                        return;
                    };
                    if let Some((i, preset, fields)) = &removed {
                        let mut preset = preset.clone();
                        preset.update_fields(fields, &catalog.scripts[s].meta.params);
                        let actions = &mut catalog.scripts[s].actions;
                        if actions.iter().any(|a| a.id == preset.id) {
                            return;
                        }
                        actions.insert((*i).min(actions.len()), preset);
                        if !catalog.commit(cx) {
                            return;
                        }
                    }
                    if let Some(script) = draft.script_mut() {
                        *script = s;
                    }
                    // If the user has already made a new edit, recover the discarded
                    // preset separately so neither draft replaces the other.
                    if let Draft::Preset(key, Some(form)) = &mut draft
                        && (key.1.index(&cx.global::<Catalog>().scripts[s]).is_none()
                            || this.pending.iter().chain(&this.draft).any(|d| {
                                matches!(d, Draft::Preset(other, _) if other == key)
                                    && d.modified(cx)
                            }))
                    {
                        key.1 = Slot::New(form.name.entity_id());
                    }
                }
                this.select(Some(draft), cx);
            });
        });
        if remove.is_some() {
            if !catalog.commit_with_undo(notice, window, cx) {
                return;
            }
        } else {
            window.push_notification(notice, cx);
        }
        match (self.draft.take(), remove) {
            (Some(Draft::Preset(id @ (_, Slot::Saved(_)), _)), None) => self.open_preset(id, cx),
            (
                Some(Draft::Source(Source {
                    script: Some(s), ..
                })),
                None,
            ) => self.edit_script(s, window, cx),
            (Some(Draft::Settings { script, .. }), None) => self.open_settings(script, window, cx),
            _ => self.first_preset(s.unwrap_or_default(), cx),
        }
    }

    fn remove(
        &mut self,
        s: usize,
        action: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.is_some() {
            return self.discard(action, window, cx);
        }
        let id = cx.global::<Catalog>().scripts[s].id;
        let answer = window.prompt(
            PromptLevel::Warning,
            &t!("actions.delete_script"),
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
                    let mut catalog = cx.global::<Catalog>().clone();
                    let Some(s) = catalog.scripts.iter().position(|script| script.id == id) else {
                        return;
                    };
                    catalog.scripts.remove(s);
                    if catalog.commit(cx) {
                        this.selected.remove(&id);
                        this.draft = None;
                        this.pending.retain_mut(|d| {
                            let Some(i) = d.script_mut() else { return true };
                            if *i == s {
                                return false;
                            }
                            if *i > s {
                                *i -= 1;
                            }
                            true
                        });
                        this.first_preset(s.saturating_sub(1), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn edited<T: 'static>(&mut self, input: Entity<T>, event: &InputEvent, cx: &mut Context<Self>) {
        if matches!(event, InputEvent::Change) {
            self.importing = None;
            let cancelled = self.trial.take().is_some();
            // The input paints its own text. Only changes visible outside it need the whole page.
            let title = match &self.draft {
                Some(Draft::Source(s)) => {
                    s.script.is_none() && input.entity_id() == s.name.entity_id()
                }
                Some(Draft::Preset((_, Slot::New(_)), Some(p))) => {
                    input.entity_id() == p.name.entity_id()
                }
                _ => false,
            };
            if cancelled
                || title
                || self.displayed_modified != self.draft.as_ref().is_some_and(|d| d.modified(cx))
            {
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
        let script = draft.script();
        let modified = self.displayed_modified;
        // Saving source can replace both field definitions. Other presets can save independently.
        let updating_schema = script.is_some()
            && self.pending.iter().any(|d| {
                d.script() == script
                    && (matches!(draft, Draft::Source(_)) || matches!(d, Draft::Source(_)))
                    && d.editor().is_some_and(|id| self.saving.contains(&id))
            });
        let can_save = cx.global::<Catalog>().unavailable.is_none();
        if modified && draft.editor().is_some_and(|id| !self.saving.contains(&id)) {
            buttons = buttons.child(
                Button::new("discard")
                    .small()
                    .ghost()
                    .label(t!("actions.discard").into_owned())
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.discard(None, window, cx)),
                    ),
            );
        }
        let show_trial = !matches!(draft, Draft::Settings { .. });
        let (symbol, title, content) = match draft {
            Draft::Settings { script, fields } => {
                let saved = &cx.global::<Catalog>().scripts[*script];
                if fields.read(cx).schema_changed(&saved.meta.settings) {
                    let mut values = saved.settings.clone();
                    let mut keys = saved.credentials.clone();
                    fields
                        .read(cx)
                        .apply(&saved.meta.settings, &mut values, &mut keys, cx);
                    *fields =
                        forms::script_fields(*script, false, Some((&values, &keys)), window, cx);
                }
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
                if can_save && let Some(s) = source.script {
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
                if preset.params.read(cx).schema_changed(&script.meta.params) {
                    let action = preset.action(script, index, cx);
                    preset.params = forms::script_fields(
                        s,
                        true,
                        Some((&action.params, &action.credentials)),
                        window,
                        cx,
                    );
                }
                let script = &cx.global::<Catalog>().scripts[s];
                if can_save && let Some(index) = index.index(script) {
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
                        .label(t!("library.save").into_owned())
                        .disabled(!modified || !can_save || updating_schema)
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
        let catalog = cx.global::<Catalog>();
        let mut page = v_flex().size_full();
        if catalog.unavailable.is_some() {
            page = page.child(load_warning(cx));
            if catalog.scripts.is_empty() && catalog.unavailable == Some("actions.loading") {
                return page.into_any_element();
            }
        }
        if let Some(draft) = &mut self.draft {
            draft.localize_title(window, cx);
        }
        self.displayed_modified = self.draft.as_ref().is_some_and(|d| d.modified(cx));
        page.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(theme::settings::background(cx))
                .text_color(cx.theme().foreground)
                .type_style(theme::LABEL)
                .child(sidebar::view(window, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .border_l_1()
                        .border_color(theme::settings::divider(cx))
                        .child(self.edit(window, cx)),
                ),
        )
        .into_any_element()
    }
}
