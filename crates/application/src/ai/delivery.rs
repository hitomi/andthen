//! A submission is admitted on its session's UI thread. Only immutable
//! material, an isolated system adapter and owned network buffers cross to
//! background threads. Neither previews nor retries read today's clipboard.
mod driver;
mod errors;
mod media;
mod plan;
#[cfg(test)]
pub(crate) mod tests;

use super::{
    TurnId,
    archive::{Image, Journal, Prompt, Status, Turn},
    service::Book,
    session::Session,
};
use andthen_core::content::{Permission, UseGrant};
use andthen_storage::live::Live;
#[cfg(test)]
pub(super) use driver::AFTER_REGISTRATION;
pub(super) use driver::Advance;
pub(super) use driver::Driver;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

pub(super) struct Target {
    pub store: Arc<Live>,
    pub selected: Option<Value>,
    pub current: bool,
    pub services: bool,
    pub language: String,
}

#[derive(Default, Clone, Deserialize)]
pub struct Link {
    pub record: Option<String>,
    pub version: Option<isize>,
}
#[derive(Clone)]
pub(crate) enum Attachment {
    Stored(Option<Arc<[u8]>>),
    Native(usize),
    Selected(Box<crate::content::Selected>),
}
#[derive(Clone, Default)]
pub(crate) struct ImageFields {
    pub uses: Option<andthen_core::content::UseGrant>,
    pub position: Option<usize>,
    pub app: Option<String>,
    pub url: Option<String>,
    pub ocr: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct Material {
    #[serde(skip)]
    pub(crate) fields: ImageFields,
    pub title: String,
    pub id: Option<String>,
    pub inline: bool,
    #[serde(flatten)]
    pub link: Link,
    #[serde(skip)]
    pub(crate) attachment: Option<Attachment>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Input {
    #[serde(skip)]
    pub(crate) uploads: Vec<Arc<[u8]>>,
    // A draft paste and a template read can refer to different generations.
    #[serde(skip)]
    pub(crate) text_uses: Option<UseGrant>,
    #[serde(skip)]
    pub(crate) clipboard_uses: Option<UseGrant>,
    #[serde(skip)]
    pub selection: Option<crate::content::Selection>,
    pub template: Value,
    pub origin: String,
    pub model: Option<Uuid>,
    pub retry: Option<Uuid>,
    pub text: Option<String>,
    pub app: Option<String>,
    pub url: Option<String>,
    pub ocr: Option<String>,
    pub source: Link,
    pub temporary: bool,
    pub apps: Vec<String>,
    pub images: Vec<Material>,
    pub fields: HashMap<String, String>,
    pub arguments: HashMap<String, String>,
    pub capture: bool,
    pub attached: bool,
    pub unsaved: bool,
    pub english: bool,
    pub revision: isize,
}

#[derive(Clone, Default)]
pub struct Clipboard {
    pub text: Option<String>,
    pub app: Option<String>,
    pub(crate) uses: Option<UseGrant>,
}

fn permits_ai(grant: &UseGrant) -> bool {
    grant.allows(Permission::Model) && grant.allows(Permission::Save)
}

impl Clipboard {
    pub(crate) fn authorized(&self) -> bool {
        self.uses.as_ref().is_none_or(permits_ai)
    }
}

/// A platform may supply inline pixels, verify and transcode images, and
/// retrieve a key. Clipboard reads happen separately on the session's thread.
pub trait System: Send + Sync + 'static {
    /// A small PNG for an archived original, decoded off the UI thread.
    fn thumbnail(&self, _bytes: &[u8]) -> Option<Arc<[u8]>> {
        None
    }
    fn inline(&self, index: usize) -> Option<Vec<u8>>;
    /// Ok(None) means the original bytes passed validation without conversion.
    fn convert(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String>;
    fn time_label(&self, created: f64) -> String;
    fn key(&self, service: Uuid, endpoint: &str) -> Result<String, String>;
    /// Only schedules delivery on the session's UI executor. Never mutates it.
    fn wake(&self);
}

#[derive(Clone)]
struct Access {
    writes: crate::workspace::tasks::WriteSnapshot,
    session: Uuid,
}
impl Access {
    fn valid(&self) -> bool {
        self.writes.valid()
    }
}

impl Session {
    pub(super) fn admission_owner(
        &self,
        store: &Arc<Live>,
    ) -> Option<std::rc::Rc<crate::workspace::Application>> {
        let app = crate::workspace::DesktopWorkspace::application()?;
        app.tasks.check_open().ok()?;
        (Arc::ptr_eq(&app.store()?, store)
            && std::ptr::eq(app.conversations.get(self.id)?.as_ref(), self)
            && self.unverified.borrow().is_none())
        .then_some(app)
    }
}

// Bind the source proof to the branch chosen before any platform callbacks.
// A replay has neither a live source nor a template to evaluate.
struct Proof {
    source: Input,
    usage: andthen_core::intelligence::TemplateUsage,
}

impl Input {
    fn authorized(&self, usage: &andthen_core::intelligence::TemplateUsage) -> bool {
        // Pasted draft text is already bound, including free-form questions.
        // A template grant is present only if its branch actually read text.
        if !self
            .text_uses
            .iter()
            .chain(&self.clipboard_uses)
            .all(permits_ai)
        {
            return false;
        }
        let ocr = usage.contains("ocr");
        if (ocr || usage.contains("image"))
            && self
                .images
                .iter()
                .filter_map(|image| image.fields.uses.as_ref())
                .any(|grant| !permits_ai(grant) || (ocr && !grant.can_recognize()))
        {
            return false;
        }
        self.selection.as_ref().is_none_or(|selection| {
            selection.allows(Permission::Model) && selection.allows(Permission::Save)
        })
    }
}

pub struct Admission {
    access: Access,
    store: Arc<Live>,
    input: andthen_core::intelligence::request::Input,
    history: Vec<Arc<Turn>>,
    journal: Journal,
    guard: Option<Proof>,
    capture: bool,
    turn: Turn,
}
impl Admission {
    pub fn id(&self) -> TurnId {
        self.input.id
    }
}

fn key(id: TurnId) -> String {
    Uuid::from_bytes(id.bytes).to_string().to_ascii_uppercase()
}
fn turn_id(id: &str) -> Option<TurnId> {
    Some(TurnId {
        bytes: *Uuid::parse_str(id).ok()?.as_bytes(),
    })
}
fn t(english: bool, zh: &'static str, en: &'static str) -> &'static str {
    if english { en } else { zh }
}
