use super::*;
use crate::ui::components::sidebar as nav;
use gpui_component::{
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    tree::tree,
};

#[derive(Clone, Copy)]
pub(super) enum Add {
    Create,
    Mount,
}

pub(super) struct Sidebar(pub(super) Entity<LibraryPanel>);

// Tree keys encode the library id and its relative directory, including on Windows.
pub(super) fn location(key: &str) -> (i64, PathBuf) {
    let (id, path) = key.split_once('/').unwrap();
    (id.parse().unwrap(), path.into())
}

fn find<'a>(node: &'a mut TreeItem, key: &str) -> Option<&'a mut TreeItem> {
    if node.id.as_ref() == key {
        return Some(node);
    }
    node.children.iter_mut().find_map(|child| find(child, key))
}

fn directory(previous: &[TreeItem], key: String, label: String, expandable: bool) -> TreeItem {
    if expandable && let Some(item) = previous.iter().find(|item| item.id.as_ref() == key) {
        let mut item = item.clone();
        item.label = label.into();
        return item.folder(true);
    }
    TreeItem::new(key, label).folder(expandable)
}

impl LibraryPanel {
    fn library_icon(&self, id: i64) -> IconName {
        if self.destinations.get(&Destination::Screenshots) == Some(&id) {
            IconName::Camera
        } else if self.destinations.get(&Destination::Clipboard) == Some(&id) {
            IconName::Clipboard
        } else {
            IconName::Database
        }
    }

    pub(super) fn refresh_expanded(&mut self, library: i64, cx: &mut Context<Self>) {
        let tree = self.tree.read(cx);
        let expanded: Vec<_> = (0..)
            .map_while(|i| tree.entry(i))
            .filter(|entry| entry.is_expanded() && location(&entry.item().id).0 == library)
            .map(|entry| entry.item().id.clone())
            .collect();
        for id in expanded {
            self.expand(id, cx);
        }
    }

    pub(super) fn sync_tree(&self, cx: &mut Context<Self>) {
        self.tree.update(cx, |tree, cx| {
            tree.set_items(
                self.roots
                    .values()
                    .map(|r| r.node.clone())
                    .collect::<Vec<_>>(),
                cx,
            );
            tree.set_selected_index(self.scope.as_ref().and_then(|id| tree.index_of(id)), cx);
        });
    }

    pub(super) fn expand(&mut self, key: SharedString, cx: &mut Context<Self>) {
        let (id, path) = location(&key);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = libraries.get(id)?;
                    let dirs = library.directories(&path)?;
                    Ok::<_, anyhow::Error>(
                        dirs.into_iter()
                            .map(|p| {
                                let expandable = library.has_subdirectories(&p).unwrap_or(false);
                                (p, expandable)
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(dirs) => {
                        let Some(node) = this
                            .roots
                            .get_mut(&id)
                            .and_then(|root| find(&mut root.node, &key))
                        else {
                            return;
                        };
                        node.children = dirs
                            .into_iter()
                            .filter_map(|(p, expandable)| {
                                let key = format!("{id}/{}", p.to_str()?);
                                let name = p.file_name()?.to_str()?.to_owned();
                                Some(directory(&node.children, key, name, expandable))
                            })
                            .collect();
                        if node.children.is_empty() {
                            *node = node.clone().expanded(false).folder(false);
                        }
                        this.sync_tree(cx);
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    // Refresh only the first visible node missing part of a newly created date path.
    pub(super) fn refresh_folders(
        &mut self,
        id: i64,
        folder: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        let Some(mut node) = self.roots.get(&id).map(|r| &r.node) else {
            return;
        };
        let mut path = PathBuf::new();
        for part in folder {
            if !node.is_folder() {
                node.clone().folder(true);
                self.sync_tree(cx);
                return;
            }
            if !node.is_expanded() {
                return;
            }
            path.push(part);
            let key = format!("{id}/{}", path.display());
            let Some(child) = node.children.iter().find(|item| item.id.as_ref() == key) else {
                self.expand(node.id.clone(), cx);
                return;
            };
            node = child;
        }
    }

    pub(super) fn pick(action: Add, destination: Option<Destination>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result: Result<Option<(i64, PathBuf, Options)>> = async {
                let path = match action {
                    Add::Create => {
                        let (dir, name) = match destination {
                            Some(Destination::Screenshots) => {
                                (dirs::picture_dir(), t!("library.screenshots"))
                            }
                            Some(Destination::Clipboard) => {
                                (dirs::document_dir(), t!("library.clipboard"))
                            }
                            None => (dirs::document_dir(), t!("library.create")),
                        };
                        let dir = dir.or_else(dirs::home_dir).unwrap_or_default();
                        cx.update(|cx| cx.prompt_for_new_path(&dir, Some(&name)))
                            .await??
                    }
                    Add::Mount => cx
                        .update(|cx| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some(t!("library.mount").into_owned().into()),
                            })
                        })
                        .await??
                        .and_then(|mut paths| paths.pop()),
                };
                let Some(path) = path else { return Ok(None) };
                cx.background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = match action {
                        Add::Create => libraries.create(&path, Options::default())?,
                        Add::Mount => libraries.mount(&path, Options::default())?,
                    };
                    if let Some(destination) = destination {
                        libraries.set_destination(destination, Some(library.id()))?;
                    }
                    Ok(Some((
                        library.id(),
                        library.root().to_owned(),
                        library.options().clone(),
                    )))
                })
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some((id, path, options))) => {
                    this.roots.insert(id, LibraryRoot::new(id, path, options));
                    if let Some(destination) = destination {
                        this.destinations.insert(destination, id);
                    } else {
                        this.scope = Some(format!("{id}/").into());
                        this.browse(cx);
                    }
                    this.sync_tree(cx);
                    this.scan(id, true, cx);
                    cx.refresh_windows();
                }
                Ok(None) => {}
                Err(e) => crate::ui::warn(&e.to_string(), cx),
            });
        })
        .detach();
    }

    pub(super) fn add_button(view: WeakEntity<Self>) -> impl IntoElement {
        icon_menu(
            "add-library",
            IconName::Plus,
            t!("library.add").into_owned(),
            move |menu, _, _| Self::add_menu(view.clone(), None, menu),
        )
    }

    pub(super) fn add_menu(
        view: WeakEntity<Self>,
        destination: Option<Destination>,
        mut menu: PopupMenu,
    ) -> PopupMenu {
        for (action, label) in [
            (Add::Create, t!("library.create")),
            (Add::Mount, t!("library.mount")),
        ] {
            let view = view.clone();
            menu = menu.item(
                PopupMenuItem::new(label.into_owned()).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |_, cx| Self::pick(action, destination, cx));
                }),
            );
        }
        menu
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.0.read(cx);
        let tree_state = panel.tree.clone();
        let view = self.0.clone();
        let library = self.0.clone();
        v_flex()
            .size_full()
            .gap(nav::GAP)
            .child(nav::group(
                t!("library.title").into_owned(),
                Some(LibraryPanel::add_button(self.0.downgrade()).into_any_element()),
                cx,
            ))
            .child(
                div().flex_1().min_h_0().child(
                    tree(&tree_state, move |ix, entry, active, _, cx| {
                        let icon = if entry.is_root() {
                            library.read(cx).library_icon(location(&entry.item().id).0)
                        } else {
                            IconName::Folder
                        };
                        let library = library.clone();
                        nav::directory(ix, entry, icon, active, cx, move |_, _, cx| {
                            library.update(cx, |panel, cx| panel.leave_settings(cx));
                        })
                    })
                    .context_menu(move |_, entry, menu, _, _| {
                        let id = location(&entry.item().id).0;
                        LibraryPanel::library_menu(&view, id, menu)
                    })
                    .size_full(),
                ),
            )
    }
}

pub(super) struct Icons(pub(super) Entity<LibraryPanel>);

impl Render for Icons {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.0.read(cx);
        let tree = panel.tree.read(cx);
        let selected = tree.selected_item().map(|item| location(&item.id).0);
        v_flex()
            .id("library-icons")
            .size_full()
            .overflow_y_scroll()
            .gap(nav::GAP)
            .children(panel.roots.iter().map(|(&id, library)| {
                let root = &library.node;
                let active = selected == Some(id);
                let view = self.0.clone();
                let icon = panel.library_icon(id);
                let label = root.label.clone();
                let key = root.id.clone();
                let tree = panel.tree.clone();
                let library = self.0.clone();
                div()
                    .flex_none()
                    .child(nav::collapsed(
                        ("library", id as usize).into(),
                        icon,
                        label,
                        active,
                        cx,
                        move |_, _, cx| {
                            library.update(cx, |panel, cx| panel.leave_settings(cx));
                            tree.update(cx, |tree, cx| {
                                tree.set_selected_index(tree.index_of(&key), cx)
                            })
                        },
                    ))
                    .context_menu(move |menu, _, _| LibraryPanel::library_menu(&view, id, menu))
            }))
    }
}
