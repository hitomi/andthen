//! One workflow per pinned window, including multiple views of one image.
//! The host applies presentation changes and encodes the current plist only
//! when a write is issued. After submission the store's outbox owns retries.
pub mod colors;
mod layout;
mod recovery;
pub mod registry;
pub mod text;
mod travel;
