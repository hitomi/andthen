//! Windows has an explicit quit mode. Neither a notification icon nor a
//! queued shortcut owns a GPUI window or extends a workspace's lifetime.
use super::{DesktopWorkspace, label};
use andthen_application::{
    platform::{ReadError, Sequence},
    preferences::tools::Shortcut,
    workspace::{ActivationPort, timely},
};
use std::time::Instant;

pub(crate) fn tray_registered(active: bool, reveal: impl FnOnce(), feedback: impl FnOnce(String)) {
    if !active {
        reveal();
        feedback(
            label(
                "无法显示托盘图标，关闭最后一个窗口将退出。",
                "Tray unavailable. Closing the last window will quit AndThen.",
            )
            .into(),
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Close {
    Stay,
    Quit,
    Denied,
}

pub(crate) fn close_window(tray: bool, remaining: impl FnOnce() -> bool) -> Close {
    if tray || DesktopWorkspace::generation().is_none() || remaining() {
        Close::Stay
    } else if DesktopWorkspace::should_terminate() {
        Close::Quit
    } else {
        Close::Denied
    }
}

pub(crate) struct Trigger<S> {
    pub generation: u64,
    pub pressed: Instant,
    pub screen: Option<S>,
    pub key: Option<(u32, Result<Sequence, ReadError>)>,
}

impl<S: Copy> Trigger<S> {
    pub fn submit(self, tx: Option<&async_channel::Sender<Self>>, feedback: impl FnOnce(String)) {
        if !tx.is_some_and(|tx| tx.try_send(self).is_ok()) {
            feedback(
                label(
                    "快捷操作排队失败，请重试。",
                    "Could not queue shortcut. Try again.",
                )
                .into(),
            );
        }
    }

    pub fn activate(
        &self,
        host: &impl ActivationPort,
        resolve: impl FnOnce(u32, Result<Sequence, ReadError>) -> Option<(String, Shortcut)>,
    ) -> Option<String> {
        if DesktopWorkspace::generation() != Some(self.generation) {
            return None;
        }
        let app = DesktopWorkspace::application()?;
        let (id, binding) = match self.key {
            None => ("截图".to_owned(), None),
            Some((token, revision)) => {
                let (id, binding) = resolve(token, revision)?;
                (id, Some(binding))
            }
        };
        app.activate(host, &id, binding, crate::english())
            .err()
            .map(|error| error.message(crate::english()))
    }

    pub fn display(&self, now: Instant) -> Result<S, &'static str> {
        self.screen
            .filter(|_| now.checked_duration_since(self.pressed).is_some_and(timely))
            .ok_or_else(|| {
                label(
                    "无法及时截取当前屏幕，请重试。",
                    "Could not capture the screen in time. Try again.",
                )
            })
    }
}

#[cfg(test)]
mod tests;
