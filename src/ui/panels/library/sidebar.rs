use super::*;
use crate::ui::main_window::{sidebar_icon, sidebar_row};
use gpui_component::tooltip::Tooltip;
use gpui_component::{
    list::ListItem,
    menu::{DropdownMenu, PopupMenuItem},
    tree::tree,
};

pub(super) struct Sidebar(pub(super) Entity<LibraryPanel>);

// Tree keys encode the library id and its relative directory, including on Windows.
pub(super) fn location(key: &str) -> (i64, PathBuf) {
    let (id, path) = key.split_once('/').unwrap();
    (id.parse().unwrap(), path.into())
}

fn find<'a>(nodes: &'a mut [TreeItem], key: &str) -> Option<&'a mut TreeItem> {
    for node in nodes {
        if node.id.as_ref() == key {
            return Some(node);
        }
        if let Some(found) = find(&mut node.children, key) {
            return Some(found);
        }
    }
    None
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
    pub(super) fn set_roots(
        &mut self,
        roots: Vec<(i64, String, Option<bool>)>,
        added: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.roots = roots
            .into_iter()
            .map(|(id, name, children)| {
                let key = format!("{id}/");
                let label = if children.is_some() {
                    name
                } else {
                    format!("{name} · {}", t!("library.offline"))
                };
                directory(&self.roots, key, label, children.unwrap_or(false))
            })
            .collect();
        if let Some(id) = added {
            self.scope = Some(format!("{id}/").into());
        }
        self.sync_tree(cx);
        if added.is_none() {
            let tree = self.tree.read(cx);
            let expanded: Vec<_> = (0..)
                .map_while(|i| tree.entry(i))
                .filter(|entry| entry.is_expanded())
                .map(|entry| entry.item().id.clone())
                .collect();
            for id in expanded {
                self.expand(id, cx);
            }
        }
    }

    pub(super) fn sync_tree(&self, cx: &mut Context<Self>) {
        self.tree.update(cx, |tree, cx| {
            tree.set_items(self.roots.clone(), cx);
            tree.set_selected_index(self.scope.as_ref().and_then(|id| tree.index_of(id)), cx);
        });
    }

    pub(super) fn expand(&mut self, key: SharedString, cx: &mut Context<Self>) {
        let (id, path) = location(&key);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let db = open()?;
                    let library = db.get(id)?;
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
                        let Some(node) = find(&mut this.roots, &key) else {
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

    pub(super) fn pick(create: bool, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result: Result<Option<PathBuf>> = async {
                if create {
                    let path = dirs::document_dir()
                        .or_else(dirs::home_dir)
                        .unwrap_or_default();
                    Ok(cx
                        .update(|cx| cx.prompt_for_new_path(&path, Some(&t!("library.create"))))
                        .await??)
                } else {
                    let paths = cx
                        .update(|cx| {
                            cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some(t!("library.mount").into_owned().into()),
                            })
                        })
                        .await??;
                    Ok(paths.and_then(|mut paths| paths.pop()))
                }
            }
            .await;
            this.update(cx, |this, cx| match result {
                Ok(Some(path)) => this.scan(Some((path, create)), cx),
                Ok(None) => {}
                Err(e) => {
                    this.error = Some(e.to_string());
                    cx.notify()
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn add_button(view: WeakEntity<Self>) -> impl IntoElement {
        Button::new("add-library")
            .ghost()
            .small()
            .icon(IconName::Plus)
            .tooltip(t!("library.add").into_owned())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu;
                for (create, label) in [(true, t!("library.create")), (false, t!("library.mount"))]
                {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label.into_owned()).on_click(
                        move |_, _, cx| {
                            view.update(cx, |_, cx| Self::pick(create, cx)).ok();
                        },
                    ));
                }
                menu
            })
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.0.read(cx);
        let tree_state = panel.tree.clone();
        v_flex()
            .size_full()
            .px(px(10.))
            .pt_2()
            .gap_1()
            .child(
                h_flex()
                    .pl_3()
                    .justify_between()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("library.title").into_owned())
                    .child(LibraryPanel::add_button(self.0.downgrade())),
            )
            .child(
                div().flex_1().min_h_0().child(
                    tree(&tree_state, |ix, entry, active, _, cx| {
                        let arrow = if entry.is_expanded() {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        };
                        let icon = if entry.is_root() {
                            IconName::Database
                        } else {
                            IconName::Folder
                        };
                        ListItem::new(ix).p_0().mb(px(3.)).rounded(px(8.)).child(
                            sidebar_row(("directory", ix).into(), active, cx)
                                .w_full()
                                .pl(px(entry.depth() as f32 * 12.))
                                .pr_2()
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .w(px(36.))
                                        .justify_center()
                                        .child(sidebar_icon(icon, active)),
                                )
                                .child(div().flex_1().truncate().child(entry.item().label.clone()))
                                .when(entry.is_folder(), |d| {
                                    d.child(Icon::new(arrow).size(px(12.)))
                                }),
                        )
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
            .px(px(10.))
            .gap(px(3.))
            .children(panel.roots.iter().map(|root| {
                let id = location(&root.id).0;
                let active = selected == Some(id);
                let label = root.label.clone();
                let key = root.id.clone();
                let tree = panel.tree.clone();
                sidebar_row(("library", id as usize).into(), active, cx)
                    .aria_label(label.clone())
                    .justify_center()
                    .child(sidebar_icon(IconName::Database, active))
                    .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                    .on_click(move |_, _, cx| {
                        tree.update(cx, |tree, cx| {
                            tree.set_selected_index(tree.index_of(&key), cx)
                        })
                    })
            }))
    }
}
