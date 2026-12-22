//! Rust image publication, recovery, storage access and recognition.
pub(crate) mod access;
pub(crate) mod catalog;
pub(crate) mod recognition;
pub use catalog::vision;
pub(crate) mod publication;
mod recovery;
pub(crate) use recovery::{protected, recover};
