use super::*;
use crate::ui::{components::inactive_icon, warn};
use anyhow::Result;

impl LibraryPanel {
    fn import_targets(&self) -> Vec<(i64, String, bool)> {
        let current = self.current_library();
        self.roots
            .iter()
            .filter(|&(&id, root)| {
                !root.offline && !root.options.read_only && current.is_none_or(|lib| lib == id)
            })
            .map(|(&id, root)| (id, root.options.name.clone(), root.importing))
            .collect()
    }

    pub(super) fn import_button(&self, cx: &Context<Self>) -> AnyElement {
        let targets = self.import_targets();
        let hint = shortcut_hint(t!("library.import").into_owned(), "library", "import", cx);
        let id = "import-assets";
        match targets.as_slice() {
            [] => inactive_icon(
                id,
                IconName::Plus,
                t!("library.unavailable").into_owned(),
                false,
            )
            .into_any_element(),
            [(_, _, true)] => inactive_icon(id, IconName::Plus, hint, true).into_any_element(),
            [(target, _, false)] => {
                let target = *target;
                icon_button(
                    id,
                    IconName::Plus,
                    hint,
                    cx.listener(move |this, _, _, cx| this.import(target, cx)),
                )
                .into_any_element()
            }
            _ => {
                let view = cx.weak_entity();
                icon_menu(id, IconName::Plus, hint, move |mut menu, _, _| {
                    for (id, name, importing) in &targets {
                        let view = view.clone();
                        let id = *id;
                        menu = menu.item(
                            PopupMenuItem::new(name.clone())
                                .disabled(*importing)
                                .on_click(move |_, _, cx| {
                                    let _ = view.update(cx, |this, cx| this.import(id, cx));
                                }),
                        );
                    }
                    menu
                })
                .into_any_element()
            }
        }
    }

    pub(super) fn prompt_import(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut targets = self.import_targets();
        targets.retain(|(_, _, busy)| !busy);
        match targets.as_slice() {
            [] => return false,
            [(id, _, _)] => self.import(*id, cx),
            _ => {
                let mut choices = targets
                    .iter()
                    .map(|(_, name, _)| PromptButton::Other(name.clone().into()))
                    .collect::<Vec<_>>();
                choices.push(PromptButton::Cancel(
                    t!("global.cancel").into_owned().into(),
                ));
                let choice =
                    window.prompt(PromptLevel::Info, &t!("library.import"), None, &choices, cx);
                cx.spawn(async move |this, cx| {
                    if let Ok(i) = choice.await
                        && let Some(&(id, _, _)) = targets.get(i)
                    {
                        let _ = this.update(cx, |panel, cx| panel.import(id, cx));
                    }
                })
                .detach();
            }
        }
        true
    }

    fn import(&mut self, id: i64, cx: &mut Context<Self>) {
        let dir = self
            .current_folder()
            .filter(|f| f.library == id && !f.path.as_os_str().is_empty())
            .map(|f| f.path.clone());
        let Some(root) = self.roots.get_mut(&id) else {
            return;
        };
        if root.importing || root.options.read_only || root.offline {
            return;
        }
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t!("library.import").into_owned().into()),
        });
        root.importing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: Result<(Vec<Item>, Vec<String>)> = async {
                let Some(paths) = files.await?? else {
                    return Ok((Vec::new(), Vec::new()));
                };
                cx.background_spawn(async move {
                    let libraries = Libraries::local()?;
                    let library = libraries.get(id)?;
                    let mut added = Vec::new();
                    let mut failures = Vec::new();
                    for path in paths {
                        match library.import(&path, dir.as_deref()) {
                            Ok(dest) => match library.get(&dest) {
                                Ok(Some(item)) => added.push(item),
                                _ => failures.push(
                                    t!("library.unindexed", path = dest.display()).into_owned(),
                                ),
                            },
                            Err(error) => failures.push(format!("{} · {error}", path.display())),
                        }
                    }
                    Ok((added, failures))
                })
                .await
            }
            .await;
            this.update(cx, |this, cx| {
                if let Some(root) = this.roots.get_mut(&id) {
                    root.importing = false;
                }
                match result {
                    Err(e) => warn(&e.to_string(), cx),
                    Ok((added, failures)) => {
                        this.insert_items(added, cx);
                        if !failures.is_empty() {
                            warn(&failures.join("\n"), cx);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
