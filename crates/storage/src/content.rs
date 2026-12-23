//! A publication creates immutable material, ranked cards and an ordered
//! derivation in one writer transaction. An execution key outlives its rows.
pub(crate) mod authority;
pub(crate) mod commit;
pub mod delivery;
mod staged;
pub use commit::{CommitFact, OutputState, Receipt, TurnRecovery};
pub use staged::{PendingPublication, SnapshotMaterial};
mod derivation;
pub use derivation::Derivation;
pub(crate) mod files;
mod history;
mod ingest;
pub use history::{HistoryEvent, HistoryInfo, HistoryMember, HistoryReceipt};
mod publish;
pub use files::{freeze_file, open_reviewed, recheck_file};
pub use ingest::{Ingest, Material};
mod query;
mod removal;
pub use removal::RevisionReview;
pub(crate) mod schema;
mod versions;

use crate::{
    VOLUME_STALE,
    documents::Catalog,
    sqlite::{Database, INVALID_ARGUMENT, Result, Row, Value::*},
};
use andthen_core::content::{
    ContentRef, Kind, Occurrence, Origin, Representation, Retention, Role, Selection,
};
pub use publish::{Output, Publication, TransformSource};
pub use query::{Boundary, Chapter, Counts, Group, Hit, HitPage, Page, Query, Scope, Target};
use serde_json::{Value as Json, json};
use uuid::Uuid;
pub use versions::{Input, Revision};
pub(crate) use versions::{Snapshot, edit_note, rebuild_sources, record, release};

pub(crate) fn key(id: Uuid) -> String {
    id.to_string().to_ascii_uppercase()
}
// A rendered use may also carry an OCR field for discovery. Record its
// revision only when this use actually consumes that field.
fn used_ocr_revision(item: &andthen_core::content::Selected) -> Option<[u8; 32]> {
    if item.representation() == Representation::OcrText {
        item.ocr_revision()
    } else {
        None
    }
}
fn read_ocr_revision(row: &mut Row, column: i32) -> Result<Option<[u8; 32]>> {
    match row.bytes(column)? {
        [] => Ok(None),
        bytes => bytes.try_into().map(Some).map_err(|_| VOLUME_STALE),
    }
}
fn parse_uuid(value: &[u8]) -> Result<Uuid> {
    Uuid::try_parse_ascii(value)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(INVALID_ARGUMENT)
}
fn reference(row: &mut Row) -> Result<ContentRef> {
    let id = parse_uuid(row.bytes(0)?)?;
    ContentRef::new(id, row.integer(1) as u64).map_err(|_| INVALID_ARGUMENT)
}
fn string(row: &mut Row, column: i32) -> Result<String> {
    String::from_utf8(row.bytes(column)?.to_vec()).map_err(|_| INVALID_ARGUMENT)
}
fn parse(value: &[u8]) -> Result<Json> {
    serde_json::from_slice(value).map_err(|_| INVALID_ARGUMENT)
}
fn code(value: Json) -> Result<String> {
    value.as_str().map(str::to_owned).ok_or(INVALID_ARGUMENT)
}

/// First line, clipped at a grapheme boundary for both creation and editing.
pub fn title(text: &str) -> &str {
    use unicode_segmentation::UnicodeSegmentation;
    let first = text
        .split([
            '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
        ])
        .next()
        .unwrap_or_default();
    first
        .grapheme_indices(true)
        .nth(48)
        .map_or(first, |(i, _)| &first[..i])
}

#[cfg(test)]
mod tests;
