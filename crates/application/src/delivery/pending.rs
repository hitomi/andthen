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
        self.handled_by(&RECEIPT) || self.handled_by(&UNSENT_RECEIPT)
    }
    pub fn is_unknown(self) -> bool {
        self.handled_by(&UNKNOWN) || self.handled_by(&UNKNOWN_INSERTION)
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
        tasks.mount_batch(batch, None)?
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
static UNSENT_RECEIPT: Actions = Actions {
    label: (
        "复制成功，未发送粘贴。重试只补记回执，放弃后重开可能无法核实结果。",
        "Copied. Paste was not sent. Retry saves only the receipt. Discarding it may lose this information on reopen.",
    ),
    ..RECEIPT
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
static UNKNOWN_INSERTION: Actions = Actions {
    label: (
        "复制成功，粘贴结果未知。请核对目标，不会重新发送。",
        "Copied. Paste outcome unknown. Check the destination. Nothing will be resent.",
    ),
    ..UNKNOWN
};
static UNSENT: Actions = Actions {
    label: ("复制成功，未发送粘贴。", "Copied. Paste was not sent."),
    ..PASTE
};
static RESELECT: Actions = Actions {
    label: (
        "交付失败，原授权不可用。请重新选择内容",
        "Delivery failed. Choose the content again to authorize a new action.",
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
        for (key, entry) in &self.items {
            let actions = match entry.phase {
                Phase::Active => continue,
                Phase::Unknown if entry.clipboard_confirmed => &UNKNOWN_INSERTION,
                Phase::Unknown => &UNKNOWN,
                Phase::Retry if entry.clipboard_confirmed => &UNSENT,
                Phase::Retry if !entry.source.permits(entry.op) => &RESELECT,
                Phase::Retry => action(entry.op),
                Phase::Record(Outcome::Failed) if entry.clipboard_confirmed => &UNSENT_RECEIPT,
                Phase::Record(_) => &RECEIPT,
            };
            let mut item = Pending::new(owner, key.intent, entry.token, actions);
            item.slot = Some(key.index);
            out.push(item);
        }
    }
}
