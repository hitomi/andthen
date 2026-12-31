mod credentials;
mod editor;
mod fields;
mod follow_up;
mod result;

use super::{MainWindow, Panel};
use crate::{
    preferences::{self, Preferences},
    ui::theme,
};
use andthen::Content;
use andthen::actions::{
    Action, BUILTINS, Invocation, Localized, Meta, Request, Script, Values, Variable, Variables,
};
use anyhow::Context as _;
pub(super) use credentials::{delete_variable, save_variable};
use fields::Fields;
pub(in crate::ui) use follow_up::{FollowUp, available, image_input, menu, native_menu};
use gpui::{prelude::*, *};
use gpui_component::{
    Icon, highlighter::LanguageRegistry, input::EditorState, menu::PopupMenuItem,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;

const FILE: &str = "scripts.yml";
const MENU_HEIGHT: Pixels = px(320.);
pub(super) type Id = (usize, usize);

fn code_language(name: &str) -> Option<&str> {
    let grammar = LanguageRegistry::singleton().language(name)?;
    grammar.has_grammar().then_some(name)
}

fn inline_editor(
    language: &str,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) -> EditorState {
    EditorState::new(window, cx)
        .language(language.to_owned())
        .line_number(false)
        .indent_guides(false)
        .folding(false)
        .active_line_only_when_focused(true)
        .auto_close(false)
        .soft_wrap(true)
}

pub(super) fn placeholder<M: gpui_base::input::InputModeKind>(
    input: &Entity<gpui_base::input::InputBaseState<M>>,
    text: String,
    window: &mut Window,
    cx: &mut App,
) {
    if input.read(cx).presentation().placeholder() != text.as_str() {
        input.update(cx, |state, cx| state.set_placeholder(text, window, cx));
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Catalog {
    scripts: Vec<Script>,
    variables: Variables,
    #[serde(skip)]
    variable_revision: u64,
    #[serde(skip)]
    stored_keys: HashSet<Uuid>,
    #[serde(skip)]
    saving_variables: HashMap<String, Uuid>,
    #[serde(skip)]
    unavailable: Option<&'static str>,
}

impl Global for Catalog {}

impl Catalog {
    fn install(self, cx: &mut App) {
        let has_image_actions = |catalog: &Self| {
            catalog
                .scripts
                .iter()
                .any(|s| !s.actions.is_empty() && s.accepts(true))
        };
        let changed = has_image_actions(cx.global::<Self>()) != has_image_actions(&self);
        cx.set_global(self);
        // Menus read the catalog on demand. Only image toolbar visibility is shared across windows.
        if changed {
            cx.refresh_windows();
        }
    }

    fn current(&self, invocation: &Arc<Invocation>) -> Arc<Invocation> {
        // Rebind the whole saved preset, never a new key into a stale script.
        if (!invocation.trial
            || !invocation
                .required_keys(&self.variables)
                .is_subset(&self.stored_keys))
            && let Some(script) = self.scripts.iter().find(|s| s.id == invocation.script)
            && let Some(i) = script
                .actions
                .iter()
                .position(|a| a.id == invocation.action.id)
        {
            return script.invocation(i, None);
        }
        invocation.clone()
    }

    async fn load() -> Self {
        let mut catalog = Self::default();
        let updates: Vec<_> = match preferences::read::<Self>(FILE) {
            Ok(None) => BUILTINS.iter().copied().enumerate().collect(),
            Ok(Some(saved)) => {
                catalog = saved;
                for script in &mut catalog.scripts {
                    for key in script.credentials.keys() {
                        script.settings.insert(key.clone(), serde_json::Value::Null);
                    }
                    for action in &mut script.actions {
                        for key in action.credentials.keys() {
                            Arc::make_mut(&mut action.params)
                                .insert(key.clone(), serde_json::Value::Null);
                        }
                    }
                }
                catalog.stored_keys = catalog.keys();
                catalog
                    .scripts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, script)| Some((i, script.updated_builtin()?)))
                    .collect()
            }
            Err(_) => {
                catalog.unavailable = Some("actions.load_failed");
                BUILTINS.iter().copied().enumerate().collect()
            }
        };
        for (index, (name, source)) in updates {
            match Script::load(name.into(), source.into()).await {
                Ok(mut script) => {
                    if let Some(old) = catalog.scripts.get_mut(index) {
                        script.replace(old);
                        *old = script;
                    } else {
                        catalog.scripts.push(script);
                    }
                }
                Err(error) => eprintln!("Could not load {name}: {error}"),
            }
        }
        catalog
    }
}

pub(super) fn load_warning(cx: &App) -> Div {
    use crate::ui::theme::Typography;
    use gpui_component::{ActiveTheme, Sizable, button::Button, h_flex};
    let catalog = cx.global::<Catalog>();
    let mut row = h_flex()
        .flex_none()
        .gap_2()
        .px_4()
        .py_2()
        .type_style(theme::DESCRIPTION)
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .flex_1()
                .child(t!(catalog.unavailable.unwrap_or("actions.loading")).into_owned()),
        );
    if catalog.unavailable == Some("actions.load_failed") {
        row = row
            .child(
                Button::new("reveal-scripts")
                    .small()
                    .label(t!("actions.reveal_file").into_owned())
                    .on_click(|_, _, cx| {
                        if let Ok(dir) = preferences::folder() {
                            cx.reveal_path(&dir.join(FILE));
                        }
                    }),
            )
            .child(
                Button::new("retry-scripts")
                    .small()
                    .label(t!("actions.retry_load").into_owned())
                    .on_click(|_, _, cx| init(cx)),
            );
    }
    row
}

pub(super) fn unavailable(cx: &App) -> bool {
    cx.global::<Catalog>().unavailable.is_some()
}

pub(super) fn variables(cx: &App) -> &Variables {
    &cx.global::<Catalog>().variables
}

fn variable_revision(cx: &App) -> u64 {
    cx.global::<Catalog>().variable_revision
}

fn icon(meta: &Meta) -> Icon {
    if meta.icon.is_empty() {
        Icon::new(IconName::CodeXml)
    } else {
        Icon::default().path(format!("icons/{}.svg", meta.icon))
    }
}

pub(in crate::ui) fn init(cx: &mut App) {
    let retry = cx.has_global::<Catalog>();
    cx.default_global::<Catalog>().unavailable = Some("actions.loading");
    let load = cx.background_spawn(Catalog::load());
    cx.spawn(async move |cx| {
        let catalog = load.await;
        cx.update(|cx| {
            if retry && catalog.unavailable.is_some() {
                cx.global_mut::<Catalog>().unavailable = catalog.unavailable;
                return;
            }
            catalog.install(cx);
        });
    })
    .detach();
}

pub(super) fn register(cx: &mut Context<MainWindow>) -> Panel {
    let view = cx.new(|cx| {
        let mut temporary = Vec::new();
        cx.observe_global::<Catalog>(move |this: &mut editor::Actions, cx| {
            let catalog = cx.global::<Catalog>();
            if catalog.unavailable == Some("actions.loading") {
                temporary.clone_from(&catalog.scripts);
            } else if catalog.unavailable.is_none() && !temporary.is_empty() {
                this.reloaded(std::mem::take(&mut temporary), cx);
            }
            this.first_preset(0, cx);
            cx.notify();
        })
        .detach();
        let mut editor = editor::Actions::default();
        editor.first_preset(0, cx);
        editor
    });
    Panel {
        title: "actions.title",
        icon: IconName::Zap,
        view: view.into(),
        id: super::PanelId::Actions,
    }
}

fn image_mime(path: &std::path::Path, bytes: &[u8]) -> Option<&'static str> {
    mime_guess::from_path(path)
        .first_raw()
        .filter(|mime| mime.starts_with("image/"))
        .or_else(|| image::guess_format(bytes).ok().map(|f| f.to_mime_type()))
}
