//! On-demand access only. A change counter is a short-lived equality token,
//! never an ordering key or permission to start clipboard monitoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sequence(pub u64);

#[derive(Debug, Clone, Copy)]
pub enum ContentKind {
    PlainText,
    ImageOrText,
}

pub enum ClipboardContent {
    Text(String),
    Png(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    Unavailable,
    Changed,
    Sensitive,
    Unsupported,
    TooLarge,
}

pub trait ClipboardSource {
    fn sequence(&self) -> Result<Sequence, ReadError>;
    /// Called only after an explicit gesture. Check privacy markers before
    /// fetching payloads. Reject changed ownership before delivering results.
    fn read(&self, expected: Sequence, kind: ContentKind) -> Result<ClipboardContent, ReadError>;
}

#[derive(Clone, Copy)]
pub struct HotKey {
    /// ASCII A–Z / 0–9 shortcut, independent of text composition.
    pub key: char,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum RegistrationError {
    Invalid,
    Unavailable,
}

pub trait HotKeySource {
    /// Releasing the registration unregisters this binding. Callbacks run
    /// outside GPUI and must only enqueue work, never touch the UI directly.
    type Registration;
    fn register(
        &self,
        shortcut: HotKey,
        press: impl Fn() + Send + 'static,
    ) -> Result<Self::Registration, RegistrationError>;
}

/// Request the system save dialog for the original encoded PNG.
pub trait ImageOutput {
    fn save(&self, image: Vec<u8>) -> Result<(), String>;
}
