//! Live catalog operations never enter the platform dispatcher. Only file
//! grants and interaction with native windows suspend at the platform boundary.
use super::{Manager, Reading, Receipt, Reply, Request, Services, StorageCommand, backup};
use andthen_storage::{
    live::{Live, MoveTicket},
    media::overview::Volume,
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

const STALE: i32 = -12;

impl Receipt {
    fn matches(&self, v: &Volume) -> bool {
        self.id.eq_ignore_ascii_case(&v.id)
            && self.name == format!("Images-{:04}.sqlite", v.number)
            && Path::new(&self.path) == v.path
            && self.version == v.version
            && self.checksum == v.checksum
            && self.images == v.images
            && self.pending == v.pending
            && self.bytes == v.bytes
            && self.free == v.reusable
            && self.sealed == v.sealed
            && self.external == v.external
    }
}

pub(super) struct Local {
    store: Arc<Live>,
    issues: Mutex<crate::local::Recovery>,
    transfer: Mutex<Option<(String, MoveTicket)>>,
    restoration: Mutex<Option<Arc<Live>>>,
}

impl Manager {
    pub(crate) fn bind(
        &self,
        store: Arc<Live>,
        tasks: &std::rc::Rc<crate::workspace::tasks::Tasks>,
    ) {
        self.tasks.set(std::rc::Rc::downgrade(tasks)).unwrap();
        self.local
            .set(Arc::new(Local {
                store,
                issues: Mutex::default(),
                transfer: Mutex::default(),
                restoration: Mutex::default(),
            }))
            .unwrap_or_else(|_| panic!("a workspace has exactly one catalog"));
    }

    pub fn restored_store(&self, path: &str) -> Option<Arc<Live>> {
        self.local
            .get()?
            .restored()
            .ok()
            .filter(|db| db.root() == Path::new(path) && db.check().is_ok())
    }

    pub(super) async fn run_job(&self, port: &impl Services, request: StorageCommand) -> Reply {
        use StorageCommand::*;
        let Some(local) = self.local.get().cloned() else {
            #[cfg(test)]
            return port.request(Request::Simulate(request)).await;
            #[cfg(not(test))]
            return Reply {
                error: self.changed_error(),
                ..Default::default()
            };
        };
        let mut reply = match &request {
            StageCopy { .. } | Backup { .. } | OpenRestored { .. } => {
                port.request(Request::Grant {
                    folder: true,
                    path: String::new(),
                })
                .await
            }
            InspectVolume { path } => {
                port.request(Request::Grant {
                    folder: false,
                    path: path.clone(),
                })
                .await
            }
            Attach { .. } | Reconnect { .. } => {
                port.request(Request::Grant {
                    folder: false,
                    path: String::new(),
                })
                .await
            }
            _ => Reply::default(),
        };
        if reply.cancelled || !reply.error.is_empty() {
            return reply;
        }
        let en = self.english.get();
        port.background(move || {
            let archive = matches!(request, Backup { .. } | OpenRestored { .. } | ReadRestored);
            if let Err(code) = local.execute(request, &mut reply, en) {
                reply.error = if archive {
                    backup::failure(code, en)
                } else {
                    failure(code, en)
                };
            }
            reply
        })
        .await
    }
}

fn failure(code: i32, en: bool) -> String {
    let (zh, english) = match code {
        -101 => (
            "图片卷离线，请接回后重试。",
            "Reconnect the image volume and retry.",
        ),
        -102 => ("外部引用卷只读。", "External volumes are read-only."),
        -104 => (
            "图片卷正忙，请稍后重试。",
            "Volume is busy. Try again later.",
        ),
        -11 | -103 => (
            "卷身份不符，请重新选择。",
            "Volume identity mismatch. Select it again.",
        ),
        STALE => (
            "资料库或卷已变化，请刷新并重新核对。",
            "Library or volume changed. Refresh and check again.",
        ),
        13 => ("磁盘可用空间不足。", "Insufficient disk space."),
        _ => (
            "操作未完成，请检查磁盘和卷状态。",
            "Operation failed. Check the disk and volume status.",
        ),
    };
    format!("{} ({code})", if en { english } else { zh })
}

impl Local {
    fn issues(&self, reply: &mut Reply, en: bool) -> Result<(), i32> {
        let pending = self.store.pending_batches()?;
        let report = self.issues.lock().map_err(|_| STALE)?;
        let mut issues = report
            .images
            .iter()
            .map(|code| failure(*code, en))
            .collect::<Vec<_>>();
        for batch in pending {
            let key = batch.key;
            let count = batch.count;
            if let Some(source) = batch.source_generation {
                let generation = self.store.generation();
                if source == generation {
                    issues.push(if en {
                        format!("Review save {key} in pending tasks.")
                    } else {
                        format!("请在待处理任务中核对保存请求 {key}。")
                    });
                } else {
                    reply.saves.push(super::PendingSave {
                        key,
                        generation,
                        label: if en {
                            format!("Pending save × {count} · {key}")
                        } else {
                            format!("待保存 × {count} · {key}")
                        },
                        expired_source: true,
                    });
                    issues.push(if en {
                        format!("Save {key} was interrupted. Its source authorization has expired.")
                    } else {
                        format!("保存请求 {key} 已中断，来源授权已失效。")
                    });
                }
                continue;
            }
            let action = match (batch.history, en) {
                (true, true) => "Clipboard",
                (true, false) => "剪贴板",
                (false, true) => "Results",
                (false, false) => "处理结果",
            };
            if batch.needs_grant {
                reply.saves.push(super::PendingSave {
                    key,
                    generation: self.store.generation(),
                    label: format!("{action} × {count} · {key}"),
                    expired_source: false,
                });
                issues.push(if en {
                    format!("Pending save {key} requires a new authorization.")
                } else {
                    format!("待保存项目 {key} 需要重新授权。")
                });
                continue;
            }
            let reason = report
                .publications
                .iter()
                .find(|(id, _)| *id == key)
                .map(|(_, code)| failure(*code, en))
                .unwrap_or_else(|| {
                    if en {
                        "Waiting for recovery.".into()
                    } else {
                        "等待恢复。".into()
                    }
                });
            issues.push(if en {
                format!("Pending save {key} · {reason}")
            } else {
                format!("待保存项目 {key} · {reason}")
            });
        }
        reply.issues = issues;
        Ok(())
    }
    fn recover(&self, reply: &mut Reply, en: bool) -> Result<(), i32> {
        let report = crate::local::recover(&self.store)?;
        *self.issues.lock().map_err(|_| STALE)? = report;
        self.issues(reply, en)?;
        Ok(())
    }

    fn restored(&self) -> Result<Arc<Live>, i32> {
        self.restoration
            .lock()
            .map_err(|_| STALE)?
            .clone()
            .ok_or(STALE)
    }
    fn report(db: &Live, reply: &mut Reply) -> Result<(), i32> {
        reply.path = db.root().to_string_lossy().into_owned();
        reply.reading = Some(Reading::Restoration(db.snapshot(|c, r| c.restoration(r))?));
        Ok(())
    }
    fn execute(&self, request: StorageCommand, reply: &mut Reply, en: bool) -> Result<(), i32> {
        use StorageCommand::*;
        let db = &self.store;
        let grant = Path::new(&reply.path);
        if matches!(
            request,
            StageCopy { .. }
                | Backup { .. }
                | OpenRestored { .. }
                | InspectVolume { .. }
                | Attach { .. }
                | Reconnect { .. }
        ) && !grant.is_absolute()
        {
            return Err(STALE);
        }
        match request {
            Inventory => {
                reply.bytes = db.target();
                self.issues(reply, en)?;
                if db.invalid_target() {
                    reply.issues.push(
                        if en {
                            "Select a valid capacity for new image volumes."
                        } else {
                            "新卷目标容量无效，请重新选择容量。"
                        }
                        .into(),
                    );
                }
                reply.path = db.root().to_string_lossy().into_owned();
                reply.reading = Some(Reading::Overview(db.snapshot(|c, r| c.overview(r))?));
                if let Some((_, ticket)) = self.transfer.lock().map_err(|_| STALE)?.as_ref() {
                    (reply.source_changed, reply.copy_changed) = ticket.changed();
                }
            }
            Recover => self.recover(reply, en)?,
            DiscardSave {
                key,
                generation,
                allowed,
            } => {
                db.discard_interrupted_save(key, generation, allowed)?;
                self.issues
                    .lock()
                    .map_err(|_| STALE)?
                    .publications
                    .retain(|(id, _)| *id != key);
            }
            Authorize {
                key,
                generation,
                allowed,
            } => {
                let result = db.authorize_recovery(key, generation, allowed);
                let mut report = self.issues.lock().map_err(|_| STALE)?;
                report.publications.retain(|(id, _)| *id != key);
                if let Err(code) = result {
                    report.publications.push((key, code));
                    return Err(code);
                }
            }
            Rebuild => {
                db.check()?;
                db.write(|c| c.rebuild_search(andthen_core::search::fields))?;
            }
            Allocation => {
                reply.reading = Some(Reading::Allocation(db.snapshot(|c, _| c.allocations())?))
            }
            Capacity { bytes } => {
                db.check()?;
                db.capacity(bytes)?;
            }
            Verify { volume: v } => db.verify(&v.id, Path::new(&v.path), |cur| v.matches(cur))?,
            Seal { volume: v } => db.seal(&v.id, |cur| v.matches(cur))?,
            Compact { volume: v } => reply.bytes = db.compact(&v.id, |cur| v.matches(cur))?,
            InspectPurge { volume: v } => {
                let (count, proof) = db.snapshot(|c, _| {
                    if !v.matches(&c.metadata(&v.id)?) {
                        return Err(STALE);
                    }
                    Ok(c.plan_purge(&v.id, None)?
                        .map(|p| p.review())
                        .unwrap_or_default())
                })?;
                reply.reading = Some(Reading::Purge { count, proof });
            }
            Purge { volume: v, proof } => {
                reply.count = db.purge(
                    &v.id,
                    &proof,
                    |cur| v.matches(cur),
                    crate::images::protected,
                )?
            }
            StageCopy { id, volume: v } => {
                let mut pending = self.transfer.lock().map_err(|_| STALE)?;
                if pending.is_some() {
                    return Err(STALE);
                }
                *pending = Some((id, db.stage_move(&v.id, grant, |cur| v.matches(cur))?));
            }
            Finish { id, volume: v } => {
                let mut pending = self.transfer.lock().map_err(|_| STALE)?;
                let (_, ticket) = pending
                    .as_ref()
                    .filter(|(key, _)| key == &id)
                    .ok_or(STALE)?;
                db.finish_move(&v.id, ticket, |cur| v.matches(cur))?;
                *pending = None;
            }
            Keep { id } => {
                let mut pending = self.transfer.lock().map_err(|_| STALE)?;
                if !pending.as_ref().is_some_and(|(key, _)| key == &id) {
                    return Err(STALE);
                }
                *pending = None;
            }
            InspectVolume { .. } => reply.id = Live::volume_id(grant)?,
            Attach { volume: v, copy } => {
                let result = db.attach(&v.id, grant, copy, |cur| v.matches(cur))?;
                // Even sealed media may satisfy an existing immutable digest.
                self.recover(reply, en)?;
                reply.external = result.external;
                reply.path = result.path.to_string_lossy().into_owned();
            }
            Backup { name, full } => db.backup(&grant.join(name), full)?,
            OpenRestored { name } => {
                let next = Live::open(&grant.join(name), true, 4 << 30)?;
                Self::report(&next, reply)?;
                *self.restoration.lock().map_err(|_| STALE)? = Some(next);
            }
            ReadRestored => Self::report(self.restored()?.as_ref(), reply)?,
            Reconnect { volume: v } => {
                let restored = self.restored()?;
                restored.attach(&v.id, grant, true, |cur| v.matches(cur))?;
                let report = crate::local::recover(&restored)?;
                reply.issues = report
                    .images
                    .into_iter()
                    .chain(report.publications.into_iter().map(|(_, code)| code))
                    .map(|code| failure(code, en))
                    .collect();
                Self::report(&restored, reply)?;
            }
        }
        Ok(())
    }
}
