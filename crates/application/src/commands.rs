//! UI intents are scoped before choosing a service. An overlay's "delete"
//! must never become a library deletion, even if its window is already gone.
mod batch;
pub(crate) use batch::Exporter;
pub use batch::{BatchSession, Record as BatchRecord};
mod browser;
mod panels;
pub mod source;
pub use browser::{Batch as BrowserBatch, BrowserCommand, BrowserEffect};
pub use panels::LibraryPanels;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Command<'a> {
    pub op: &'a str,
    pub id: &'a str,
    pub value: &'a str,
}
