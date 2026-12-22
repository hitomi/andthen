use super::backup;
use super::{
    CAPACITIES, Manager, Reading, Reply, Request, Services, StorageCommand, View, Volume,
    view::size,
};
use std::path::Path;
use uuid::Uuid;

pub(super) enum Job {
    Recover,
    ResolveSave(super::PendingSave),
    Capacity(i64),
    Allocation,
    Rebuild,
    Verify(Volume),
    Seal(Volume),
    Compact(Volume),
    Purge(Volume),
    Migrate(Volume),
    Finish,
    Keep,
    Attach {
        expected: Option<Volume>,
        copy: bool,
        existing: bool,
    },
    Backup(bool),
    Restore,
    Switch,
    Reconnect(usize),
}

impl Job {
    pub(super) fn resolve(view: &View, op: &str, id: &str, value: &str) -> Option<Self> {
        use Job::*;
        if view.busy {
            return None;
        }
        Some(match op {
            "recover" => Recover,
            "keep" if !id.is_empty() && id == view.transfer => Keep,
            "finish"
                if !id.is_empty() && id == view.transfer && view.transfer_ready && view.loaded =>
            {
                Finish
            }
            "switch" if !value.is_empty() && value == view.restored => Switch,
            "reconnect" if !value.is_empty() && value == view.restored => {
                Reconnect(view.results.iter().position(|v| !v.online && v.id == id)?)
            }
            _ if !view.loaded => return None,
            "authorize" | "discardSave" => ResolveSave(
                view.saves
                    .iter()
                    .find(|s| {
                        s.expired_source == (op == "discardSave")
                            && s.key.to_string() == id
                            && s.generation.to_string() == value
                    })?
                    .clone(),
            ),
            "capacity" => Capacity(CAPACITIES.into_iter().find(|n| n.to_string() == value)? << 30),
            "allocation" => Allocation,
            "rebuild" => Rebuild,
            "backup" => Backup(false),
            "full" if view.can_backup => Backup(true),
            "restore" => Restore,
            "attach" | "import" if id.is_empty() => Attach {
                expected: None,
                copy: op == "import",
                existing: false,
            },
            _ => {
                let v = view
                    .volumes
                    .iter()
                    .find(|v| v.id == id && view.allowed(op, v))?
                    .clone();
                match op {
                    "verify" => Verify(v),
                    "seal" => Seal(v),
                    "compact" => Compact(v),
                    "purge" => Purge(v),
                    "migrate" => Migrate(v),
                    "attach" | "copy" => Attach {
                        expected: Some(v),
                        copy: op == "copy",
                        existing: op == "copy",
                    },
                    _ => return None,
                }
            }
        })
    }
}

#[derive(Default)]
pub(super) struct Done {
    pub status: String,
    pub changed: bool,
    pub switch: bool,
}
type Result<T> = std::result::Result<T, String>;
struct Flow<'a, S> {
    owner: &'a Manager,
    port: &'a S,
    epoch: u64,
}
impl<S: Services> Flow<'_, S> {
    fn current(&self) -> Result<()> {
        if self.owner.visible() && self.owner.epoch.get() == self.epoch {
            Ok(())
        } else {
            Err(String::new())
        }
    }
    async fn native(&self, request: Request) -> Result<Reply> {
        Self::checked(self.port.request(request).await)
    }
    async fn call(&self, request: StorageCommand) -> Result<Reply> {
        let publishing = matches!(
            request,
            StorageCommand::Recover
                | StorageCommand::Authorize { .. }
                | StorageCommand::Attach { .. }
        );
        let reply = Self::checked(self.owner.run_job(self.port, request).await)?;
        if publishing && let Some(tasks) = self.owner.tasks.get().and_then(std::rc::Weak::upgrade) {
            tasks
                .reconcile()
                .map_err(|e| e.message(self.owner.english.get()))?;
        }
        Ok(reply)
    }
    fn checked(reply: Reply) -> Result<Reply> {
        if !reply.error.is_empty() || reply.cancelled {
            Err(reply.error)
        } else {
            Ok(reply)
        }
    }
    async fn choose(&self, title: &str, folder: bool) -> Result<String> {
        self.current()?;
        let answer = self
            .native(Request::Choose {
                title: title.into(),
                folder,
            })
            .await?;
        self.current()?;
        if answer.path.is_empty() {
            return Err(String::new());
        }
        Ok(answer.path)
    }
    async fn confirm(
        &self,
        title: String,
        detail: String,
        button: &str,
        destructive: bool,
    ) -> Result<()> {
        self.current()?;
        let approval = self
            .native(Request::Confirm {
                title,
                detail,
                button: button.into(),
                destructive,
            })
            .await?;
        if !approval.approved {
            return Err(String::new());
        }
        self.current()
    }
    async fn work(&self, message: &str, request: StorageCommand) -> Result<Reply> {
        self.owner.edit(|s| s.status = message.into());
        self.owner.publish(self.port);
        self.call(request).await
    }
}

impl Manager {
    fn forget_transfer(&self) {
        self.transfer.replace(None);
        self.edit(|s| {
            s.transfer.clear();
            s.moving.clear();
            s.destination.clear();
            s.transfer_ready = false;
            s.copy_unavailable = false;
        });
    }

    pub(super) async fn execute(
        &self,
        port: &impl Services,
        job: Job,
        view: &View,
        epoch: u64,
    ) -> Result<Done> {
        use Job::*;
        let f = Flow {
            owner: self,
            port,
            epoch,
        };
        let en = self.english.get();
        let t = |zh, en_label| if en { en_label } else { zh };
        let mut done = Done::default();
        done.status = match job {
            ResolveSave(save) => {
                let tasks = self
                    .tasks
                    .get()
                    .and_then(std::rc::Weak::upgrade)
                    .ok_or_else(|| self.changed_error())?;
                let writes = tasks.history_access();
                if !writes.valid() {
                    return Err(t("当前未允许写入资料库。", "Library writes are disabled.").into());
                }
                if save.expired_source {
                    let detail = t(
                        "将删除这批尚未保存的暂存内容。此操作无法撤销，已保存的记录不受影响。",
                        "This permanently removes the staged content. Saved records are unaffected.",
                    );
                    f.confirm(
                        t("放弃这次保存？", "Discard this pending save?").into(),
                        format!("{}\n{}\n{detail}", view.path, save.label),
                        t("放弃保存", "Discard save"),
                        true,
                    )
                    .await?;
                    f.work(
                        t("正在放弃保存…", "Discarding pending save…"),
                        StorageCommand::DiscardSave {
                            key: save.key,
                            generation: save.generation,
                            allowed: Box::new(move || writes.valid()),
                        },
                    )
                    .await?;
                    return Ok(Done {
                        status: t("已放弃这次保存。", "Pending save discarded.").into(),
                        changed: true,
                        ..Done::default()
                    });
                }
                let button = t("授权并保存", "Authorize and save");
                let detail = t(
                    "仅允许将这批已生成的内容保存到当前资料库，不会重新运行操作。",
                    "Only these completed results will be saved to this library. The action will not run again.",
                );
                f.confirm(
                    t("重新授权保存此批次？", "Authorize this pending save?").into(),
                    format!("{}\n{}\n{detail}", view.path, save.label),
                    button,
                    false,
                )
                .await?;
                f.work(
                    t("正在恢复保存…", "Resuming save…"),
                    StorageCommand::Authorize {
                        key: save.key,
                        generation: save.generation,
                        allowed: Box::new(move || writes.valid()),
                    },
                )
                .await?;
                done.changed = true;
                t("所选批次已保存。", "Selected batch saved.").into()
            }
            Recover => {
                let r = f
                    .work(
                        t("正在核对图片与记录…", "Checking images and records…"),
                        StorageCommand::Recover,
                    )
                    .await?;
                done.changed = true;
                if r.issues.is_empty() {
                    t("已完成核对。", "Checks completed.")
                } else {
                    t(
                        "部分项目仍需处理，请查看核对结果。",
                        "Some issues still require your attention.",
                    )
                }
                .into()
            }
            Allocation => {
                let r = f
                    .work(
                        t("正在统计主库空间…", "Measuring catalog…"),
                        StorageCommand::Allocation,
                    )
                    .await?;
                let Some(Reading::Allocation(rows)) = r.reading else {
                    return Err(self.changed_error());
                };
                let labels = [
                    t(
                        "缩略图、标注与记录附件",
                        "Previews, annotations and attachments",
                    ),
                    t("贴窗恢复副本与偏好", "Pinned items and preferences"),
                    t("检索索引", "Search index"),
                    t("使用时间线与格式", "Timeline and formats"),
                    t(
                        "记录、卷目录及其他索引",
                        "Records, volumes and other indexes",
                    ),
                ];
                rows.iter()
                    .map(|&(index, bytes)| format!("{} · {}", labels[index], size(bytes)))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Capacity(bytes) => {
                f.work(
                    t("正在更新新卷容量…", "Updating volume size…"),
                    StorageCommand::Capacity { bytes },
                )
                .await?;
                let n = size(bytes);
                if en {
                    format!("New volumes will use {n}. Existing volumes are unchanged.")
                } else {
                    format!("下一个新卷采用 {n}。现有卷不变。")
                }
            }
            Rebuild => {
                f.work(
                    t("正在重建索引…", "Rebuilding index…"),
                    StorageCommand::Rebuild,
                )
                .await?;
                done.changed = true;
                t(
                    "检索索引已更新。没有重新识别图片。",
                    "Search index rebuilt. Images were not rescanned.",
                )
                .into()
            }
            Verify(v) => {
                f.work(
                    t("正在核对卷及图片摘要…", "Verifying image digests…"),
                    StorageCommand::Verify {
                        volume: (&v).into(),
                    },
                )
                .await?;
                done.changed = true;
                format!("{} {}", v.name, t("已通过校验。", "verified."))
            }
            Seal(v) => {
                let name = &v.name;
                f.confirm(if en{format!("Seal {name} now?")}else{format!("提前封存 {name}？")},
                    if en{format!("Verify {} images. New images will go into another volume. Existing files will stay in place.",v.images)}
                    else{format!("将校验 {} 张原件。新内容将写入其他卷，现有文件不会迁移。",v.images)},t("封卷","Seal"),false).await?;
                f.work(
                    t("正在封卷并校验…", "Sealing and verifying…"),
                    StorageCommand::Seal {
                        volume: (&v).into(),
                    },
                )
                .await?;
                done.changed = true;
                format!("{name} {}", t("已封卷。", "sealed."))
            }
            Compact(v) => {
                let name = &v.name;
                let free = size(v.free);
                f.confirm(if en{format!("Compact {name}?")}else{format!("缩小 {name} 文件？")},
                    if en{format!("{free} is reusable. Actual savings may vary. Pending originals will not be removed.")}
                    else{format!("卷内可复用 {free}，实际缩小量以完成后的文件为准。未确认删除的图片不会移除。")},t("回收空间","Reclaim space"),false).await?;
                let r = f
                    .work(
                        t("正在回收空页…", "Reclaiming space…"),
                        StorageCommand::Compact {
                            volume: (&v).into(),
                        },
                    )
                    .await?;
                done.changed = true;
                if r.bytes <= 0 {
                    t(
                        "回收已完成，卷文件大小未变。",
                        "Compaction finished. File size unchanged.",
                    )
                    .into()
                } else if en {
                    format!("Reclaimed {}.", size(r.bytes))
                } else {
                    format!("卷文件缩小了 {}。", size(r.bytes))
                }
            }
            Purge(v) => {
                let Some(Reading::Purge { count, proof }) = f
                    .call(StorageCommand::InspectPurge {
                        volume: (&v).into(),
                    })
                    .await?
                    .reading
                else {
                    return Err(self.changed_error());
                };
                if proof.is_empty() || count <= 0 || count != v.pending {
                    return Err(self.changed_error());
                }
                let name = &v.name;
                f.confirm(if en{format!("Remove {count} unreferenced originals from {name}?")}else{format!("从 {name} 移除 {count} 张无引用原件？")},
                    format!("{}\n{}",v.path,t("此操作无法撤销。仍被引用的图片、其他卷中的副本与备份均保留。清理后的空页可在卷内复用，文件不会立即缩小。","This cannot be undone. Referenced images, copies in other volumes and backups are kept. The space can be reused within this file.")),
                    t("确认清理","Remove originals"),true).await?;
                let count = f
                    .work(
                        t(
                            "正在重新核对原件与引用…",
                            "Checking originals and references…",
                        ),
                        StorageCommand::Purge {
                            volume: (&v).into(),
                            proof,
                        },
                    )
                    .await?
                    .count;
                done.changed = true;
                if en {
                    format!("Removed {count} originals. Compact the volume to reclaim disk space.")
                } else {
                    format!("已清理 {count} 张原件。空页可复用，选择「回收空间」可进一步缩小文件。")
                }
            }
            Migrate(v) => {
                let folder = f
                    .choose(t("选取图片卷的目标目录", "Choose destination folder"), true)
                    .await?;
                let path = Path::new(&folder)
                    .join(&v.name)
                    .to_string_lossy()
                    .into_owned();
                let bytes = size(v.bytes);
                f.confirm(if en{format!("Copy and verify {}?",v.name)}else{format!("复制并校验 {}？",v.name)},
                    format!("{}\n→ {path}\n{bytes} · {}",v.path,t("若迁往另一磁盘，移除源卷后原盘预计释放同等空间。校验后再决定是否移除。现有同名文件不会被覆盖。","Moving to another disk can free this much space. Decide whether to remove the source after verification. Existing files will not be overwritten.")),
                    t("复制并校验","Copy and verify"),false).await?;
                let ticket = Uuid::new_v4().to_string();
                f.work(
                    t(
                        "正在核对卷号、大小和摘要…",
                        "Checking ID, size and checksum…",
                    ),
                    StorageCommand::StageCopy {
                        id: ticket.clone(),
                        volume: (&v).into(),
                    },
                )
                .await?;
                self.transfer.replace(Some((&v).into()));
                self.edit(|s| {
                    s.transfer = ticket;
                    s.moving = v.id;
                    s.destination = path;
                    s.transfer_ready = false;
                });
                String::new()
            }
            Keep => {
                f.call(StorageCommand::Keep {
                    id: view.transfer.clone(),
                })
                .await?;
                self.forget_transfer();
                t(
                    "已结束迁移，未移除源卷。",
                    "Transfer ended. The original was kept.",
                )
                .into()
            }
            Finish => {
                let old = self
                    .transfer
                    .borrow()
                    .clone()
                    .ok_or_else(|| self.changed_error())?;
                let dest = &view.destination;
                let bytes = size(old.bytes);
                f.confirm(t("切换到新位置并移除源卷？","Switch location and remove the original?").into(),
                    if en{format!("Keep {dest}\nRemove {} ({bytes})\nThis may leave only one copy.",old.path)}else{format!("保留 {dest}\n移除 {}\n源文件大小为 {bytes}。移除后可能只剩这一份原件。",old.path)},
                    t("移除源卷","Remove original"),true).await?;
                f.work(
                    t(
                        "正在重新校验并登记位置…",
                        "Rechecking and updating location…",
                    ),
                    StorageCommand::Finish {
                        id: view.transfer.clone(),
                        volume: old,
                    },
                )
                .await?;
                self.forget_transfer();
                done.changed = true;
                if en {
                    format!("Moved to {dest}.")
                } else {
                    format!("已迁移至 {dest}。")
                }
            }
            Attach {
                expected,
                copy,
                existing,
            } => {
                let path = if existing {
                    expected
                        .as_ref()
                        .ok_or_else(|| self.changed_error())?
                        .path
                        .clone()
                } else {
                    f.choose(
                        t("选取要核对的图片卷文件", "Choose a volume to verify"),
                        false,
                    )
                    .await?
                };
                let id = f
                    .call(StorageCommand::InspectVolume { path: path.clone() })
                    .await?
                    .id;
                if id == view.moving || expected.as_ref().is_some_and(|v| v.id != id) {
                    return Err(self.changed_error());
                }
                let v = view
                    .volumes
                    .iter()
                    .find(|v| v.id == id)
                    .ok_or_else(|| self.changed_error())?;
                let copy = copy || (v.external && !v.sealed);
                let next = if copy {
                    let dest = Path::new(&view.path).join(&v.name);
                    format!(
                        "→ {} ({})\n{}",
                        dest.display(),
                        size(v.bytes),
                        t("源文件保持不变。", "The original stays in place.")
                    )
                } else {
                    t(
                        "将更新此卷在当前资料库中的关联位置。原位置的文件不会被移除。",
                        "Update the volume location. The original file will not be removed.",
                    )
                    .into()
                };
                let verb = if copy {
                    t("接回到本机", "Copy locally")
                } else {
                    t("重新关联", "Relink")
                };
                f.confirm(
                    format!("{verb} {}?", v.name),
                    format!(
                        "{path}\n{} {} · v{}\n{next}",
                        v.images,
                        t("张原件", "images"),
                        v.version
                    ),
                    if copy {
                        t("校验并复制", "Verify and copy")
                    } else {
                        t("校验并关联", "Verify and relink")
                    },
                    false,
                )
                .await?;
                let r = f
                    .work(
                        t("正在核对图片卷…", "Verifying volume…"),
                        StorageCommand::Attach {
                            volume: v.into(),
                            copy,
                        },
                    )
                    .await?;
                done.changed = true;
                let mode = if r.external {
                    t("只读接回", "Connected read only")
                } else if r.path != path {
                    t("复制到本机", "Copied locally")
                } else {
                    t("关联", "Linked")
                };
                format!("{mode} {} · {} {}", v.name, v.images, t("张图片", "images"))
            }
            Backup(full) => {
                let folder = f
                    .choose(t("选取备份存放位置", "Choose a backup folder"), true)
                    .await?;
                let now = time::OffsetDateTime::now_utc();
                let name = format!(
                    "AndThen {}T{:02}-{:02}-{:02}Z {}",
                    now.date(),
                    now.hour(),
                    now.minute(),
                    now.second(),
                    &Uuid::new_v4().to_string()[..6]
                );
                let dest = Path::new(&folder).join(&name);
                let bytes = size(
                    view.volumes
                        .iter()
                        .filter(|_| full)
                        .fold(view.catalog_bytes, |sum, v| sum.saturating_add(v.bytes)),
                );
                let count = view
                    .volumes
                    .iter()
                    .fold(0i64, |sum, v| sum.saturating_add(v.images));
                let description = if full {
                    t("将封存写入中的图片卷，逐卷复制并校验。新图片写入新卷。","Active volumes will be sealed, copied and verified. New images will use a new volume.").into()
                } else if en {
                    format!(
                        "Keep the source volumes for {count} originals. This is a catalog-only backup."
                    )
                } else {
                    format!("仅备份主库，当前 {count} 份图片原件需保留对应图片卷。")
                };
                f.confirm(if full{t("封卷并创建完整备份？","Seal volumes and back up everything?")}else{t("创建主库快照？","Back up the catalog?")}.into(),
                    format!("{}\n≈ {bytes} · {description}\n{}",dest.display(),t("备份未加密，包含本机文字和贴窗恢复副本，不含视频文件、导出文件和 API Key。","Unencrypted. Includes text and pinned copies. Excludes video files, exports and API keys.")),t("创建备份","Create backup"),false).await?;
                f.native(Request::Flush).await.map_err(|error| {
                    format!(
                        "{} {error}",
                        t(
                            "贴窗副本尚未保存，备份未开始。",
                            "Pins could not be saved. Backup cancelled."
                        )
                    )
                })?;
                f.work(
                    t("正在生成独立备份…", "Creating backup…"),
                    StorageCommand::Backup { name, full },
                )
                .await?;
                let catalog = dest.join("AndThen.sqlite");
                let report = port
                    .background(move || andthen_storage::archive::Snapshot::inspect(&catalog))
                    .await
                    .map_err(|code| backup::failure(code, en))?;
                if report.full != full {
                    return Err(backup::failure(-12, en));
                }
                self.edit(|s| s.latest = dest.to_string_lossy().into_owned());
                done.changed = true;
                let (records, images) = (report.records, report.count);
                match (en, full) {
                    (true, true) => {
                        format!("Backup complete · {records} records and {images} originals.")
                    }
                    (false, true) => {
                        format!("完整备份已完成 · {records} 条记录、{images} 份图片原件。")
                    }
                    (true, false) => format!(
                        "Catalog saved · {records} records. Reconnect {images} originals after restoring."
                    ),
                    (false, false) => format!(
                        "主库快照已完成 · {records} 条记录，不含 {images} 份图片原件。恢复后需接回对应图片卷。"
                    ),
                }
            }
            Restore => {
                let file = f
                    .choose(
                        t(
                            "选取主库快照 AndThen.sqlite",
                            "Choose an AndThen.sqlite snapshot",
                        ),
                        false,
                    )
                    .await?;
                let folder = f
                    .choose(
                        t(
                            "选取恢复位置，应用将在此新建目录",
                            "Choose where to create the restored folder",
                        ),
                        true,
                    )
                    .await?;
                f.native(Request::CheckRestoreGrants).await?;
                f.current()?;
                let source = std::path::PathBuf::from(&file);
                let snapshot = port
                    .background(move || andthen_storage::archive::Snapshot::inspect(&source))
                    .await
                    .map_err(|code| backup::failure(code, en))?;
                let name = format!("AndThen-Restored-{}", &Uuid::new_v4().to_string()[..8]);
                let dest = Path::new(&folder).join(&name);
                let label = if snapshot.full {
                    t("从完整备份恢复？", "Restore a full backup?")
                } else {
                    t("从主库快照恢复？", "Restore the catalog?")
                };
                let info = if snapshot.full {
                    t(
                        "逐卷校验并复制可用副本，缺卷不影响文字恢复。",
                        "Available copies are verified. Missing volumes won't block text recovery.",
                    )
                } else {
                    t(
                        "不含图片原件，恢复后需接回原卷。",
                        "Reconnect originals after restoring the catalog.",
                    )
                };
                f.confirm(
                    label.into(),
                    format!(
                        "{file}\n→ {}\n{} {} · {} {}\n{info} {}",
                        dest.display(),
                        snapshot.records,
                        t("条记录", "records"),
                        snapshot.count,
                        t("份图片原件", "images"),
                        t(
                            "当前资料库保持不变，恢复后自行决定是否切换。",
                            "Your current library stays active until you choose to switch."
                        )
                    ),
                    t("恢复到新目录", "Restore in new folder"),
                    false,
                )
                .await?;
                f.native(Request::CheckRestoreGrants).await?;
                f.current()?;
                self.edit(|s| {
                    s.status = t(
                        "正在恢复主库并逐卷校验…",
                        "Restoring and verifying volumes…",
                    )
                    .into()
                });
                self.publish(port);
                let full = snapshot.full;
                let output = dest.clone();
                port.background(move || snapshot.restore(&output))
                    .await
                    .map_err(|code| backup::failure(code, en))?;
                let r = f.call(StorageCommand::OpenRestored { name }).await?;
                let report = self.report(r, &dest.to_string_lossy(), Some(full))?;
                self.edit(|s| s.restore(report));
                String::new()
            }
            Switch => {
                f.confirm(
                    t("已恢复到独立资料库", "Library restored separately").into(),
                    format!(
                        "{}\n{} {}\n{}",
                        view.restored,
                        t("保留当前资料库", "Keep current library at"),
                        view.path,
                        t(
                            "现在切换到恢复的资料库吗？",
                            "Switch to the restored library now?"
                        )
                    ),
                    t("切换资料库", "Switch Library"),
                    false,
                )
                .await?;
                done.switch = true;
                String::new()
            }
            Reconnect(index) => {
                let row = &view.results[index];
                let name = &row.name;
                let file = f
                    .choose(
                        &format!(
                            "{} {name}",
                            t("为恢复的新库选择", "Choose for restored library")
                        ),
                        false,
                    )
                    .await?;
                let r = f
                    .call(StorageCommand::InspectVolume { path: file.clone() })
                    .await?;
                if r.id != row.id {
                    return Err(self.changed_error());
                }
                f.confirm(
                    format!(
                        "{} {name}?",
                        t("为恢复的新库接回", "Reconnect to restored library")
                    ),
                    format!(
                        "{file}\n→ {}\n{} {} · {}\n{}",
                        row.volume.path,
                        row.images,
                        t("张原件", "images"),
                        size(row.volume.bytes),
                        t(
                            "当前资料库和源文件保持不变。",
                            "The current library and source are unchanged."
                        )
                    ),
                    t("校验并复制到新库", "Verify and copy"),
                    false,
                )
                .await?;
                let report = f
                    .work(
                        t("正在为新库接回原件…", "Reconnecting originals…"),
                        StorageCommand::Reconnect {
                            volume: (&row.volume).into(),
                        },
                    )
                    .await?;
                let mut report = self.report(report, &view.restored, None)?;
                let linked = report
                    .rows
                    .iter_mut()
                    .find(|v| v.id == row.id && v.online)
                    .ok_or_else(|| self.changed_error())?;
                linked.result = t(
                    "另选原件校验通过 · 已复制到新库",
                    "Verified and copied into the restored library",
                )
                .into();
                self.edit(|s| s.restore(report));
                if en {
                    format!("Reconnected {name}. The current library has not changed.")
                } else {
                    format!("已为新库接回 {name}。当前资料库未切换。")
                }
            }
        };
        Ok(done)
    }
}
