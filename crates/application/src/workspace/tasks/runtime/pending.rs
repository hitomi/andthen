use super::*;
use delivery::{Key, Phase};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    Save(ExecutionId),
    Delivery(Delivery),
    Receipt,
    Unknown,
    History,
    Capture,
    PinRecovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Save(ExecutionId, u64),
    Delivery(Key, Uuid, Representation),
    History(Uuid, Uuid),
    Capture(Uuid, Uuid),
    PinRecovery(Uuid, Uuid),
}

/// An action is valid only for this exact revision of an unresolved item.
/// No user content, paths or process identities are exposed in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    scope: Uuid,
    identity: Identity,
    kind: PendingKind,
}
impl Pending {
    pub fn execution(self) -> Option<ExecutionId> {
        if let Identity::Save(id, _) = self.identity {
            Some(id)
        } else {
            None
        }
    }
    pub fn kind(self) -> PendingKind {
        self.kind
    }
    pub fn needs_folder(self) -> bool {
        self.kind == PendingKind::Delivery(Delivery::Export)
    }
    pub fn can_retry(self) -> bool {
        matches!(
            self.kind,
            PendingKind::Save(_)
                | PendingKind::Receipt
                | PendingKind::History
                | PendingKind::Capture
                | PendingKind::Delivery(Delivery::Copy | Delivery::Pin | Delivery::Export)
                | PendingKind::PinRecovery
        )
    }
    pub fn can_abandon(self) -> bool {
        self.kind != PendingKind::PinRecovery
    }
    pub fn label(self, english: bool) -> String {
        let (zh, en) = match self.kind {
            PendingKind::Save(_) => (
                "保存失败，结果仍在此工作区",
                "Save failed. The result is still in this workspace.",
            ),
            PendingKind::Capture => (
                "截图尚未保存。重试不会重复复制。",
                "Retry saving the capture without copying it again.",
            ),
            PendingKind::History => (
                "已复制，历史登记失败。重试仅补记这次复制。",
                "Copied. Retry adds this event to history without copying again.",
            ),
            PendingKind::PinRecovery => (
                "贴窗恢复记录未写入。重试只更新恢复记录。",
                "Retry writing the pin recovery record without opening another window.",
            ),
            PendingKind::Receipt => (
                "交付回执未保存。重试只补记回执，放弃后重开将显示结果未知。",
                "Retry saves only the receipt. Discarding it leaves the outcome unknown on reopen.",
            ),
            PendingKind::Unknown => (
                "交付结果未知，请核对目标。不会重新发送",
                "Outcome unknown. Check the destination. Nothing will be resent.",
            ),
            PendingKind::Delivery(Delivery::Copy) if self.can_retry() => (
                "复制失败，可重试复制",
                "Copy failed. You can retry copying.",
            ),
            PendingKind::Delivery(Delivery::Copy) => (
                "复制失败，请回到原内容重新确认",
                "Copy failed. Return to the source to confirm.",
            ),
            PendingKind::Delivery(Delivery::Paste) => (
                "粘贴失败，请重新确认输入位置",
                "Paste failed. Confirm the insertion point again.",
            ),
            PendingKind::Delivery(Delivery::Export) => (
                "导出失败，重新选择文件夹后仅重试此项",
                "Export failed. Choose a folder to retry just this item.",
            ),
            PendingKind::Delivery(Delivery::Pin) => (
                "贴出失败，请重新确认目标窗口",
                "Pin failed. Confirm the target window again.",
            ),
        };
        let label = if english { en } else { zh };
        match self.identity {
            Identity::PinRecovery(id, _) | Identity::Capture(id, _) | Identity::History(id, _) => {
                format!("{} · {}", label, &id.simple().to_string()[..8])
            }
            Identity::Save(id, _) => format!("{} · {}", label, &id.0.simple().to_string()[..8]),
            Identity::Delivery(key, ..) => format!(
                "{} · {} #{}",
                label,
                &key.intent.simple().to_string()[..8],
                u64::from(key.index) + 1
            ),
        }
    }
    pub(crate) fn delivery(self, tasks: &Tasks) -> Result<(Key, Uuid), Error> {
        tasks.drain();
        match self.identity {
            Identity::Delivery(key, token, _) if tasks.scope == self.scope => Ok((key, token)),
            _ => Err(Error::Stale),
        }
    }
    fn save(self, tasks: &Tasks) -> Result<ExecutionId, Error> {
        tasks.check_open()?;
        tasks.drain();
        let Identity::Save(id, sequence) = self.identity else {
            return Err(Error::Invalid);
        };
        if tasks.scope != self.scope
            || !tasks
                .executions
                .borrow()
                .get(&id)
                .is_some_and(|e| e.sequence == sequence && matches!(e.state, State::PendingSave(_)))
        {
            return Err(Error::Stale);
        }
        Ok(id)
    }
}
impl Tasks {
    pub fn pending(&self) -> Vec<Pending> {
        self.drain();
        let mut list = self
            .executions
            .borrow()
            .iter()
            .filter_map(|(&id, entry)| {
                matches!(entry.state, State::PendingSave(_)).then_some(Pending {
                    scope: self.scope,
                    identity: Identity::Save(id, entry.sequence),
                    kind: PendingKind::Save(id),
                })
            })
            .collect::<Vec<_>>();
        list.extend(self.deliveries.borrow().pending().filter_map(
            |(key, token, phase, op, rep)| {
                Some(Pending {
                    scope: self.scope,
                    identity: Identity::Delivery(key, token, rep),
                    kind: match phase {
                        Phase::Active => return None,
                        Phase::Unknown => PendingKind::Unknown,
                        Phase::Retry => PendingKind::Delivery(op),
                        Phase::Record(_) => PendingKind::Receipt,
                    },
                })
            },
        ));
        list.extend(
            self.history
                .pending()
                .into_iter()
                .map(|(key, token)| Pending {
                    scope: self.scope,
                    identity: Identity::History(key, token),
                    kind: PendingKind::History,
                }),
        );
        list.extend(
            self.captures
                .pending()
                .into_iter()
                .map(|(id, token)| Pending {
                    scope: self.scope,
                    identity: Identity::Capture(id, token),
                    kind: PendingKind::Capture,
                }),
        );
        list.extend(
            crate::pins::registry::managed::pending_copies(self)
                .into_iter()
                .map(|(id, version)| Pending {
                    scope: self.scope,
                    identity: Identity::PinRecovery(id, version),
                    kind: PendingKind::PinRecovery,
                }),
        );
        list.sort_by_key(|pending| match pending.identity {
            Identity::PinRecovery(key, _) => (key, 0),
            Identity::Capture(key, _) => (key, 0),
            Identity::History(key, _) => (key, 0),
            Identity::Save(id, _) => (id.0, 0),
            Identity::Delivery(key, ..) => (key.intent, key.index),
        });
        list
    }
    fn repair_history(&self, item: Pending, discard: bool) -> Result<(), Error> {
        self.check_open()?;
        let Identity::History(key, token) = item.identity else {
            return Err(Error::Invalid);
        };
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        if item.scope != self.scope || !std::ptr::eq(self, Rc::as_ptr(&app.tasks)) {
            return Err(Error::Stale);
        }
        self.history.repair(
            &app.clipboard(0),
            self.live.get().ok_or(Error::Retired)?.clone(),
            key,
            token,
            discard,
        )?;
        self.refresh();
        Ok(())
    }
    pub fn retry(self: &Rc<Self>, item: Pending) -> Result<Option<Subscription>, Error> {
        match item.kind {
            PendingKind::PinRecovery => {
                self.check_open()?;
                let Identity::PinRecovery(id, version) = item.identity else {
                    return Err(Error::Invalid);
                };
                if self.scope != item.scope {
                    return Err(Error::Stale);
                }
                crate::pins::registry::managed::retry_copy(self, id, version)?;
                self.refresh();
                Ok(None)
            }
            PendingKind::Save(_) => self
                .queue(self.retry_save(item.save(self)?)?, None)
                .map(Some),
            PendingKind::Receipt => self.repair(item, false).map(|()| None),
            PendingKind::Capture => self.repair_capture(item, false).map(|()| None),
            PendingKind::History => self.repair_history(item, false).map(|()| None),
            _ => Err(Error::Denied),
        }
    }
    fn repair_capture(&self, item: Pending, discard: bool) -> Result<(), Error> {
        let Identity::Capture(key, token) = item.identity else {
            return Err(Error::Invalid);
        };
        if item.scope != self.scope {
            return Err(Error::Retired);
        }
        self.captures.repair(key, token, discard)
    }
    pub fn abandon(&self, item: Pending) -> Result<(), Error> {
        if item.kind == PendingKind::Capture {
            return self.repair_capture(item, true);
        }
        if !item.can_abandon() {
            return Err(Error::Denied);
        }
        if matches!(item.kind, PendingKind::History) {
            return self.repair_history(item, true);
        }
        if !matches!(item.kind, PendingKind::Save(_)) {
            return self.repair(item, true);
        }
        let id = item.save(self)?;
        let mut table = self.executions.borrow_mut();
        let entry = table.get_mut(&id).ok_or(Error::Missing)?;
        let save = entry.publication.current().ok_or(Error::Stale)?;
        let live = self.live.get().ok_or(Error::Retired)?;
        live.abandon_publication(save.key)?;
        entry.state = State::Complete(save.ready.clone());
        entry.publication.release();

        entry.sequence += 1;
        if entry.disposable() {
            table.remove(&id);
        }
        drop(table);
        self.mailbox.notify();
        self.refresh();
        Ok(())
    }
}
