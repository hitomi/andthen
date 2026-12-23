//! Cross-platform input jobs. The system adapter owns native focus handles,
//! board access and native formatting. Rust owns admission and persistence.
pub(crate) mod archive;
pub use archive::load::ClipboardFrame;
pub use archive::quick::{QuickCommand, QuickEffect};
pub mod bubbles;
pub mod copy;
pub mod history;
#[cfg(test)]
pub(crate) mod incoming;
mod journal;
pub mod monitor;
pub mod output;
pub mod paste;
pub mod selection;

/// Immutable summary of a live history deletion proof. Only the desktop
/// presentation needs the original owners for the asynchronous impact query.
pub struct DeletionReview {
    pub title: String,
    pub details: String,
    pub owners: Vec<String>,
    pub all: bool,
}
