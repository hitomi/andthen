//! UI Automation providers can stall, especially on a closing browser tab.
//! Keep one bounded MTA worker and never pass COM objects to GPUI. Dedicated
//! copy deliberately does not read the selection.
use super::{Field, clipboard, pin_panel};
use andthen_core::Rect;
use std::{
    cell::RefCell,
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    time::{Duration, Instant},
};
use windows::Win32::{
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    },
    UI::Accessibility::{
        CUIAutomation8, IUIAutomation2, IUIAutomationTextPattern, UIA_TextPatternId,
    },
};
use windows_sys::Win32::{
    Foundation::RECT,
    System::{Com::SAFEARRAY, Ole::*},
};

pub(super) struct Selection {
    pub(super) text: String,
    pub(super) anchor: Option<Rect>,
}

struct Rectangles(*mut SAFEARRAY);
impl Drop for Rectangles {
    fn drop(&mut self) {
        // SAFETY: GetBoundingRectangles transfers its array to the client.
        unsafe {
            SafeArrayDestroy(self.0);
        }
    }
}
impl Rectangles {
    fn last(&self) -> Option<Rect> {
        let mut lo = 0;
        let mut hi = 0;
        let mut values = [0f64; 4];
        // SAFETY: UIA returns [x,y,width,height] tuples of doubles. Check
        // dimensionality, element size and bounds before copying the last row.
        unsafe {
            if SafeArrayGetDim(self.0) != 1
                || SafeArrayGetElemsize(self.0) != size_of::<f64>() as u32
                || SafeArrayGetLBound(self.0, 1, &mut lo) < 0
                || SafeArrayGetUBound(self.0, 1, &mut hi) < 0
                || hi.checked_sub(lo)? % 4 != 3
            {
                return None;
            }
            for (i, v) in values.iter_mut().enumerate() {
                let index = hi - 3 + i as i32;
                if SafeArrayGetElement(self.0, &index, std::ptr::from_mut(v).cast()) < 0
                    || !v.is_finite()
                    || v.abs() > 1e7
                {
                    return None;
                }
            }
        }
        let [x, y, width, height] = values;
        if width < 0. || height <= 0. {
            return None;
        }
        Some(pin_panel::bounds(RECT {
            left: x.floor() as i32,
            top: y.floor() as i32,
            right: (x + width).ceil() as i32,
            bottom: (y + height).ceil() as i32,
        }))
    }
}

struct Request {
    locate: bool,
    pid: u32,
    window: usize,
    deadline: Instant,
    reply: SyncSender<Option<Selection>>,
}
thread_local! {
    static PROBE: RefCell<Option<SyncSender<Request>>> = const {RefCell::new(None)};
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with successful initialization on this same thread.
        unsafe { CoUninitialize() }
    }
}
impl Request {
    fn current(&self) -> bool {
        self.deadline > Instant::now()
            && Field::read()
                .is_some_and(|field| field.pid == self.pid && field.top as usize == self.window)
    }
    fn selection(&self, automation: &IUIAutomation2) -> Option<Selection> {
        if !self.current() {
            return None;
        }
        // SAFETY: all interfaces are confined to their initializing MTA.
        // Validate the process and password role before consulting TextPattern.
        unsafe {
            let element = automation.GetFocusedElement().ok()?;
            if element.CurrentProcessId().ok()? as u32 != self.pid
                || element.CurrentIsPassword().ok()?.as_bool()
                || element.CurrentIsOffscreen().ok()?.as_bool()
            {
                return None;
            }
            let pattern: IUIAutomationTextPattern =
                element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let ranges = pattern.GetSelection().ok()?;
            if ranges.Length().ok()? != 1 || !self.current() {
                return None;
            }
            const MAX: i32 = 131072;
            let range = ranges.GetElement(0).ok()?;
            let text = range.GetText(MAX + 1).ok()?;
            if text.is_empty() || text.len() > MAX as usize || !self.current() {
                return None;
            }
            let anchor = if self.locate {
                range
                    .GetBoundingRectangles()
                    .ok()
                    .filter(|p| !p.is_null())
                    .and_then(|p| Rectangles(p.cast()).last())
            } else {
                None
            };
            Some(Selection {
                text: String::from_utf16(&text).ok()?,
                anchor,
            })
        }
    }
}
fn worker(rx: Receiver<Request>) {
    // SAFETY: fresh thread, no previous COM initialization.
    if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
        return;
    }
    let _scope = Apartment;
    // SAFETY: CLSID and interface belong to the system UIA client.
    let Ok(client) = (unsafe {
        CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
    }) else {
        return;
    };
    // SAFETY: mutating only the worker's private COM client settings.
    unsafe {
        let _ = client.SetConnectionTimeout(100);
        let _ = client.SetTransactionTimeout(100);
    }
    while let Ok(job) = rx.recv_timeout(Duration::from_secs(30)) {
        let _ = job.reply.try_send(job.selection(&client));
    }
}

pub(super) fn read(field: Field, locate: bool) -> Option<Selection> {
    if field.pid == std::process::id() || clipboard::password_field() {
        return None;
    }
    let (reply, rx) = sync_channel(1);
    let deadline = Instant::now() + Duration::from_millis(50);
    PROBE.with_borrow_mut(|slot| {
        let job = Request {
            locate,
            pid: field.pid,
            window: field.top as usize,
            reply,
            deadline,
        };
        if let Some(tx) = slot {
            match tx.try_send(job) {
                Ok(()) => return Some(()),
                Err(std::sync::mpsc::TrySendError::Full(_)) => return None,
                Err(std::sync::mpsc::TrySendError::Disconnected(job)) => return start(slot, job),
            }
        }
        start(slot, job)
    })?;
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()?
}
fn start(slot: &mut Option<SyncSender<Request>>, job: Request) -> Option<()> {
    let (tx, rx) = sync_channel(1);
    tx.try_send(job).ok()?;
    std::thread::Builder::new()
        .name("andthen-selection".into())
        .spawn(move || worker(rx))
        .ok()?;
    *slot = Some(tx);
    Some(())
}
