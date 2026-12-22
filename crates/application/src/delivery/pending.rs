use super::*;
use crate::workspace::tasks::runtime::Actions;
use std::rc::Rc;

impl Pending {
    pub(crate) fn delivery(self, owner: &Tasks) -> Result<(Key, Uuid), Error> {
        self.check(owner)?;
        let index = self.slot.ok_or(Error::Stale)?;
        Ok((
            Key {
                intent: self.key,
                index,
            },
            self.token,
        ))
    }
    pub fn is_receipt(self) -> bool {
        self.handled_by(&RECEIPT)
    }
    pub fn is_unknown(self) -> bool {
        self.handled_by(&UNKNOWN)
    }
    pub fn retries_delivery(self, operation: Delivery) -> bool {
        self.handled_by(action(operation))
    }
}
const fn action(op: Delivery) -> &'static Actions {
    match op {
        Delivery::Copy => &COPY,
        Delivery::Paste => &PASTE,
        Delivery::Pin => &PIN,
        Delivery::Export => &EXPORT,
    }
}
fn discard(tasks: &Tasks, item: Pending) -> Result<(), Error> {
    tasks.repair(item, true)
}
fn retry(
    tasks: &Rc<Tasks>,
    item: Pending,
    folder: Option<ExportFolder>,
) -> Result<Option<Subscription>, Error> {
    if item.handled_by(&COPY) && tasks.devices.get().is_none() {
        return Err(Error::Denied);
    }
    let batch = tasks.retry_delivery(item, &tasks.capabilities())?;
    if item.handled_by(&COPY) {
        tasks.copy_batch(batch)?
    } else if item.handled_by(&PIN) {
        tasks.pin_batch(batch)?
    } else {
        tasks.export_batch(batch, folder.ok_or(Error::Denied)?)?
    }
    Ok(None)
}
static RECEIPT: Actions = Actions {
    label: (
        "交付回执未保存。重试只补记回执，放弃后重开将显示结果未知。",
        "Retry saves only the receipt. Discarding it leaves the outcome unknown on reopen.",
    ),
    retry: Some(|owner, item, _| owner.repair(item, false).map(|()| None)),
    abandon: Some(discard),
    folder: false,
};
static UNKNOWN: Actions = Actions {
    label: (
        "交付结果未知，请核对目标。不会重新发送",
        "Outcome unknown. Check the destination. Nothing will be resent.",
    ),
    retry: None,
    abandon: Some(discard),
    folder: false,
};
static COPY: Actions = Actions {
    label: (
        "复制失败，可重试复制",
        "Copy failed. You can retry copying.",
    ),
    retry: Some(retry),
    abandon: Some(discard),
    folder: false,
};
static PASTE: Actions = Actions {
    label: (
        "粘贴失败，请重新确认输入位置",
        "Paste failed. Confirm the insertion point again.",
    ),
    retry: None,
    abandon: Some(discard),
    folder: false,
};
static PIN: Actions = Actions {
    label: (
        "贴出失败，请重新确认目标窗口",
        "Pin failed. Confirm the target window again.",
    ),
    retry: Some(retry),
    abandon: Some(discard),
    folder: false,
};
static EXPORT: Actions = Actions {
    label: (
        "导出失败，重新选择文件夹后仅重试此项",
        "Export failed. Choose a folder to retry just this item.",
    ),
    retry: Some(retry),
    abandon: Some(discard),
    folder: true,
};
impl Ledger {
    pub(crate) fn append_pending(&self, owner: &Tasks, out: &mut Vec<Pending>) {
        for (key, token, phase, op, _) in self.pending() {
            let actions = match phase {
                Phase::Active => continue,
                Phase::Unknown => &UNKNOWN,
                Phase::Retry => action(op),
                Phase::Record(_) => &RECEIPT,
            };
            let mut item = Pending::new(owner, key.intent, token, actions);
            item.slot = Some(key.index);
            out.push(item);
        }
    }
}
