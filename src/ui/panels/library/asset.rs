use super::*;
use crate::{
    clipboard,
    ui::{actions, editor, pin, warn},
};
use andthen::Content;
use anyhow::Result;
use gpui_component::native_menu::NativeMenu;

#[derive(Clone, Copy, PartialEq)]
enum Operation {
    Copy,
    Pin,
    EditImage,
    FollowUp(actions::FollowUp),
}

fn commands(
    item: &Item,
) -> impl Iterator<Item = (&'static str, IconName, &'static str, Operation)> {
    let editable = item.kind == "image"
        && image::ImageFormat::from_path(&item.path).is_ok_and(|f| f.reading_enabled());
    [
        Some(("copy", IconName::Copy, "global.copy", Operation::Copy)),
        pin::label(Content::path_mime(&item.path))
            .map(|label| ("pin", IconName::Pin, label, Operation::Pin)),
        editable.then_some((
            "edit-image",
            IconName::Pencil,
            "image.edit",
            Operation::EditImage,
        )),
    ]
    .into_iter()
    .flatten()
}

// Native menus dispatch later, so keep the item the menu was opened for.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = library, no_json)]
pub(super) struct AssetAction {
    operation: Operation,
    library: i64,
    path: PathBuf,
}

impl AssetAction {
    fn new(item: &Item, operation: Operation) -> Self {
        Self {
            operation,
            library: item.library,
            path: item.path.clone(),
        }
    }
}

pub(super) fn title(item: &Item) -> String {
    if item.metadata.title.is_empty() {
        item.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    } else {
        item.metadata.title.clone()
    }
}

fn follow_ups(item: &Item, cx: &App) -> NativeMenu {
    actions::native_menu(Content::path_mime(&item.path), cx, |action| {
        Box::new(AssetAction::new(item, Operation::FollowUp(action)))
    })
}

impl LibraryPanel {
    pub(super) fn asset_path(&self, id: i64, path: PathBuf, cx: &App) -> Task<Result<PathBuf>> {
        let Some(root) = self.roots.get(&id) else {
            return Task::ready(Err(anyhow::anyhow!("Library not mounted")));
        };
        let root = root.path.clone();
        cx.background_spawn(async move { andthen::library::resolve(&root, &path) })
    }

    pub(super) fn selected_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(item) = self.selected_item() else {
            return false;
        };
        let Some((_, _, _, operation)) = commands(item).find(|(id, ..)| *id == action) else {
            return false;
        };
        self.run_asset(&AssetAction::new(item, operation), window, cx);
        true
    }

    pub(super) fn run_asset(
        &mut self,
        asset: &AssetAction,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.asset_path(asset.library, asset.path.clone(), cx);
        match asset.operation {
            Operation::Copy => clipboard::copy_asset(path, cx),
            Operation::FollowUp(action) => {
                action.run(async move { path.await.map(Content::Path) }, None, cx)
            }
            Operation::EditImage => cx
                .spawn(async move |_, cx| {
                    let Ok(path) = path.await else {
                        return cx.update(|cx| warn(&t!("editor.invalid"), cx));
                    };
                    if let Some(image) = editor::load_image(path, cx).await {
                        editor::open(image, cx).await;
                    }
                })
                .detach(),
            Operation::Pin => cx
                .spawn(async move |_, cx| {
                    if let Ok(path) = path.await
                        && cx
                            .update(|cx| pin::open(path, cx.global::<Preferences>().pin, cx))
                            .await
                            .is_ok()
                    {
                        return;
                    }
                    cx.update(|cx| warn(&t!("viewer.unreadable"), cx));
                })
                .detach(),
        }
    }

    pub(super) fn reveal(&self, cx: &Context<Self>) {
        if let Some(item) = self.selected_item()
            && let Some(root) = self.roots.get(&item.library)
        {
            cx.reveal_path(&root.path.join(&item.path));
        }
    }

    pub(super) fn asset_buttons(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(item) = self.selected_item() else {
            return vec![];
        };
        let mut buttons = vec![];
        for (id, icon, label, operation) in commands(item) {
            let action = AssetAction::new(item, operation);
            buttons.push(
                icon_button(
                    id,
                    icon,
                    shortcut_hint(t!(label).into_owned(), "library", id, cx),
                    cx.listener(move |this, _, window, cx| this.run_asset(&action, window, cx)),
                )
                .into_any_element(),
            );
        }
        if actions::available(Content::path_mime(&item.path), cx) {
            buttons.push(
                icon_button(
                    "follow-up",
                    IconName::Zap,
                    t!("actions.title").into_owned(),
                    cx.listener(|this, _, window, cx| {
                        if let Some(item) = this.selected_item() {
                            window.focus(&this.focus, cx);
                            follow_ups(item, cx).show(window.mouse_position(), window, cx);
                        }
                    }),
                )
                .into_any_element(),
            );
        }
        buttons.push(
            icon_button(
                "reveal",
                IconName::FolderOpen,
                t!("library.reveal").into_owned(),
                cx.listener(|this, _, _, cx| this.reveal(cx)),
            )
            .into_any_element(),
        );
        buttons
    }

    pub(super) fn asset_menu(item: &Item, cx: &App) -> NativeMenu {
        let mut menu = NativeMenu::new();
        for (_, _, label, operation) in commands(item) {
            menu = menu.menu(
                t!(label).into_owned(),
                Box::new(AssetAction::new(item, operation)),
            );
        }
        let next = follow_ups(item, cx);
        if !next.is_empty() {
            menu = menu.submenu(t!("actions.title").into_owned(), next);
        }
        menu
    }
}
