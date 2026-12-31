use super::*;
use crate::ui::components::sidebar as nav;
use gpui_component::{
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    tree::{TreeEvent, tree},
};
use std::path::Path;

// Tree keys encode the library id and its relative directory, including on Windows.
fn location(key: &str) -> (i64, &Path) {
    let (id, path) = key.split_once('/').unwrap();
    (id.parse().unwrap(), Path::new(path))
}

impl Folder {
    fn tree_key(&self) -> SharedString {
        format!("{}/{}", self.library, self.path.display()).into()
    }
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
    pub(super) fn new_tree(cx: &mut Context<Self>) -> Entity<TreeState> {
        cx.observe_global::<crate::i18n::LocaleChanged>(|this, cx| {
            for root in this.roots.values_mut().filter(|root| root.offline) {
                root.update_label();
            }
            this.sync_tree(cx);
            cx.emit(LibraryChange::Settings);
            cx.notify();
        })
        .detach();
        let tree = cx.new(|cx| TreeState::new(cx));
        cx.subscribe(&tree, |this, _, event, cx| {
            if let TreeEvent::Expanded(id) = event {
                this.expand(id.clone(), cx);
            }
        })
        .detach();
        // Tree notifications include redraws, right clicks and programmatic tree updates.
        let mut last = None;
        cx.observe(&tree, move |this, tree, cx| {
            let selected = tree.read(cx).selected_item().map(|item| item.id.clone());
            if last == selected {
                return;
            }
            last = selected;
            let Some(key) = &last else { return };
            let (library, path) = location(key);
            let folder = Folder {
                library,
                path: path.to_owned(),
            };
            if this.current_folder() != Some(&folder) {
                this.navigate(Some(folder), cx);
            } else {
                cx.emit(LibraryChange::Show);
            }
        })
        .detach();
        tree
    }

    fn library_icon(&self, id: i64) -> IconName {
        if self.destination(Destination::Screenshots) == Some(id) {
            IconName::Camera
        } else if self.destination(Destination::Clipboard) == Some(id) {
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

    pub(super) fn highlight_folder(&self, active: bool, cx: &mut Context<Self>) {
        self.tree.update(cx, |tree, cx| {
            let ix = self
                .current_folder()
                .filter(|_| active)
                .and_then(|folder| tree.index_of(&folder.tree_key()));
            if tree.selected_index() != ix {
                tree.set_selected_index(ix, cx);
            }
        });
    }

    pub(super) fn sync_tree(&mut self, cx: &mut Context<Self>) {
        // A rescan can remove the current directory even while another panel is open.
        if let Some(folder) = self.current_folder() {
            let id = folder.library;
            let key = folder.tree_key();
            if let Some(root) = self.roots.get_mut(&id)
                && find(&mut root.node, &key).is_none()
            {
                self.close_preview(cx);
                self.browse(Some(Folder::root(id)), cx);
            }
        }
        let active = self.tree.read(cx).selected_index().is_some();
        self.tree.update(cx, |tree, cx| {
            tree.set_items(
                self.roots
                    .values()
                    .map(|r| r.node.clone())
                    .collect::<Vec<_>>(),
                cx,
            );
        });
        if active {
            self.highlight_folder(true, cx);
        }
    }

    fn expand(&mut self, key: SharedString, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (id, path) = location(&key);
            let path = path.to_owned();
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
                    Err(e) => crate::ui::warn(&e.to_string(), cx),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    // Refresh only the first visible node missing part of a newly created date path.
    pub(super) fn refresh_folders(&mut self, id: i64, folder: &Path, cx: &mut Context<Self>) {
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

    fn library_menu(view: &Entity<Self>, id: i64, menu: PopupMenu) -> PopupMenu {
        let view = view.clone();
        menu.item(
            PopupMenuItem::new(t!("library.settings").into_owned())
                .icon(IconName::Settings)
                .on_click(move |_, _, cx| view.update(cx, |panel, cx| panel.open_settings(id, cx))),
        )
    }

    fn add_button(view: WeakEntity<Self>) -> impl IntoElement {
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
                    let _ = view.update(cx, |panel, cx| panel.pick(action, destination, cx));
                }),
            );
        }
        menu
    }

    pub(in crate::ui) fn sidebar(view: &Entity<Self>, collapsed: bool, cx: &App) -> AnyElement {
        let panel = view.read(cx);
        if collapsed {
            return Self::icons(view, cx);
        }
        let tree_state = panel.tree.clone();
        let view = view.clone();
        let library = view.clone();
        v_flex()
            .size_full()
            .gap(nav::GAP)
            .child(nav::group(
                t!("library.title").into_owned(),
                Some(Self::add_button(view.downgrade()).into_any_element()),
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
            .into_any_element()
    }

    fn icons(view: &Entity<Self>, cx: &App) -> AnyElement {
        let panel = view.read(cx);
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
                let view = view.clone();
                let icon = panel.library_icon(id);
                let label = root.label.clone();
                let library = view.clone();
                div()
                    .flex_none()
                    .child(nav::collapsed(
                        ("library", id as usize).into(),
                        icon,
                        label,
                        active,
                        cx,
                        move |_, _, cx| {
                            library
                                .update(cx, |panel, cx| panel.navigate(Some(Folder::root(id)), cx));
                        },
                    ))
                    .context_menu(move |menu, _, _| LibraryPanel::library_menu(&view, id, menu))
            }))
            .into_any_element()
    }
}
