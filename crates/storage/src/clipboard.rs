//! Clipboard identity and timeline queries. The caller holds the catalog
//! transaction throughout duplicate resolution, selection of event-local protection,
//! record insertion and the final usage event.
use crate::sqlite::{
    INVALID_ARGUMENT, Result,
    Value::{self, *},
};

use andthen_core::storage::ClipboardIdentity;

pub mod index;
mod projection;
mod publication;
pub use crate::content::{HistoryEvent, HistoryMember, HistoryReceipt};
pub use publication::Usage;

pub(super) fn fingerprint(image: Value, content: Value) -> Result<String> {
    let identity = match (image, content) {
        (Text(id), Null) => ClipboardIdentity::Image(id),
        (Null, Blob(paths)) => ClipboardIdentity::Paths(paths),
        (Null, Text(text)) => ClipboardIdentity::Text(text),
        _ => return Err(INVALID_ARGUMENT),
    };
    Ok(identity.fingerprint())
}

/// Fingerprints only select candidates. Reconfirm the lossless identity
/// from the stored envelope before changing a preview or appending an event.
pub(crate) fn verify_identity(body: &[u8], image: Value, content: Value) -> Result<()> {
    let data: serde_json::Value = serde_json::from_slice(body).map_err(|_| INVALID_ARGUMENT)?;
    let paths = &data["filePaths"];
    let matches = match (image, content) {
        (Text(id), Null) => data["imageID"].as_str() == Some(id),
        (Null, Blob(files)) => {
            data["imageID"].is_null()
                && paths.is_array()
                && serde_json::to_vec(paths).map_err(|_| INVALID_ARGUMENT)? == files
        }
        (Null, Text(text)) => {
            data["imageID"].is_null()
                && !paths.as_array().is_some_and(|p| !p.is_empty())
                && data["text"].as_str() == Some(text)
        }
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(crate::VOLUME_STALE)
    }
}
