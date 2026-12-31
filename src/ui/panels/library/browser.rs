use super::*;
use andthen::library::Query;
use std::collections::HashSet;

const PAGE: usize = 200;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Folder {
    pub(super) library: i64,
    pub(super) path: PathBuf,
}

impl Folder {
    pub(super) fn root(library: i64) -> Self {
        Self {
            library,
            path: PathBuf::new(),
        }
    }
}

#[derive(Default)]
pub(super) struct Browser {
    folder: Option<Folder>,
    loaded: Option<Folder>,
    items: Vec<Item>,
    selected: Option<usize>,
    more: bool,
    page: Option<PendingPage>,
}

struct PendingPage {
    replace: bool,
    _task: Task<()>,
}

impl LibraryPanel {
    pub(super) fn items(&self) -> &[Item] {
        &self.browser.items
    }

    pub(super) fn selected(&self) -> Option<usize> {
        self.browser.selected
    }

    pub(super) fn selected_item(&self) -> Option<&Item> {
        self.selected().and_then(|ix| self.items().get(ix))
    }

    pub(super) fn select(&mut self, ix: usize) -> bool {
        if self.changing_folder() || ix >= self.items().len() {
            return false;
        }
        self.navigation += 1;
        self.browser.selected = Some(ix);
        true
    }

    pub(super) fn current_library(&self) -> Option<i64> {
        self.current_folder().map(|folder| folder.library)
    }

    pub(super) fn current_folder(&self) -> Option<&Folder> {
        self.browser.folder.as_ref()
    }

    pub(in crate::ui) fn in_folder(&self) -> bool {
        self.current_folder().is_some()
    }

    pub(super) fn changing_folder(&self) -> bool {
        self.browser.folder != self.browser.loaded
    }

    pub(super) fn loading(&self) -> bool {
        self.loading_catalog || self.browser.page.is_some()
    }

    pub(super) fn has_more(&self) -> bool {
        self.browser.more
    }

    pub(super) fn browse(&mut self, folder: Option<Folder>, cx: &mut Context<Self>) {
        if self.browser.folder == folder {
            return;
        }
        self.browser.folder = folder;
        self.browser.selected = None;
        self.reveal_selection = false;
        self.scroll = UniformListScrollHandle::new();
        self.reload(cx);
    }

    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.thumbnails.cancel();
        self.error = None;
        self.load_page(true, cx);
        cx.notify();
    }

    pub(super) fn next_page(&mut self, cx: &mut Context<Self>) {
        if self.browser.more && self.browser.page.is_none() {
            self.load_page(false, cx);
        }
    }

    fn load_page(&mut self, replace: bool, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let result = read_page(&this, replace, cx).await;
            let _ = this.update(cx, |this, cx| {
                this.browser.page = None;
                match result {
                    Ok((items, more)) => {
                        this.browser.more = more;
                        if replace {
                            this.browser.loaded = this.browser.folder.clone();
                            this.update_items(|current| *current = items, cx);
                            if this.items().is_empty() {
                                this.thumbnails.trim(0, cx);
                            }
                        } else {
                            this.browser.items.extend(items);
                        }
                    }
                    Err(e) => {
                        if this.changing_folder() {
                            this.browser.items.clear();
                            this.browser.loaded = this.browser.folder.clone();
                        }
                        this.browser.more = false;
                        this.error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        });
        self.browser.page = Some(PendingPage {
            replace,
            _task: task,
        });
    }

    fn update_items(&mut self, update: impl FnOnce(&mut Vec<Item>), cx: &mut Context<Self>) {
        let selected = self
            .selected_item()
            .map(|i| (i.library, i.path.clone(), i.modified_ns, i.bytes));
        update(&mut self.browser.items);
        let Some((library, path, modified, bytes)) = selected else {
            return;
        };
        self.browser.selected = self
            .items()
            .iter()
            .position(|i| i.library == library && i.path == path);
        let changed = self
            .selected_item()
            .is_some_and(|i| (i.modified_ns, i.bytes) != (modified, bytes));
        self.sync_preview(changed, cx);
    }

    pub(super) fn insert_items(
        &mut self,
        added: impl IntoIterator<Item = Item>,
        cx: &mut Context<Self>,
    ) {
        let mut folders = HashSet::new();
        let mut updates = HashMap::new();
        for item in added {
            if let Some(parent) = item.path.parent().filter(|p| !p.as_os_str().is_empty())
                && folders.insert((item.library, parent.to_owned()))
            {
                self.refresh_folders(item.library, parent, cx);
            }
            if let Some(folder) = self.current_folder()
                && (folder.library != item.library || !item.path.starts_with(&folder.path))
            {
                continue;
            }
            updates
                .entry(item.library)
                .or_insert_with(HashMap::new)
                .insert(item.path.clone(), item);
        }
        if updates.is_empty() {
            return;
        }
        // A pending query may contain an older version of a recording.
        let pending = self.browser.page.take();
        if pending.as_ref().is_some_and(|page| page.replace) {
            self.reload(cx);
            return;
        }
        let end = self
            .items()
            .last()
            .filter(|_| self.has_more())
            .map(Item::sort_key);
        self.update_items(
            |items| {
                items.retain(|item| {
                    !updates
                        .get(&item.library)
                        .is_some_and(|paths| paths.contains_key(&item.path))
                });
                items.extend(
                    updates
                        .into_values()
                        .flat_map(HashMap::into_values)
                        .filter(|item| end.is_none_or(|key| item.sort_key() <= key)),
                );
                items.sort_by_key(Item::sort_key);
            },
            cx,
        );
        if pending.is_some() || self.items().is_empty() {
            self.next_page(cx);
        }
        cx.notify();
    }
}

async fn read_page(
    panel: &WeakEntity<LibraryPanel>,
    replace: bool,
    cx: &mut AsyncApp,
) -> anyhow::Result<(Vec<Item>, bool)> {
    let (folder, after, limit, preload) = panel.read_with(cx, |panel, _| {
        let folder = panel.browser.folder.clone();
        if !replace {
            return (
                folder,
                panel.items().last().map(Item::sort_key),
                PAGE,
                false,
            );
        }
        let fresh = panel.changing_folder() || panel.items().is_empty();
        let keep = if fresh { 0 } else { panel.items().len() };
        let limit = PAGE.max(keep).max(panel.preload_count);
        (folder, None, limit, fresh && panel.preload_count > 0)
    })?;
    let query = move |after, limit| {
        let libraries = Libraries::local()?;
        let query = Query {
            after,
            limit: Some(limit),
            recursive: true,
            ..Default::default()
        };
        match &folder {
            Some(folder) => libraries.get(folder.library)?.query(&Query {
                directory: Some(&folder.path),
                ..query
            }),
            None => libraries.query(&query),
        }
    };
    let first = query.clone();
    let mut items = cx
        .background_spawn(async move { first(after, limit) })
        .await?;
    let mut more = items.len() == limit;
    if preload {
        items = thumbnails::preload(panel, items, cx).await;
    }

    // A refresh can push the selection past the loaded pages. The user can
    // keep browsing while we fetch the missing part.
    let mut checked = None;
    while replace && more {
        let selected = panel.read_with(cx, |panel, _| {
            panel.selected_item().map(|i| (i.library, i.path.clone()))
        })?;
        if selected == checked {
            break;
        }
        let Some((id, path)) = selected else { break };
        if items.iter().any(|i| i.library == id && i.path == path) {
            break;
        }
        checked = Some((id, path.clone()));
        let fetch = query.clone();
        (items, more) = cx
            .background_spawn(async move {
                if let Some(target) = Libraries::local()?.get(id)?.get(&path)? {
                    while more
                        && items
                            .last()
                            .is_some_and(|i| i.sort_key() < target.sort_key())
                    {
                        let page = fetch(items.last().map(Item::sort_key), PAGE)?;
                        more = page.len() == PAGE;
                        items.extend(page);
                    }
                }
                Ok::<_, anyhow::Error>((items, more))
            })
            .await?;
    }
    Ok((items, more))
}
