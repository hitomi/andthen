//! The destructive command and the GPUI review are bound to the same frozen
//! ticket. No record bodies or volume metadata are routed through a host.
use super::Removals;
use andthen_storage::{live::Live, media::overview::Availability};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

pub struct Review {
    live: Arc<Live>,
    ids: Vec<String>,
}
#[cfg(test)]
impl crate::workspace::Application {
    pub(crate) fn present_removal(&self, kind: Option<&str>) -> String {
        assert!(matches!(
            self.removals.request(kind),
            super::Applied::Project
        ));
        let (id, _, _) = self.batch.current(&self.removals).unwrap();
        let page = self.batch.status(&id).unwrap().2.unwrap();
        assert!(
            self.batch
                .perform("batch.delete", &id, String::new())
                .is_none()
        );
        let review = self.removals.review(&id, self.store().unwrap()).unwrap();
        let labels = review.labels(page.start, page.end, false).unwrap();
        assert_eq!(labels.len(), page.end - page.start);
        assert_eq!(self.batch.finish_page(page, true), Some(false));
        id
    }

    pub(crate) fn confirm_removal(&self, id: &str) -> super::Applied {
        let action = self
            .batch
            .perform("batch.delete", id, String::new())
            .unwrap()
            .review
            .unwrap();
        assert!(
            self.batch
                .perform("batch.delete", id, String::new())
                .is_none()
        );
        self.removals.decide(action)
    }
}
impl Removals {
    pub fn review(&self, token: &str, live: Arc<Live>) -> Option<Review> {
        let pending = self.pending.borrow();
        let ticket = pending.as_ref()?;
        if Uuid::parse_str(token).ok()?.as_bytes() != &ticket.id {
            return None;
        }
        Some(Review {
            live,
            ids: ticket
                .records
                .iter()
                .map(|id| Uuid::from_bytes(*id).to_string().to_uppercase())
                .collect(),
        })
    }
}
impl Review {
    pub fn selection(live: Arc<Live>, ids: Vec<String>) -> Option<Self> {
        if ids.is_empty() || ids.iter().any(|id| Uuid::parse_str(id).is_err()) {
            return None;
        }
        Some(Self { live, ids })
    }
    pub fn labels(&self, start: usize, end: usize, en: bool) -> Result<Vec<(String, String)>, i32> {
        let ids = self.ids.get(start..end).ok_or(-2)?;
        self.live.read(|db, _| db.removal_labels(ids, en))
    }
    pub fn impact(&self, en: bool) -> Result<String, i32> {
        let (shared, volumes) = self.live.read(|db, reserved| {
            let (shared, counts) = db.removal_counts(&self.ids)?;
            let mut volumes = BTreeMap::new();
            for (id, count) in counts {
                let bytes = Uuid::parse_str(&id).map_err(|_| -2)?;
                let volume = db.metadata(&id)?;
                let probe = db.volume_probe(&id, reserved.contains(bytes.as_bytes()))?;
                volumes.insert(volume.number, (volume.external, volume.path, probe, count));
            }
            Ok((shared, volumes))
        })?;
        let mut lines = Vec::new();
        if shared > 0 {
            lines.push(if en {
                format!("All copies of {shared} shared images will be kept.")
            } else {
                format!("{shared} 张图片仍被其他记录使用，保留所有副本。")
            });
        }
        for (number, (external, path, probe, count)) in volumes {
            let state = if probe.inspect().1 != Availability::Online {
                ("需接回核对", "Reconnect to verify")
            } else if external {
                ("保留只读源卷", "Read-only source retained")
            } else if path.parent() == Some(self.live.root()) {
                ("本机", "Local")
            } else {
                ("外部目录", "External folder")
            };
            lines.push(if en {
                format!(
                    "#{number:03} ({}) · {count} originals pending cleanup",
                    state.1
                )
            } else {
                format!(
                    "图片卷 #{number:03}（{}）· {count} 份原件将待清理。",
                    state.0
                )
            });
        }
        Ok(lines.join("\n"))
    }
}
