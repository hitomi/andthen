//! The in-memory directory is the source of truth. A submitted edit must
//! still match that directory. No API key is a field of the stored document.
pub mod profile;
mod selection;
#[cfg(test)]
mod tests;
use super::http::destination;
use crate::editor::Entry;
use andthen_core::{actions::service as rules, intelligence::transport::valid_key};
use andthen_storage::live::Live;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::{cell::RefCell, collections::HashSet};
use uuid::Uuid;

fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{200b}')
}

/// Preview, Keychain account and transport share one authority parser.
/// The URL parser preserves encoded path separators. Never append a second
/// completion route when the user supplied the full endpoint.
pub fn endpoint(address: &str) -> Option<String> {
    let mut url = destination(trim(address))?;
    let path = url.path().trim_end_matches('/');
    let mut route = path.to_owned();
    if !path.ends_with("/chat/completions") {
        route.push_str("/chat/completions");
    }
    url.set_path(&route);
    Some(url.to_string())
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Failure {
    Stale,
    Address,
    Name,
    Models,
    Language,
    Key,
    Platform,
    Recovery,
    Storage(i32),
}
type Result<T> = std::result::Result<T, Failure>;

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
enum Direct {
    TextTools,
    All,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
struct Model {
    id: Uuid,
    #[serde(flatten)]
    attributes: Attributes,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone)]
#[serde(rename_all = "camelCase")]
struct Attributes {
    name: String,
    max_images: i64,
    context_characters: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct_answers: Option<Direct>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone)]
struct Service {
    id: Uuid,
    name: String,
    address: String,
    models: Vec<Model>,
}

#[derive(Deserialize, Serialize, Clone)]
struct Settings {
    services: Vec<Service>,
    #[serde(rename = "defaultModelID", skip_serializing_if = "Option::is_none")]
    default: Option<Uuid>,
    language: String,
    templates: Vec<Entry>,
}

#[derive(Deserialize)]
struct Draft {
    id: String,
    #[serde(flatten)]
    attributes: Attributes,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Submission {
    original: Option<Service>,
    name: String,
    address: String,
    endpoint: String,
    key: String,
    remove_key: bool,
    models: Vec<Draft>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Update {
    service: Service,
    key: Option<String>,
    remove_key: bool,
}

struct Write {
    id: Uuid,
    endpoint: String,
    secret: Option<String>,
}

impl Service {
    fn summary(&self, include_models: bool) -> rules::Service {
        rules::Service {
            id: self.id,
            name: self.name.clone(),
            models: if include_models {
                self.models
                    .iter()
                    .map(|model| rules::Model {
                        id: model.id,
                        name: model.attributes.name.clone(),
                        context_characters: model.attributes.context_characters,
                        max_images: model.attributes.max_images,
                    })
                    .collect()
            } else {
                vec![]
            },
        }
    }
}

impl Settings {
    fn current(&self, id: Uuid) -> Option<&Service> {
        self.services.iter().find(|s| s.id == id)
    }

    fn plan(&self, service: &Service, moved: bool, replace: bool) -> Result<rules::Update> {
        let plan = rules::Change {
            service: service.summary(true),
            services: self
                .services
                .iter()
                .map(|old| old.summary(old.id == service.id))
                .collect(),
            has_default: self.default.is_some(),
            endpoint_changed: moved,
            replace_key: replace,
        }
        .plan();
        if plan.invalid_name {
            return Err(Failure::Name);
        }
        if plan.invalid_models {
            return Err(Failure::Models);
        }
        Ok(plan)
    }

    fn validate(&self) -> Result<()> {
        if trim(&self.language).is_empty() {
            return Err(Failure::Language);
        }
        let mut ids = HashSet::new();
        let mut models = HashSet::new();
        for service in &self.services {
            if !ids.insert(service.id) {
                return Err(Failure::Stale);
            }
            endpoint(&service.address).ok_or(Failure::Address)?;
            if service.models.iter().any(|model| !models.insert(model.id)) {
                return Err(Failure::Models);
            }
            self.plan(service, false, false)?;
        }
        Ok(())
    }

    fn submit(&mut self, edit: Submission) -> Result<Vec<Write>> {
        let old = edit.original.as_ref();
        let url = endpoint(&edit.address).ok_or(Failure::Address)?;
        if old.is_some_and(|s| self.current(s.id) != Some(s))
            || edit.endpoint != url
            || edit.remove_key
                && (!edit.key.is_empty()
                    || old.and_then(|s| endpoint(&s.address)).as_ref() != Some(&url))
        {
            return Err(Failure::Stale);
        }
        let mut ids = HashSet::new();
        let mut models = Vec::with_capacity(edit.models.len());
        for model in edit.models {
            let id = if model.id.is_empty() {
                Uuid::new_v4()
            } else {
                let id = Uuid::parse_str(&model.id).map_err(|_| Failure::Stale)?;
                if !old.is_some_and(|s| s.models.iter().any(|m| m.id == id)) {
                    return Err(Failure::Stale);
                }
                id
            };
            if !ids.insert(id) || !(0..=256).contains(&model.attributes.max_images) {
                return Err(Failure::Models);
            }
            models.push(Model {
                id,
                attributes: model.attributes,
            });
        }
        self.update(Update {
            service: Service {
                id: old.map_or_else(Uuid::new_v4, |s| s.id),
                name: edit.name,
                address: edit.address,
                models,
            },
            key: Some(edit.key),
            remove_key: edit.remove_key,
        })
    }

    fn update(&mut self, edit: Update) -> Result<Vec<Write>> {
        let Update {
            mut service,
            key,
            remove_key,
        } = edit;
        let id = service.id;
        let url = endpoint(&service.address).ok_or(Failure::Address)?;
        let previous = self.current(id).and_then(|old| endpoint(&old.address));
        let secret = key.filter(|k| !k.is_empty() && !remove_key);
        if secret.as_deref().is_some_and(|k| !valid_key(k)) {
            return Err(Failure::Key);
        }
        let plan = self.plan(
            &service,
            previous.as_ref().is_some_and(|old| old != &url),
            remove_key || secret.is_some(),
        )?;
        for i in plan.reset_ids {
            // Renaming a model must not retarget existing prompts or retries.
            service.models[i].id = Uuid::new_v4();
        }
        if plan.make_default {
            self.default = service.models.first().map(|m| m.id)
        }
        if let Some(existing) = self.services.iter_mut().find(|s| s.id == id) {
            *existing = service;
        } else {
            self.services.push(service);
        }
        let mut writes = Vec::new();
        if plan.key != rules::KeyPlan::Keep {
            // Clear stale credentials at a reused address even for a blank key.
            writes.push(Write {
                id,
                endpoint: url,
                secret,
            });
            if plan.key == rules::KeyPlan::Move {
                writes.push(Write {
                    id,
                    endpoint: previous.ok_or(Failure::Stale)?,
                    secret: None,
                });
            }
        }
        Ok(writes)
    }

    fn delete(&mut self, original: Service) -> Result<Vec<Write>> {
        if self.current(original.id) != Some(&original) {
            return Err(Failure::Stale);
        }
        self.services.retain(|s| s.id != original.id);
        if self.services.is_empty() {
            self.default = None;
        }
        if let Some(url) = endpoint(&original.address) {
            return Ok(vec![Write {
                id: original.id,
                endpoint: url,
                secret: None,
            }]);
        }
        Ok(vec![])
    }

    fn edit(&mut self, op: &str, data: &[u8]) -> Result<Vec<Write>> {
        match op {
            "save" => return self.submit(decode(data)?),
            "update" => return self.update(decode(data)?),
            "replace" => *self = decode(data)?,
            "templates" => self.templates = decode(data)?,
            "delete" => return self.delete(decode(data)?),
            "language" => {
                self.language =
                    trim(std::str::from_utf8(data).map_err(|_| Failure::Language)?).to_owned()
            }
            "default" if data.is_empty() => self.default = None,
            "default" => {
                let id = Uuid::try_parse_ascii(data).map_err(|_| Failure::Stale)?;
                if !self
                    .services
                    .iter()
                    .any(|s| s.models.iter().any(|m| m.id == id))
                {
                    return Err(Failure::Stale);
                }
                self.default = Some(id);
            }
            _ => return Err(Failure::Stale),
        }
        Ok(vec![])
    }
}

fn decode<T: serde::de::DeserializeOwned>(data: &[u8]) -> Result<T> {
    serde_json::from_slice(data).map_err(|_| Failure::Stale)
}

/// Save an opaque undo entry for each successful change. Previous secrets
/// never leave the platform or enter the preferences/GPUI snapshots.
pub trait Platform {
    fn write(&mut self, id: Uuid, url: &str, secret: Option<&str>) -> bool;
    fn restore_last(&mut self) -> bool;
    fn finish(&mut self, _committed: bool) {}
    fn prepare(&mut self, _bytes: &[u8]) -> bool {
        true
    }
}

pub(crate) struct Actions {
    pub templates: Vec<Entry>,
    pub targets: Vec<(Uuid, String, i64)>,
    pub language: String,
    pub default: Option<Uuid>,
}

pub struct Book {
    pub(super) recovery: RefCell<super::archive::Recovery>,
    revision: std::cell::Cell<isize>,
    current: RefCell<Settings>,
    vault: RefCell<Option<Box<dyn Platform>>>,
    store: Option<Arc<Live>>,
}
impl Book {
    fn committed(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        if self.store.is_some()
            && Self::desktop().is_some_and(|book| std::ptr::eq(book.as_ref(), self))
            && let Some(directory) = crate::workspace::DesktopWorkspace::conversations()
        {
            directory.settings_changed();
        }
    }

    pub(super) fn revision(&self) -> isize {
        self.revision.get()
    }

    pub fn open(store: Arc<Live>, defaults: &[u8]) -> Result<Self> {
        let saved = store
            .read(|db, _| db.preference("ai", "settings"))
            .map_err(Failure::Storage)?;
        let mut book = match saved {
            Some(bytes) => Self::load(&bytes)?,
            None if !defaults.is_empty() => Self::load(defaults)?,
            None => Self {
                recovery: Default::default(),
                revision: Default::default(),
                current: RefCell::new(Settings {
                    services: vec![],
                    default: None,
                    language: "简体中文".into(),
                    templates: andthen_core::actions::library::builtin_prompts()
                        .into_iter()
                        .map(Entry::from)
                        .collect(),
                }),
                vault: RefCell::default(),
                store: None,
            },
        };
        let mut current = book.current.borrow_mut();
        if current.templates.iter().any(Entry::script) {
            return Err(Failure::Stale);
        }
        current.templates.sort_by_key(|entry| !entry.pinned());
        drop(current);
        book.store = Some(store);
        Ok(book)
    }

    fn load(bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            recovery: Default::default(),
            revision: Default::default(),
            current: RefCell::new(decode(bytes)?),
            vault: RefCell::default(),
            store: None,
        })
    }

    pub fn projection(&self) -> Result<Vec<u8>> {
        let settings = self.current.try_borrow().map_err(|_| Failure::Stale)?;
        serde_json::to_vec(&*settings).map_err(|_| Failure::Stale)
    }

    pub(crate) fn has_template(&self, id: Uuid) -> bool {
        self.current
            .try_borrow()
            .is_ok_and(|s| s.templates.iter().any(|entry| entry.enabled_as(id)))
    }

    pub(crate) fn inventory<T>(&self, consume: impl FnOnce(&[Entry], &str) -> T) -> Option<T> {
        let settings = self.current.try_borrow().ok()?;
        Some(consume(&settings.templates, &settings.language))
    }

    pub(crate) fn templates(&self) -> Result<Vec<Entry>> {
        Ok(self
            .current
            .try_borrow()
            .map_err(|_| Failure::Stale)?
            .templates
            .clone())
    }

    pub(crate) fn actions(&self) -> Result<Actions> {
        let settings = self.current.try_borrow().map_err(|_| Failure::Stale)?;
        let mut targets = Vec::new();
        for service in &settings.services {
            if endpoint(&service.address).is_none() {
                continue;
            }
            targets.extend(service.models.iter().map(|model| {
                (
                    model.id,
                    format!("{} · {}", service.name, model.attributes.name),
                    model.attributes.max_images,
                )
            }));
        }
        Ok(Actions {
            templates: settings.templates.clone(),
            language: settings.language.clone(),
            default: settings.default,
            targets,
        })
    }

    pub(crate) fn commit_actions(&self, expected: &[Entry], templates: &[Entry]) -> Result<()> {
        let mut current = self.current.try_borrow_mut().map_err(|_| Failure::Stale)?;
        if current.templates != expected || templates.iter().any(Entry::script) {
            return Err(Failure::Stale);
        }
        let store = self.store.as_ref().ok_or(Failure::Stale)?;
        let mut next = current.clone();
        next.templates = templates.to_owned();
        next.validate()?;
        let bytes = serde_json::to_vec(&next).map_err(|_| Failure::Stale)?;
        store
            .write(|db| db.set_preference("ai", "settings", &bytes))
            .map_err(Failure::Storage)?;
        *current = next;
        drop(current);
        self.committed();
        Ok(())
    }

    pub fn apply(&self, op: &str, input: &[u8], port: &mut impl Platform) -> Result<()> {
        // Keychain can enter a nested event loop. Don't let a second edit
        // observe a half-committed change or replace this operation's journal.
        if self.store.is_some() && matches!(op, "replace" | "update" | "templates") {
            // Durable edits must validate the current entry before committing.
            return Err(Failure::Stale);
        }
        self.transaction(|next| next.edit(op, input), port)
    }

    fn transaction(
        &self,
        edit: impl FnOnce(&mut Settings) -> Result<Vec<Write>>,
        port: &mut dyn Platform,
    ) -> Result<()> {
        let mut current = self.current.try_borrow_mut().map_err(|_| Failure::Stale)?;
        let mut next = current.clone();
        let writes = edit(&mut next)?;
        next.validate()?;
        let bytes = serde_json::to_vec(&next).map_err(|_| Failure::Stale)?;
        let mut done = 0;
        for write in &writes {
            if !port.write(write.id, &write.endpoint, write.secret.as_deref()) {
                break;
            }
            done += 1;
        }
        let mut failure = Failure::Platform;
        if done == writes.len() && (self.store.is_some() || port.prepare(&bytes)) {
            // No Keychain or UI callbacks under the catalog lease.
            let commit = match &self.store {
                Some(store) => store.write(|db| db.set_preference("ai", "settings", &bytes)),
                None => Ok(()),
            };
            match commit {
                Ok(()) => {
                    *current = next;
                    drop(current);
                    self.committed();
                    return Ok(());
                }
                Err(code) => failure = Failure::Storage(code),
            }
        }
        for _ in 0..done {
            if !port.restore_last() {
                failure = Failure::Recovery;
            }
        }
        Err(failure)
    }
}

/// Resolve from the live book, never from an address sent by a view.
/// Release the borrow before consulting the clipboard or a platform adapter.
impl Book {
    pub(super) fn destination(
        &self,
        id: Option<Uuid>,
        template: &serde_json::Value,
    ) -> Option<super::delivery::Target> {
        let settings = self.current.try_borrow().ok()?;
        let current = serde_json::from_value::<Entry>(template.clone())
            .ok()
            .is_some_and(|entry| settings.templates.contains(&entry));
        let selected = settings.services.iter().find_map(|service| {
            let model = service.models.iter().find(|m| Some(m.id)==id)?;
            Some(serde_json::json!({
                "serviceID":service.id, "service":service.name, "url":endpoint(&service.address)?, "model":model,
            }))
        });
        Some(super::delivery::Target {
            store: self.store.clone()?,
            selected,
            current,
            language: settings.language.clone(),
            services: settings.services.iter().any(|s| !s.models.is_empty()),
        })
    }
}
