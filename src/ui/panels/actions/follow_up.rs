use super::*;
use andthen_next::library::Libraries;
use gpui_component::{menu::PopupMenu, native_menu::NativeMenu};

#[derive(gpui::Action, Clone, Copy, PartialEq)]
#[action(namespace = actions, no_json)]
pub(in crate::ui) enum FollowUp {
    Script(Id),
    SaveNote,
}

fn is_text(mime: &str) -> bool {
    matches!(mime, "text/plain" | "text/markdown" | "text/x-markdown")
}

fn groups<'a>(
    mime: &str,
    cx: &'a App,
) -> impl Iterator<Item = (&'a Meta, impl Iterator<Item = (FollowUp, String)>)> {
    let image = mime.starts_with("image/");
    let supported = image || is_text(mime);
    cx.global::<Catalog>()
        .scripts
        .iter()
        .enumerate()
        .filter(move |(_, script)| supported && !script.actions.is_empty() && script.accepts(image))
        .map(|(s, script)| {
            let presets = script
                .actions
                .iter()
                .enumerate()
                .map(move |(a, action)| (FollowUp::Script((s, a)), action.name.text()));
            (&script.meta, presets)
        })
}

pub(in crate::ui) fn available(mime: &str, cx: &App) -> bool {
    is_text(mime) || groups(mime, cx).next().is_some()
}

pub(in crate::ui) fn native_menu(
    mime: &str,
    cx: &App,
    bind: impl Fn(FollowUp) -> Box<dyn gpui::Action>,
) -> NativeMenu {
    let mut menu = NativeMenu::new();
    if is_text(mime) {
        menu = menu.menu(t!("actions.note").into_owned(), bind(FollowUp::SaveNote));
    }
    for (script, presets) in groups(mime, cx) {
        if !menu.is_empty() {
            menu = menu.separator();
        }
        menu = menu.menu_with_disabled(script.name.text(), true, Box::new(gpui::NoAction));
        for (action, name) in presets {
            menu = menu.menu(name, bind(action));
        }
    }
    menu
}

pub(in crate::ui) fn menu(
    mut menu: PopupMenu,
    mime: &str,
    cx: &App,
    input: impl Fn(&App) -> Option<Content> + Clone + 'static,
) -> PopupMenu {
    let click = |action: FollowUp| {
        let input = input.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            if let Some(content) = input(cx) {
                action.run(content, cx);
            }
        }
    };
    menu = menu.scrollable(true).max_h(MENU_HEIGHT);
    if is_text(mime) {
        menu = menu.item(
            PopupMenuItem::new(t!("actions.note").into_owned())
                .icon(IconName::NotebookPen)
                .on_click(click(FollowUp::SaveNote)),
        );
    }
    for (script, presets) in groups(mime, cx) {
        menu = menu.label(script.name.text());
        for (action, name) in presets {
            menu = menu.item(
                PopupMenuItem::new(name)
                    .icon(icon(script))
                    .on_click(click(action)),
            );
        }
    }
    menu
}

impl FollowUp {
    pub(in crate::ui) fn run(self, input: Content, cx: &mut App) {
        self.run_with(async move { Ok(input) }, cx);
    }

    pub(in crate::ui) fn run_image(
        self,
        pixels: impl Future<Output = Option<image::RgbaImage>> + Send + 'static,
        cx: &mut App,
    ) {
        self.run_with(
            async move {
                let pixels = pixels
                    .await
                    .with_context(|| t!("editor.render_failed").into_owned())?;
                Content::png(&pixels)
            },
            cx,
        );
    }

    pub(in crate::ui) fn run_with(
        self,
        input: impl Future<Output = anyhow::Result<Content>> + Send + 'static,
        cx: &mut App,
    ) {
        match self {
            Self::Script((s, a)) => {
                let Some(script) = cx.global::<Catalog>().scripts.get(s) else {
                    return;
                };
                if script.actions.get(a).is_none() {
                    return;
                }
                let invocation = script.invocation(a, None);
                let read = cx.background_spawn(async move { input.await?.read() });
                cx.spawn(async move |cx| match read.await {
                    Ok(input) => cx.update(|cx| result::open(invocation, input, cx)),
                    Err(error) => cx.update(|cx| crate::ui::warn(&error.to_string(), cx)),
                })
                .detach();
            }
            Self::SaveNote => {
                let save = cx.background_spawn(async move {
                    let Content::Text(text) = input.await?.read()? else {
                        anyhow::bail!("Expected text");
                    };
                    let destination = Libraries::clipboard_destination();
                    let save = |library| {
                        Libraries::save_clipboard_asset(library, "md", text.as_bytes(), || true)
                    };
                    if let Some(library) = destination.as_ref()
                        && let Ok(path) = save(Some(library))
                    {
                        return Ok(path);
                    }
                    save(None)
                });
                cx.spawn(async move |cx| match save.await {
                    Ok(path) => cx.update(|cx| cx.reveal_path(&path)),
                    Err(_) => cx.update(|cx| crate::ui::warn(&t!("actions.note_failed"), cx)),
                })
                .detach();
            }
        }
    }
}
