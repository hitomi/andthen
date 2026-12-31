//! Read keys only for the request that needs them. Editors can replace or clear a saved key without reading it.
use super::*;
use crate::ui::warn;
use andthen::actions::{Credentials, Definitions, FieldType};
use gpui_component::{WindowExt, notification::Notification};
use serde_json::Value;

fn target(id: Uuid) -> String {
    // This is a persistent credential key, independent of the app's bundle ID.
    format!("app.hitomi.AndThen.Next.actions.{id}")
}

pub(super) fn read(id: Uuid, cx: &App) -> impl Future<Output = anyhow::Result<String>> + use<> {
    let read = cx.read_credentials(&target(id));
    async move {
        read.await
            .ok()
            .flatten()
            .and_then(|(_, bytes)| String::from_utf8(bytes).ok())
            .with_context(|| t!("actions.secret_read_failed").into_owned())
    }
}

// Changing a key gets a new ID so a failed save never overwrites the previous key.
fn updated(fields: &Definitions, old: &Values, ids: &Credentials, new: &Values) -> Credentials {
    fields
        .iter()
        .filter(|(_, f)| f.kind == FieldType::Secret)
        .filter_map(|(name, _)| {
            if new.get(name)?.is_null() {
                return Some((name.clone(), *ids.get(name)?));
            }
            let value = new.get(name)?.as_str()?;
            let previous = old.get(name).and_then(Value::as_str).unwrap_or_default();
            let id = if value.is_empty() {
                return None;
            } else if value == previous
                && let Some(id) = ids.get(name)
            {
                *id
            } else {
                Uuid::new_v4()
            };
            Some((name.clone(), id))
        })
        .collect()
}

type Writes = Vec<(Uuid, Task<anyhow::Result<()>>)>;

fn write_keys(ids: &Credentials, values: &Values, cx: &App) -> Writes {
    let stored = &cx.global::<Catalog>().stored_keys;
    ids.iter()
        .filter(|(_, id)| !stored.contains(id))
        .filter_map(|(key, &id)| {
            let value = values.get(key)?.as_str()?;
            Some((
                id,
                cx.write_credentials(&target(id), "AndThen", value.as_bytes()),
            ))
        })
        .collect()
}

fn discard(ids: Vec<Uuid>, cx: &App) {
    for id in ids {
        let remove = cx.delete_credentials(&target(id));
        cx.spawn(async move |cx| {
            if remove.await.is_err() {
                cx.update(|cx| warn(&t!("actions.secret_delete_failed"), cx));
            }
        })
        .detach();
    }
}

pub(in crate::ui::panels) fn save_variable(
    name: &str,
    mut value: Variable,
    cx: &mut App,
) -> Task<Option<()>> {
    let name = name.to_owned();
    let token = Uuid::new_v4();
    cx.global_mut::<Catalog>()
        .saving_variables
        .insert(name.clone(), token);
    let mut writes = Vec::new();
    value.credential = (value.secret && !value.value.is_empty()).then(Uuid::new_v4);
    if let Some(id) = value.credential {
        writes.push((
            id,
            cx.write_credentials(&target(id), "AndThen", value.value.as_bytes()),
        ));
    }
    Catalog::save(writes, cx, move |catalog| {
        if catalog.saving_variables.remove(&name) != Some(token) {
            return None;
        }
        catalog.variables.insert(name, value);
        catalog.variable_revision += 1;
        Some(())
    })
}

pub(in crate::ui::panels) fn delete_variable(
    name: String,
    window: &mut Window,
    cx: &mut App,
    restore: impl Fn(&str, &mut App) + 'static,
) {
    let mut catalog = cx.global::<Catalog>().clone();
    let Some(previous) = catalog.variables.remove(&name) else {
        return;
    };
    catalog.saving_variables.remove(&name);
    catalog.variable_revision += 1;
    let notice = Notification::info(t!("variables.deleted", name = &name).into_owned()).on_click(
        move |_, _, cx| {
            let mut catalog = cx.global::<Catalog>().clone();
            if catalog.variables.contains_key(&name) {
                warn(&t!("variables.duplicate"), cx);
                return;
            }
            catalog.variables.insert(name.clone(), previous.clone());
            catalog.variable_revision += 1;
            if catalog.commit(cx) {
                restore(&name, cx);
            }
        },
    );
    catalog.commit_with_undo(notice, window, cx);
}

impl Catalog {
    pub(super) fn resolve(
        invocation: Arc<Invocation>,
        cx: &App,
    ) -> Task<anyhow::Result<andthen_javascript::Call>> {
        let catalog = cx.global::<Self>();
        let mut vars = catalog.variables.clone();
        let required = invocation.required_keys(&vars);
        if !required.is_subset(&catalog.stored_keys) {
            return Task::ready(Err(anyhow::anyhow!("{}", t!("actions.binding_changed"))));
        }
        let reads: Vec<_> = required.into_iter().map(|id| (id, read(id, cx))).collect();
        cx.background_spawn(async move {
            let mut keys = HashMap::new();
            for (id, read) in reads {
                keys.insert(id, read.await?);
            }
            for var in vars.values_mut().filter(|v| v.secret) {
                if let Some(key) = var.credential.and_then(|id| keys.get(&id)) {
                    var.value.clone_from(key);
                }
            }
            invocation.call(&vars, &keys)
        })
    }

    pub(super) fn save_settings(s: usize, values: Values, cx: &mut App) -> Task<Option<()>> {
        let script = &cx.global::<Self>().scripts[s];
        let id = script.id;
        let credentials = updated(
            &script.meta.settings,
            &script.settings,
            &script.credentials,
            &values,
        );
        let writes = write_keys(&credentials, &values, cx);
        Self::save(writes, cx, move |catalog| {
            let script = catalog.scripts.iter_mut().find(|s| s.id == id)?;
            script.credentials = credentials;
            script.settings = values;
            Some(())
        })
    }

    pub(super) fn save_preset((s, i): Id, mut action: Action, cx: &mut App) -> Task<Option<usize>> {
        let script = &cx.global::<Self>().scripts[s];
        let id = script.id;
        let empty = Action::default();
        let old = script.actions.get(i);
        let previous = old.map(|a| a.id);
        let old = old.unwrap_or(&empty);
        action.credentials = updated(
            &script.meta.params,
            &old.params,
            if previous.is_some() {
                &old.credentials
            } else {
                &action.credentials
            },
            &action.params,
        );
        let mut writes = write_keys(&action.credentials, &action.params, cx);
        // A duplicate whose key was unavailable can retry copying it on save.
        if previous.is_none() {
            for (name, id) in &mut action.credentials {
                if !action.params.get(name).is_some_and(Value::is_null) {
                    continue;
                }
                let value = read(*id, cx);
                *id = Uuid::new_v4();
                let url = target(*id);
                writes.push((
                    *id,
                    cx.spawn(async move |cx| {
                        let value = value.await?;
                        cx.update(|cx| cx.write_credentials(&url, "AndThen", value.as_bytes()))
                            .await
                    }),
                ));
            }
        }
        Self::save(writes, cx, move |catalog| {
            let script = catalog.scripts.iter_mut().find(|s| s.id == id)?;
            let i = if let Some(previous) = previous {
                let index = script.actions.iter().position(|a| a.id == previous)?;
                script.actions[index] = action;
                index
            } else {
                script.actions.push(action);
                script.actions.len() - 1
            };
            Some(i)
        })
    }

    pub(super) fn keys(&self) -> HashSet<Uuid> {
        let mut keys: HashSet<_> = self
            .variables
            .values()
            .filter_map(|v| v.credential)
            .collect();
        for script in &self.scripts {
            keys.extend(script.credentials.values());
            keys.extend(script.inactive.iter().filter_map(|f| f.credential));
            for preset in &script.actions {
                keys.extend(preset.credentials.values());
                keys.extend(preset.inactive.iter().filter_map(|f| f.credential));
            }
        }
        keys
    }

    // Apply just this edit to the latest catalog after the keychain write finishes.
    fn save<T: 'static>(
        writes: Writes,
        cx: &mut App,
        apply: impl FnOnce(&mut Self) -> Option<T> + 'static,
    ) -> Task<Option<T>> {
        let commit = move |cx: &mut App| {
            let mut catalog = cx.global::<Self>().clone();
            let result = apply(&mut catalog)?;
            catalog.commit(cx).then_some(result)
        };
        if writes.is_empty() {
            return Task::ready(commit(cx));
        }
        cx.spawn(async move |cx| {
            let mut saved = Vec::new();
            let count = writes.len();
            for (id, result) in writes {
                if result.await.is_ok() {
                    saved.push(id);
                }
            }
            cx.update(|cx| {
                if saved.len() != count {
                    warn(&t!("actions.secret_write_failed"), cx);
                } else if let Some(result) = commit(cx) {
                    return Some(result);
                }
                discard(saved, cx);
                None
            })
        })
    }

    pub(super) fn commit(self, cx: &mut App) -> bool {
        let Some(removed) = self.persist(cx) else {
            return false;
        };
        discard(removed, cx);
        true
    }

    pub(super) fn commit_with_undo(
        self,
        notice: Notification,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(removed) = self.persist(cx) else {
            return false;
        };
        // Keep the original keychain entries alive while the toast offers undo.
        window.push_notification(
            notice.on_close(move |_, cx| {
                let kept = &cx.global::<Catalog>().stored_keys;
                discard(
                    removed
                        .iter()
                        .copied()
                        .filter(|id| !kept.contains(id))
                        .collect(),
                    cx,
                );
            }),
            cx,
        );
        true
    }

    fn persist(mut self, cx: &mut App) -> Option<Vec<Uuid>> {
        if self.unavailable.is_some() {
            return None;
        }
        if let Err(error) = preferences::write(FILE, &self) {
            warn(&t!("actions.save_failed", error = error.to_string()), cx);
            return None;
        }
        let current = self.keys();
        let removed = self.stored_keys.difference(&current).copied().collect();
        self.stored_keys = current;
        self.install(cx);
        Some(removed)
    }
}
