#[derive(Clone, Default, Debug)]
pub struct Volume {
    pub bytes: i64,
    pub free: i64,
    pub checksum: String,
    pub id: String,
    pub name: String,
    pub path: String,
    pub dates: String,
    pub size: String,
    pub reusable: String,
    pub issue: String,
    pub images: i64,
    pub version: i64,
    pub pending: i64,
    pub online: bool,
    pub sealed: bool,
    pub external: bool,
    pub local: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Restored {
    pub(super) volume: Volume,
    pub id: String,
    pub name: String,
    pub source: String,
    pub result: String,
    pub issue: String,
    pub images: i64,
    pub online: bool,
}

#[derive(Clone, Default, Debug)]
pub struct View {
    pub saves: Vec<PendingSave>,
    pub catalog_bytes: i64,
    pub backups: bool,
    pub loaded: bool,
    pub busy: bool,
    pub refreshing: bool,
    pub can_backup: bool,
    pub transfer_ready: bool,
    pub copy_unavailable: bool,
    pub status: String,
    pub error: String,
    pub path: String,
    pub catalog: String,
    pub target: String,
    pub latest: String,
    pub moving: String,
    pub destination: String,
    pub transfer: String,
    pub restored: String,
    pub warning: String,
    pub records: i64,
    pub target_bytes: i64,
    pub pending: i64,
    pub missing: i64,
    pub issues: Vec<String>,
    pub volumes: Vec<Volume>,
    pub results: Vec<Restored>,
}

#[derive(Clone, Debug)]
pub struct PendingSave {
    pub key: uuid::Uuid,
    pub generation: uuid::Uuid,
    pub label: String,
    pub expired_source: bool,
}

use super::{Receipt, Reply};
use andthen_storage::media::overview::{Availability, Overview};
use std::path::Path;

pub(super) fn size(bytes: i64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    while value >= 1024.0 && unit + 1 < units.len() {
        unit += 1;
        value /= 1024.0;
    }
    let n = format!("{value:.1}");
    format!("{} {}", n.strip_suffix(".0").unwrap_or(&n), units[unit])
}

impl View {
    pub fn allowed(&self, action: &str, volume: &Volume) -> bool {
        if !self.loaded || self.busy {
            return false;
        }
        let moving = volume.id == self.moving;
        match action {
            "verify" => volume.online,
            "attach" => !moving,
            "copy" => volume.online && !moving && (volume.external || !volume.local),
            _ if moving || !volume.online || volume.external => false,
            "seal" => !volume.sealed && volume.images > 0,
            "migrate" => volume.sealed && self.transfer.is_empty() && !volume.checksum.is_empty(),
            "compact" => volume.free > 0,
            "purge" => volume.pending > 0,
            _ => false,
        }
    }

    pub(super) fn update(
        &mut self,
        data: Overview,
        mut reply: Reply,
        transfer: Option<&Receipt>,
        en: bool,
    ) {
        let t = |zh, en_label| if en { en_label } else { zh };
        self.path = reply.path;
        self.catalog_bytes = data.catalog;
        self.catalog = size(data.catalog);
        self.records = data.records;
        self.pending = data.pending;
        self.target_bytes = reply.bytes;
        self.target = size(reply.bytes);
        self.issues = std::mem::take(&mut reply.issues);
        self.saves = std::mem::take(&mut reply.saves);
        if self.pending > 0 && self.issues.is_empty() {
            self.issues.push(
                t(
                    "图片写入或卷维护尚未完成。若操作已中断，请重新核对。",
                    "An image write or maintenance job is pending. Check again if interrupted.",
                )
                .into(),
            );
        }
        self.volumes = data
            .volumes
            .into_iter()
            .map(|v| Volume::project(v, en, &self.path))
            .collect();
        self.can_backup =
            self.pending == 0 && self.volumes.iter().all(|v| v.online || v.images == 0);
        self.copy_unavailable = reply.copy_changed;
        self.transfer_ready = !reply.source_changed
            && !reply.copy_changed
            && transfer.is_some_and(|old| {
                self.volumes.iter().any(|v| {
                    v.online
                        && !v.external
                        && v.sealed
                        && old.id == v.id
                        && old.name == v.name
                        && old.images == v.images
                        && old.bytes == v.bytes
                        && old.free == v.free
                        && old.pending == v.pending
                        && old.path == v.path
                        && old.version == v.version
                        && old.checksum == v.checksum
                })
            });
        self.loaded = true;
    }

    pub(super) fn restore(&mut self, report: super::report::Report) {
        self.restored = report.path;
        self.warning = report.warning;
        self.missing = report.missing;
        self.results = report.rows;
    }
}

impl Volume {
    pub(super) fn project(
        v: andthen_storage::media::overview::Volume,
        en: bool,
        root: &str,
    ) -> Self {
        let t = |zh, english| if en { english } else { zh };
        let issue = match v.availability {
            Availability::Online => "",
            Availability::Missing => t("离线", "Offline"),
            Availability::Awaiting => t("缺卷，待接回核对", "Reconnect to verify this volume"),
            Availability::Rejected => t(
                "恢复副本未通过校验，待重新关联",
                "Restored copy failed verification. Locate a valid copy.",
            ),
            Availability::Different => t("卷标识不匹配", "Volume ID mismatch"),
            Availability::Changed => t(
                "卷版本或内容已变化，请核对",
                "Version or contents changed. Verify this volume.",
            ),
            Availability::Damaged => t("无法读取或校验图片卷", "Cannot read or verify this volume"),
        };
        Volume {
            id: v.id,
            name: format!("Images-{:04}.sqlite", v.number),
            path: v.path.to_string_lossy().into_owned(),
            dates: v.dates,
            bytes: v.bytes,
            free: v.reusable,
            size: size(v.bytes),
            reusable: if v.reusable > 0 {
                size(v.reusable)
            } else {
                String::new()
            },
            issue: issue.into(),
            images: v.images,
            version: v.version,
            pending: v.pending,
            checksum: v.checksum,
            online: v.availability == Availability::Online,
            sealed: v.sealed,
            external: v.external,
            local: v.path.parent() == Some(Path::new(root)),
        }
    }
}
