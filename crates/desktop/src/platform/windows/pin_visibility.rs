//! USER32 applies capture affinity to a top-level window, not to an individual
//! stream. Overlapping jobs can share the same policy but cannot contradict it.
//! Only hold weak references to HWND owners across asynchronous frame reads.
use super::workspace;
use crate::library::label;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::*};

thread_local! {
    static MEMBERS:RefCell<Vec<Weak<Member>>>=const{RefCell::new(Vec::new())};
    static CURRENT:RefCell<Weak<Scope>>=const{RefCell::new(Weak::new())};
}
fn unsupported() -> &'static str {
    label(
        "系统无法排除贴窗。已取消采集，请关闭贴窗后重试。",
        "Windows could not exclude pins. Capture cancelled. Close pins and try again.",
    )
}

pub(super) struct Member {
    hwnd: HWND,
    body: bool,
    previous: Cell<Option<u32>>,
}

impl Member {
    pub(super) fn register(hwnd: HWND, body: bool) -> Option<Rc<Self>> {
        let pin = Rc::new(Self {
            hwnd,
            body,
            previous: Cell::new(None),
        });
        if let Some(active) = CURRENT.with_borrow(Weak::upgrade)
            && !pin.apply(active.include)
        {
            workspace::feedback(
                label(
                    "采集期间无法安全显示此贴窗，请在采集结束后重试。",
                    "Cannot safely show this pin during capture. Try again when capture finishes.",
                )
                .into(),
            );
            return None;
        }
        MEMBERS.with_borrow_mut(|members| {
            members.retain(|m| m.strong_count() != 0);
            members.push(Rc::downgrade(&pin));
        });
        Some(pin)
    }

    fn affinity(&self) -> Option<u32> {
        let mut current = WDA_NONE;
        // SAFETY: Member is tied to this UI-thread GPUI panel, never a
        // reconstructed HWND. USER32 writes exactly one DWORD.
        (unsafe { GetWindowDisplayAffinity(self.hwnd, &mut current) } != 0).then_some(current)
    }

    fn managed_default(&self) -> bool {
        // GetWindowDisplayAffinity requires a layered window. GPUI also
        // creates non-layered top-level HWNDs. They start at WDA_NONE and
        // only this adapter can change the policy of a pin HWND.
        unsafe {
            IsWindow(self.hwnd) != 0
                && GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0
        }
    }
    fn apply(&self, include: bool) -> bool {
        if include && self.body {
            return true;
        }
        let before = match self.affinity() {
            Some(value) => value,
            None if self.managed_default() => WDA_NONE,
            None => return false,
        };
        if before == WDA_EXCLUDEFROMCAPTURE {
            return true;
        }
        // SAFETY: The app owns this top-level window. Read back the operation
        // since old builds can substitute WDA_MONITOR for full exclusion.
        if unsafe { SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE) } == 0 {
            return false;
        }
        self.previous.set(Some(before));
        self.affinity().map_or_else(
            || self.managed_default(),
            |value| value == WDA_EXCLUDEFROMCAPTURE,
        )
    }

    fn restore(&self) -> bool {
        let Some(before) = self.previous.take() else {
            return true;
        };
        // SAFETY: called synchronously on the window's owner thread.
        if unsafe { IsWindow(self.hwnd) } == 0 {
            return true;
        }
        let ok = unsafe { SetWindowDisplayAffinity(self.hwnd, before) } != 0
            && self
                .affinity()
                .map_or_else(|| self.managed_default(), |value| value == before);
        if !ok {
            self.previous.set(Some(before));
        }
        ok
    }
}
impl Drop for Member {
    fn drop(&mut self) {
        self.restore();
    }
}

pub(super) struct Scope {
    include: bool,
}
impl Scope {
    pub(super) fn acquire(include: bool) -> Result<Rc<Self>, &'static str> {
        if let Some(active) = CURRENT.with_borrow(Weak::upgrade) {
            return if active.include == include {
                Ok(active)
            } else {
                Err(label(
                    "其他采集正在使用不同的贴窗设置，请稍后重试。",
                    "Another capture uses a different pin setting. Try again after it finishes.",
                ))
            };
        }
        let scope = Rc::new(Self { include });
        CURRENT.with_borrow_mut(|s| *s = Rc::downgrade(&scope));
        for member in members() {
            if !member.restore() || !member.apply(include) {
                return Err(unsupported());
            }
        }
        Ok(scope)
    }

    /// Keep exclusion in force through native teardown, even if a timeout
    /// has already retired the visible controller.
    pub(super) fn until_worker_returns(
        self: Rc<Self>,
        cx: &gpui::AsyncApp,
    ) -> async_channel::Sender<()> {
        let (tx, rx) = async_channel::bounded(1);
        cx.spawn(async move |_| {
            let _ = rx.recv().await;
            drop(self);
        })
        .detach();
        tx
    }
}
fn members() -> Vec<Rc<Member>> {
    MEMBERS.with_borrow(|list| list.iter().filter_map(Weak::upgrade).collect())
}
/// Native screen pixels in the capture scene's y-up coordinates. Toolbars,
/// menus and color panels are never part of a frozen pin layer.
pub(super) fn coverage(screen: andthen_core::Rect) -> Vec<andthen_core::Rect> {
    members()
        .into_iter()
        .filter_map(|m| {
            let mut r = windows_sys::Win32::Foundation::RECT::default();
            // SAFETY: registered panels own these top-level HWNDs on this thread.
            if !m.body
                || unsafe {
                    IsWindowVisible(m.hwnd) == 0
                        || IsIconic(m.hwnd) != 0
                        || GetWindowRect(m.hwnd, &mut r) == 0
                }
            {
                return None;
            }
            andthen_core::Rect::new(
                r.left.into(),
                -f64::from(r.bottom),
                f64::from(r.right - r.left),
                f64::from(r.bottom - r.top),
            )
            .intersection(screen)
        })
        .collect()
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut restored = true;
        for member in members() {
            restored &= member.restore();
        }
        if !restored {
            workspace::feedback(
                label(
                    "部分贴窗未能恢复采集设置，请关闭并重新打开这些贴窗。",
                    "Could not reset capture visibility. Close and reopen the affected pins.",
                )
                .into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visibility_lasts_until_the_last_native_user_releases_it() {
        let first = Scope::acquire(false).unwrap();
        let still = Scope::acquire(false).unwrap();
        assert!(Scope::acquire(true).is_err());
        drop(first);
        assert!(Scope::acquire(true).is_err());
        drop(still);
        assert!(Scope::acquire(true).is_ok());
    }
}
