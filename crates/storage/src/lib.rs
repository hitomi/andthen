//! Storage owns all SQLite catalog and volume connections.

pub use andthen_core as core;

pub mod archive;
mod catalog;
pub mod clipboard;
pub mod connection;
pub mod content;
mod database;
pub mod documents;
mod lifecycle;
pub mod live;
pub mod media;
pub mod pins;
mod records;
mod recovery;
pub mod repository;
mod schema;
mod sqlite;
mod volume;

use sqlite::{INVALID_ARGUMENT, Result, Row};

pub const CANCELLED: i32 = -3;
const UNKNOWN_IMAGE: i32 = -4;
const EVENT_CONFLICT: i32 = -5;
const DAMAGED_IMAGE: i32 = -6;
const INCOMPATIBLE: i32 = -7;
const READ_ONLY: i32 = -8;
const SNAPSHOT: i32 = -9;
const JOURNAL: i32 = -10;

const VOLUME_MISMATCH: i32 = -11;
pub const VOLUME_STALE: i32 = -12;
const VOLUME_CLOSED: i32 = -13;
const OWNER_MISSING: i32 = -14;
const UNLOCATED: i32 = -15;
const INVALID_SNAPSHOT: i32 = -16;
const PURGE_CHANGED: i32 = -17;
const PURGE_MISMATCH: i32 = -18;

/// Native writes consume no result rows. Adapters can subscribe to the
/// same operation without leaking a handle or callback ABI into the store.
type Visitor<'a> = dyn Fn(&Row) -> Result<()> + 'a;
struct Request<'a> {
    row: Option<&'a Visitor<'a>>,
}
impl Request<'_> {
    fn silent() -> Self {
        Self { row: None }
    }
    fn read(&self, row: &Row) -> Result<()> {
        self.row.map_or(Ok(()), |read| read(row))
    }
}
