mod editor;
mod fields;
mod result;

use super::{MainWindow, Panel};
use crate::{
    preferences::{self, Preferences},
    ui::theme,
};
use andthen_next::actions::{
    Action, BUILTINS, Input, Invocation, Localized, Meta, Request, Script, Values, Variable,
    Variables,
};
use anyhow::Context as _;
use fields::Fields;
use gpui::{prelude::*, *};
use gpui_component::{
    Icon,
    highlighter::LanguageRegistry,
    input::EditorState,
    menu::{PopupMenu, PopupMenuItem},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

const FILE: &str = "scripts.yml";
const MENU_HEIGHT: Pixels = px(320.);
type Id = (usize, usize);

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

#[derive(Default, Serialize, Deserialize)]
struct Catalog {
    scripts: Vec<Script>,
    variables: Variables,
    #[serde(skip)]
    variable_revision: u64,
    #[serde(skip)]
    unavailable: Option<&'static str>,
}

impl Global for Catalog {}

impl Catalog {
    fn prepare(&self, invocation: &Arc<Invocation>) -> anyhow::Result<Request> {
        // An old result can outlive a binding. Only resolve current secrets for
        // the configuration that the user actually bound them to.
        if invocation.uses_secrets() && !self.scripts.iter().any(|s| invocation.matches(s)) {
            anyhow::bail!("{}", t!("actions.binding_changed"));
        }
        invocation.prepare(&self.variables)
    }

    async fn load() -> Self {
        let mut catalog = Self::default();
        let updates: Vec<_> = match preferences::read::<Self>(FILE) {
            Ok(None) => BUILTINS.iter().copied().enumerate().collect(),
            Ok(Some(saved)) => {
                catalog = saved;
                catalog
                    .scripts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, script)| Some((i, script.updated_builtin()?)))
                    .collect()
            }
            Err(_) => {
                catalog.unavailable = Some("actions.load_failed");
                return catalog;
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

    fn save(&self) -> bool {
        if self.unavailable.is_some() {
            return false;
        }
        if let Err(error) = preferences::write(FILE, self) {
            crate::platform::show_warning(&t!("actions.save_failed", error = error.to_string()));
            return false;
        }
        true
    }

    fn save_field<T>(&mut self, value: T, field: impl Fn(&mut Self) -> &mut T) -> bool {
        let previous = std::mem::replace(field(self), value);
        if !self.save() {
            *field(self) = previous;
            return false;
        }
        true
    }

    // Insert, replace or delete a script or preset. Undo just that change on failure.
    fn save_item<T>(
        &mut self,
        index: usize,
        value: Option<T>,
        list: impl Fn(&mut Self) -> &mut Vec<T>,
    ) -> bool {
        let items = list(self);
        let old_end = (index + 1).min(items.len());
        let new_end = index + usize::from(value.is_some());
        let previous = items.splice(index..old_end, value).next();
        if !self.save() {
            list(self).splice(index..new_end, previous);
            return false;
        }
        true
    }
}

pub(super) fn unavailable(cx: &App) -> Option<String> {
    cx.global::<Catalog>()
        .unavailable
        .map(|key| t!(key).into_owned())
}

pub(super) fn variables(cx: &App) -> &Variables {
    &cx.global::<Catalog>().variables
}

fn variable_revision(cx: &App) -> u64 {
    cx.global::<Catalog>().variable_revision
}

pub(super) fn save_variable(name: &str, value: Option<Variable>, cx: &mut App) -> bool {
    let catalog = cx.global_mut::<Catalog>();
    let replace = |vars: &mut Variables, value| match value {
        Some(var) => vars.insert(name.to_owned(), var),
        None => vars.remove(name),
    };
    let previous = replace(&mut catalog.variables, value);
    if !catalog.save() {
        replace(&mut catalog.variables, previous);
        return false;
    }
    catalog.variable_revision += 1;
    cx.refresh_windows();
    true
}

fn icon(meta: &Meta) -> Icon {
    if meta.icon.is_empty() {
        Icon::new(IconName::CodeXml)
    } else {
        Icon::default().path(format!("icons/{}.svg", meta.icon))
    }
}

pub(super) fn register(cx: &mut Context<MainWindow>) -> Panel {
    let view = cx.new(|_| editor::Actions::default());
    if !cx.has_global::<Catalog>() {
        cx.set_global(Catalog {
            unavailable: Some("actions.loading"),
            ..Default::default()
        });
        let load = cx.background_spawn(Catalog::load());
        let editor = view.clone();
        cx.spawn(async move |_, cx| {
            let catalog = load.await;
            cx.update(|cx| {
                cx.set_global(catalog);
                editor.update(cx, |this, cx| this.first_preset(0, cx));
                cx.refresh_windows();
            });
        })
        .detach();
    } else {
        view.update(cx, |this, cx| this.first_preset(0, cx));
    }
    Panel {
        title: "actions.title",
        icon: IconName::Zap,
        view: view.into(),
        standalone: false,
    }
}

pub(super) fn groups(
    image: bool,
    cx: &App,
) -> impl Iterator<Item = (&Meta, impl Iterator<Item = (Id, String)>)> {
    cx.global::<Catalog>()
        .scripts
        .iter()
        .enumerate()
        .filter(move |(_, script)| !script.actions.is_empty() && script.accepts(image))
        .map(|(s, script)| {
            let presets = script
                .actions
                .iter()
                .enumerate()
                .map(move |(a, action)| ((s, a), action.name.text()));
            (&script.meta, presets)
        })
}

fn menu(mut menu: PopupMenu, cx: &App, run: impl Fn(Id, &mut App) + Clone + 'static) -> PopupMenu {
    menu = menu.scrollable(true).max_h(MENU_HEIGHT);
    for (script, presets) in groups(false, cx) {
        menu = menu.label(script.name.text());
        for (id, name) in presets {
            let run = run.clone();
            menu = menu.item(
                PopupMenuItem::new(name)
                    .icon(icon(script))
                    .on_click(move |_, _, cx| run(id, cx)),
            );
        }
    }
    menu
}

fn selection((s, a): Id, cx: &App) -> Option<Arc<Invocation>> {
    let script = cx.global::<Catalog>().scripts.get(s)?;
    script.actions.get(a)?;
    Some(script.invocation(a, None))
}

fn image_mime(path: &std::path::Path, bytes: &[u8]) -> Option<&'static str> {
    mime_guess::from_path(path)
        .first_raw()
        .filter(|mime| mime.starts_with("image/"))
        .or_else(|| image::guess_format(bytes).ok().map(|f| f.to_mime_type()))
}

pub(super) fn run_file(
    id: Id,
    path: Task<anyhow::Result<std::path::PathBuf>>,
    image: bool,
    cx: &mut App,
) {
    let Some(invocation) = selection(id, cx) else {
        return;
    };
    let input = cx.background_spawn(async move {
        let path = path.await?;
        Ok::<_, anyhow::Error>(if image {
            let bytes = std::fs::read(&path)?;
            let mime = image_mime(&path, &bytes).context("Unknown image format")?;
            Input::Image {
                bytes: Arc::new(bytes),
                mime,
            }
        } else {
            Input::Text(std::fs::read_to_string(path)?.into())
        })
    });
    cx.spawn(async move |cx| {
        let input = input.await;
        cx.update(|cx| match input {
            Ok(input) => result::open(invocation, input, cx),
            Err(error) => crate::platform::show_warning(&error.to_string()),
        });
    })
    .detach();
}
