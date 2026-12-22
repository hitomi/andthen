//! Keep the restore result and the source comparison stable as disks change.
//! The current availability and confirmation receipt always come from the new
//! library's own read transaction.
use super::{Manager, Reading, Reply, Restored, Volume};
use andthen_storage::media::overview::Availability;
use std::collections::HashMap;

pub(super) struct Report {
    pub path: String,
    pub warning: String,
    pub missing: i64,
    pub rows: Vec<Restored>,
}

impl Manager {
    pub(super) fn report(
        &self,
        data: Reply,
        expected: &str,
        initial: Option<bool>,
    ) -> Result<Report, String> {
        if !data.error.is_empty() {
            return Err(data.error);
        }
        let Some(Reading::Restoration(state)) = data.reading else {
            return Err(self.changed_error());
        };
        let view = self.snapshot();
        if data.cancelled || data.path != expected || expected.is_empty() || expected == view.path {
            return Err(self.changed_error());
        }
        let en = self.english.get();
        let t = |zh, english| if en { english } else { zh };
        let warning = match state.unlocated {
            0 => String::new(),
            n if en => format!("{n} originals have no volume location. Check other backups."),
            n => format!("有 {n} 张图片缺少卷位置，未能恢复原件。请核对其他备份。"),
        };
        let mut rows = Vec::new();
        let sources: HashMap<_, _> = view.volumes.iter().map(|v| (&v.id, v)).collect();
        let mut previous: HashMap<_, _> = view.results.iter().map(|v| (&v.id, v)).collect();
        for item in state.volumes {
            let availability = item.availability;
            let v = Volume::project(item, en, expected);
            let (source, result) = if let Some(full) = initial {
                let source = match sources.get(&v.id) {
                    None => t("未关联", "Not linked"),
                    Some(old) if !old.online => {
                        t("离线或待核对", "Offline or awaiting verification")
                    }
                    Some(old) if old.version != v.version || old.checksum != v.checksum => {
                        t("在线 · 版本已变", "Online · version changed")
                    }
                    Some(old) if old.images != v.images || old.bytes != v.bytes => {
                        t("在线 · 内容已变", "Online · contents changed")
                    }
                    _ => t("在线", "Online"),
                };
                let result = match availability {
                    _ if !full => t(
                        "仅主库快照 · 等待接回",
                        "Catalog only · reconnect originals",
                    ),
                    Availability::Rejected if !v.sealed || v.checksum.is_empty() => t(
                        "缺少封卷标记或校验值 · 未关联",
                        "Missing seal or checksum · not linked",
                    ),
                    Availability::Rejected => t(
                        "副本未通过校验 · 未关联",
                        "Verification failed · not linked",
                    ),
                    Availability::Awaiting => t(
                        "未备份或缺卷 · 等待接回",
                        "Missing volume · reconnect originals",
                    ),
                    _ => t(
                        "独立副本校验通过 · 已复制到新库",
                        "Verified and copied into the new library",
                    ),
                };
                (source.into(), result.into())
            } else {
                let old = previous.remove(&v.id).ok_or_else(|| self.changed_error())?;
                (old.source.clone(), old.result.clone())
            };
            rows.push(Restored {
                id: v.id.clone(),
                name: v.name.clone(),
                source,
                result,
                issue: if v.external {
                    String::new()
                } else {
                    v.issue.clone()
                },
                images: v.images,
                online: v.online,
                volume: v,
            });
        }
        if initial.is_none() && !previous.is_empty() {
            return Err(self.changed_error());
        }
        Ok(Report {
            path: data.path,
            warning,
            missing: state.offline,
            rows,
        })
    }
}
