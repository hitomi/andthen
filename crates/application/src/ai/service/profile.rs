//! UI-facing service editor. Identity checks, credential writes and the
//! preferences commit all use the same workspace Book as the HTTP driver.
use super::*;
use std::rc::Rc;

#[derive(Clone, PartialEq)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub max_images: usize,
    pub context_characters: i64,
    pub direct_answers: Option<String>,
}
impl Default for ModelRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            max_images: 0,
            context_characters: 128000,
            direct_answers: None,
        }
    }
}
#[derive(Clone, PartialEq)]
pub struct ProviderRow {
    pub id: String,
    pub name: String,
    pub address: String,
    pub models: Vec<ModelRow>,
}

#[derive(Default)]
pub struct Profile {
    pub services: Vec<ProviderRow>,
    pub selected: Option<String>,
    pub language: String,
}

// Write-only. In particular, no serializer, Debug or log projection can
// accidentally include the user's replacement credential.
pub struct Edit {
    pub original: Option<ProviderRow>,
    pub name: String,
    pub address: String,
    pub endpoint: String,
    pub key: String,
    pub remove_key: bool,
    pub models: Vec<ModelRow>,
}

pub enum Change {
    Save(Edit),
    Delete(ProviderRow),
    Language(String),
    Default(String),
}

impl From<&Service> for ProviderRow {
    fn from(service: &Service) -> Self {
        Self {
            id: service.id.to_string(),
            name: service.name.clone(),
            address: service.address.clone(),
            models: service
                .models
                .iter()
                .map(|m| ModelRow {
                    id: m.id.to_string(),
                    name: m.attributes.name.clone(),
                    max_images: m.attributes.max_images.max(0) as usize,
                    context_characters: m.attributes.context_characters,
                    direct_answers: m.attributes.direct_answers.as_ref().map(|d| match d {
                        Direct::TextTools => "textTools".into(),
                        Direct::All => "all".into(),
                    }),
                })
                .collect(),
        }
    }
}

impl TryFrom<ModelRow> for Draft {
    type Error = Failure;
    fn try_from(row: ModelRow) -> Result<Self> {
        Ok(Self {
            id: row.id,
            attributes: Attributes {
                name: row.name,
                max_images: row.max_images.try_into().map_err(|_| Failure::Models)?,
                context_characters: row.context_characters,
                direct_answers: match row.direct_answers.as_deref() {
                    Some("textTools") => Some(Direct::TextTools),
                    Some("all") => Some(Direct::All),
                    Some(_) => return Err(Failure::Models),
                    None => None,
                },
            },
        })
    }
}

impl Settings {
    fn original(&self, source: &ProviderRow) -> Result<Service> {
        let id = Uuid::parse_str(&source.id).map_err(|_| Failure::Stale)?;
        self.current(id)
            .filter(|service| ProviderRow::from(*service) == *source)
            .cloned()
            .ok_or(Failure::Stale)
    }
    pub(super) fn change(&mut self, change: Change) -> Result<Vec<Write>> {
        match change {
            Change::Delete(old) => {
                let existing = self.original(&old)?;
                self.delete(existing)
            }
            Change::Default(id) => self.edit("default", id.as_bytes()),
            Change::Language(language) => self.edit("language", language.as_bytes()),
            Change::Save(edit) => {
                let original = edit
                    .original
                    .as_ref()
                    .map(|row| self.original(row))
                    .transpose()?;
                self.submit(Submission {
                    original,
                    name: edit.name,
                    address: edit.address,
                    endpoint: edit.endpoint,
                    key: edit.key,
                    remove_key: edit.remove_key,
                    models: edit
                        .models
                        .into_iter()
                        .map(Draft::try_from)
                        .collect::<Result<_>>()?,
                })
            }
        }
    }
}

impl Book {
    pub fn desktop() -> Option<Rc<Self>> {
        crate::workspace::DesktopWorkspace::application()?
            .editor()
            .services()
    }

    pub fn profile(&self) -> Result<Profile> {
        let settings = self.current.try_borrow().map_err(|_| Failure::Stale)?;
        Ok(Profile {
            services: settings.services.iter().map(ProviderRow::from).collect(),
            selected: settings.default.map(|id| id.to_string()),
            language: settings.language.clone(),
        })
    }
    pub fn bind(&self, port: Box<dyn Platform>) -> Result<()> {
        let mut slot = self.vault.try_borrow_mut().map_err(|_| Failure::Stale)?;
        if slot.is_some() {
            return Err(Failure::Stale);
        }
        *slot = Some(port);
        Ok(())
    }

    /// Called outside any GPUI borrow. The journal is cleared after success
    /// or rollback, including failed validations and nested native callbacks.
    pub fn commit(&self, change: Change) -> Result<()> {
        let mut slot = self.vault.try_borrow_mut().map_err(|_| Failure::Stale)?;
        let port = slot.as_mut().ok_or(Failure::Platform)?;
        let result = self.transaction(|current| current.change(change), port.as_mut());
        port.finish(result.is_ok());
        result
    }

    pub fn targets(&self, english: bool) -> Vec<Target> {
        let Ok(settings) = self.current.try_borrow() else {
            return vec![];
        };
        settings
            .services
            .iter()
            .filter(|s| endpoint(&s.address).is_some())
            .flat_map(|service| {
                service.models.iter().map(|model| Target {
                    id: model.id,
                    selected: settings.default == Some(model.id),
                    label: format!("{} · {}", service.name, model.attributes.name),
                    capability: capability(model.attributes.max_images, english),
                })
            })
            .collect()
    }
    pub fn available(&self, id: Uuid) -> bool {
        self.current.try_borrow().is_ok_and(|s| {
            s.services.iter().any(|provider| {
                provider.models.iter().any(|model| model.id == id)
                    && endpoint(&provider.address).is_some()
            })
        })
    }
}

pub struct Target {
    pub id: Uuid,
    pub selected: bool,
    pub label: String,
    pub capability: String,
}

pub fn capability(max_images: i64, english: bool) -> String {
    match (max_images, english) {
        (0, false) => "仅文字".into(),
        (0, true) => "Text only".into(),
        (1, false) => "单图".into(),
        (1, true) => "One image".into(),
        (n, false) => format!("最多 {n} 张图片"),
        (n, true) => format!("Up to {n} images"),
    }
}
