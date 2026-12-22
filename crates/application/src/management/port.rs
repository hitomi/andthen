//! Immutable I/O requests. Selection receipts are opaque to the UI. Database
//! inventory travels directly from the storage crate, never through serde.
use super::{View, Volume};
use andthen_storage::media::overview::Overview;
use std::sync::Arc;

#[derive(Clone)]
pub struct Receipt {
    pub id: String,
    pub name: String,
    pub path: String,
    pub version: i64,
    pub checksum: String,
    pub images: i64,
    pub pending: i64,
    pub bytes: i64,
    pub free: i64,
    pub sealed: bool,
    pub external: bool,
}
impl From<&Volume> for Receipt {
    fn from(v: &Volume) -> Self {
        Self {
            id: v.id.clone(),
            name: v.name.clone(),
            path: v.path.clone(),
            version: v.version,
            checksum: v.checksum.clone(),
            images: v.images,
            pending: v.pending,
            bytes: v.bytes,
            free: v.free,
            sealed: v.sealed,
            external: v.external,
        }
    }
}

pub enum Request {
    Grant {
        folder: bool,
        path: String,
    },
    Choose {
        title: String,
        folder: bool,
    },
    Confirm {
        title: String,
        detail: String,
        button: String,
        destructive: bool,
    },
    Show {
        path: String,
        select: bool,
    },
    Switch {
        path: String,
    },
    Flush,
    Changed,
    CheckRestoreGrants,
    Release,
    #[cfg(test)]
    Simulate(StorageCommand),
}

/// Only the application sees these commands. A volume receipt never
/// serializes into a window request or leaves the process.
pub enum StorageCommand {
    Inventory,
    Recover,
    Authorize {
        key: uuid::Uuid,
        generation: uuid::Uuid,
        allowed: Box<dyn Fn() -> bool + Send>,
    },
    DiscardSave {
        key: uuid::Uuid,
        generation: uuid::Uuid,
        allowed: Box<dyn Fn() -> bool + Send>,
    },
    Capacity {
        bytes: i64,
    },
    Allocation,
    Rebuild,
    Verify {
        volume: Receipt,
    },
    Seal {
        volume: Receipt,
    },
    Compact {
        volume: Receipt,
    },
    InspectPurge {
        volume: Receipt,
    },
    Purge {
        volume: Receipt,
        proof: String,
    },
    StageCopy {
        id: String,
        volume: Receipt,
    },
    Finish {
        id: String,
        volume: Receipt,
    },
    Keep {
        id: String,
    },
    InspectVolume {
        path: String,
    },
    Attach {
        volume: Receipt,
        copy: bool,
    },
    Backup {
        name: String,
        full: bool,
    },
    OpenRestored {
        name: String,
    },
    ReadRestored,
    Reconnect {
        volume: Receipt,
    },
}

pub enum Reading {
    Overview(Overview),
    Restoration(andthen_storage::media::overview::Restoration),
    Allocation(Vec<(usize, i64)>),
    Purge { count: i64, proof: String },
}

#[derive(Default)]
pub struct Reply {
    pub error: String,
    pub cancelled: bool,
    pub approved: bool,
    pub path: String,
    // Catalog results are private to the application. Platform services can
    // only construct decisions, paths, cancellations and errors.
    pub(super) id: String,
    pub(super) bytes: i64,
    pub(super) count: i64,
    pub(super) issues: Vec<String>,
    pub(super) saves: Vec<super::PendingSave>,
    pub(super) external: bool,
    pub(super) source_changed: bool,
    pub(super) copy_changed: bool,
    pub(super) reading: Option<Reading>,
}

impl Reply {
    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            ..Self::default()
        }
    }
    pub fn cancelled() -> Self {
        Self {
            cancelled: true,
            ..Self::default()
        }
    }
    pub fn decision(approved: bool) -> Self {
        Self {
            approved,
            ..Self::default()
        }
    }
    pub fn selected(path: String) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }
}

pub trait Services {
    fn background<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> impl std::future::Future<Output = T>;
    fn publish(&self, view: Arc<View>);
    fn request(&self, request: Request) -> impl std::future::Future<Output = Reply>;
}
