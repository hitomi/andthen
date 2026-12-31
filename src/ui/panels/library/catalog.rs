use super::*;
use crate::media_file;
use andthen::library::Library;
use anyhow::Result;

#[derive(Clone, Copy)]
pub(super) enum Add {
    Create,
    Mount,
}

#[derive(Default)]
pub(super) struct DestinationState {
    current: Option<i64>,
    choice: u64,
    task: Option<Task<()>>,
}

pub(super) struct LibraryRoot {
    pub(super) node: TreeItem,
    pub(super) path: PathBuf,
    pub(super) options: Options,
    pub(super) draft: Option<settings::LibraryPage>,
    pub(super) offline: bool,
    pub(super) scanning: bool,
    pub(super) importing: bool,
}

impl LibraryRoot {
    pub(super) fn update_label(&mut self) {
        self.node.label = if self.offline {
            format!("{} · {}", self.options.name, t!("library.offline")).into()
        } else {
            self.options.name.clone().into()
        };
    }

    fn new(library: &Library) -> Self {
        Self {
            path: library.root().to_owned(),
            node: TreeItem::new(format!("{}/", library.id()), library.options().name.clone()),
            options: library.options().clone(),
            draft: None,
            offline: false,
            scanning: false,
            importing: false,
        }
    }
}

impl LibraryPanel {
    pub(super) fn load_libraries(&mut self, rescan: bool, cx: &mut Context<Self>) {
        self.loading_catalog = true;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async { Libraries::local()?.list() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading_catalog = false;
                match result {
                    Ok(libraries) => {
                        this.libraries_loaded = true;
                        for library in libraries {
                            this.roots
                                .entry(library.id())
                                .or_insert_with(|| LibraryRoot::new(&library));
                        }
                        for destination in [Destination::Screenshots, Destination::Clipboard] {
                            this.update_destination(destination, cx, move |libraries| {
                                Ok(libraries
                                    .destination(destination)?
                                    .map(|library| library.id()))
                            });
                        }
                        this.sync_tree(cx);
                        cx.emit(LibraryChange::Settings);
                        this.reload(cx);
                        this.scan_all(rescan, cx);
                    }
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn pick(
        &mut self,
        action: Add,
        destination: Option<Destination>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result: Result<_> = async {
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
                // Only a confirmed choice supersedes an earlier mount.
                let choice = this.update(cx, |panel, _| match destination {
                    Some(target) => panel.next_choice(target),
                    None => {
                        panel.navigation += 1;
                        panel.navigation
                    }
                })?;
                cx.background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = match action {
                        Add::Create => libraries.create(&path, Options::default())?,
                        Add::Mount => libraries.mount(&path, Options::default())?,
                    };
                    Ok(Some((library, choice)))
                })
                .await
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some((library, choice))) => {
                    let id = library.id();
                    this.roots.insert(id, LibraryRoot::new(&library));
                    this.sync_tree(cx);
                    if let Some(target) = destination {
                        if this.destinations[&target].choice == choice {
                            this.set_destination(target, Some(id), cx);
                        }
                    } else if this.navigation == choice {
                        this.navigate(Some(Folder::root(id)), cx);
                    }
                    this.scan(id, true, cx);
                    cx.emit(LibraryChange::Settings);
                }
                Ok(None) => {}
                Err(e) => crate::ui::warn(&e.to_string(), cx),
            });
        })
        .detach();
    }

    pub(super) fn destination(&self, destination: Destination) -> Option<i64> {
        self.destinations.get(&destination)?.current
    }

    fn next_choice(&mut self, destination: Destination) -> u64 {
        let state = self.destinations.entry(destination).or_default();
        state.choice += 1;
        state.choice
    }

    pub(super) fn set_destination(
        &mut self,
        destination: Destination,
        id: Option<i64>,
        cx: &mut Context<Self>,
    ) {
        self.next_choice(destination);
        self.update_destination(destination, cx, move |libraries| {
            libraries.set_destination(destination, id)?;
            Ok(id)
        });
    }

    // Order the initial read and subsequent writes separately for each destination.
    fn update_destination(
        &mut self,
        destination: Destination,
        cx: &mut Context<Self>,
        update: impl FnOnce(&Libraries) -> Result<Option<i64>> + Send + 'static,
    ) {
        let state = self.destinations.entry(destination).or_default();
        let previous = state.task.take();
        state.task = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx
                .background_spawn(async move { update(Libraries::local()?) })
                .await;
            match result {
                Ok(id) => {
                    let _ = this.update(cx, |panel, cx| {
                        let state = panel.destinations.entry(destination).or_default();
                        if state.current != id {
                            state.current = id;
                            cx.emit(LibraryChange::Settings);
                        }
                    });
                }
                Err(err) => cx.update(|cx| crate::ui::warn(&err.to_string(), cx)),
            }
        }));
    }

    pub(super) fn check_pending(this: WeakEntity<Self>, cx: &mut App) {
        cx.spawn(async move |cx| {
            let folder = cx
                .background_spawn(async { media_file::pending_folder() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.pending_folder != folder {
                    this.pending_folder = folder;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        Self::check_pending(cx.weak_entity(), cx);
        if self.libraries_loaded {
            self.reload(cx);
            self.scan_all(true, cx);
        } else if !self.loading_catalog {
            self.load_libraries(true, cx);
        }
    }

    fn scan_all(&mut self, rescan: bool, cx: &mut Context<Self>) {
        self.error = None;
        for id in self.roots.keys().copied().collect::<Vec<_>>() {
            self.scan(id, rescan, cx);
        }
    }

    fn scan(&mut self, id: i64, rescan: bool, cx: &mut Context<Self>) {
        let Some(root) = self.roots.get_mut(&id) else {
            return;
        };
        if root.scanning {
            return;
        }
        root.scanning = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = libraries.get(id)?;
                    if !library.online() {
                        return Ok(None);
                    }
                    let changed = rescan && library.rescan()?;
                    let folders = library.has_subdirectories(std::path::Path::new(""))?;
                    Ok::<_, anyhow::Error>(Some((changed, folders)))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(root) = this.roots.get_mut(&id) else {
                    return;
                };
                root.scanning = false;
                match result {
                    Ok(status) => {
                        let was_offline = root.offline;
                        root.offline = status.is_none();
                        root.update_label();
                        if let Some((_, folders)) = status {
                            if !folders {
                                root.node.children.clear();
                            }
                            root.node.clone().folder(folders);
                        }
                        if was_offline != root.offline {
                            cx.emit(LibraryChange::Settings);
                        }
                        this.sync_tree(cx);
                        if let Some((changed, _)) = status {
                            this.refresh_expanded(id, cx);
                            if (changed || was_offline)
                                && this.current_library().is_none_or(|current| current == id)
                            {
                                this.reload(cx);
                            }
                        }
                    }
                    Err(err) => crate::ui::warn(&format!("{} · {err}", root.options.name), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
