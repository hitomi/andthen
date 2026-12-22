//! A recognition window owns one immutable result. The native recognizer
//! delivers only redacted pixels and its raw UTF-8 observations. Never route
//! a menu selection by index without matching the result that produced it.
#[cfg(any(windows, test))]
pub mod composite;
pub mod observations;
pub mod search;
mod still;
use crate::{
    ai::presenter, content::Selection, delivery::Outcome, editor::menu::Projection, editor::pad,
    follow_up::Failure, input::output::Write, workspace::Application, workspace::DesktopWorkspace,
    workspace::tasks::Error,
};
use andthen_core::Rect;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
    sync::Arc,
};
pub use still::Still;

pub struct Code {
    selection: Selection,
    save: RefCell<Option<crate::notes::Save>>,
    pinning: Cell<bool>,
    pub text: Arc<str>,
    pub bounds: Option<Rect>,
    pub link: bool,
}
impl Code {
    fn new(text: &str, selection: Selection, bounds: Rect, link: bool) -> Self {
        let visible = (bounds.width > 0.
            && bounds.height > 0.
            && [bounds.x, bounds.y, bounds.right(), bounds.top()]
                .iter()
                .all(|v| v.is_finite()))
        .then(|| bounds.intersection(Rect::new(0., 0., 1., 1.)))
        .flatten();
        Self {
            selection,
            save: RefCell::default(),
            pinning: Cell::new(false),
            text: text.into(),
            bounds: visible,
            link,
        }
    }
    fn save_note(&self, owner: &Application) -> Delivery {
        // Keep the original observer while this observation is visible.
        // A second click after a failed publish must use its existing key.
        let previous = self.save.borrow().clone();
        match crate::notes::Save::submit(owner, previous.as_ref(), || Ok(self.selection.clone())) {
            Ok(save) => {
                if previous.is_some_and(|prior| prior.same_observer(&save)) {
                    return Delivery::Ignore;
                }
                self.save.replace(Some(save.clone()));
                Delivery::Saving(save)
            }
            Err(Error::Duplicate) => Delivery::Ignore,
            Err(_) => Delivery::Failed(Failure::Platform),
        }
    }
    fn fragment(&self, displayed: &str, range: Range<usize>) -> Option<Selection> {
        displayed.get(range.clone())?;
        let range = if self.text.as_ref() == displayed {
            range
        } else {
            // The read-only control shows U+2400 for a NUL. Keep the source
            // bytes even when an identical literal glyph occurs beside it.
            if displayed != self.text.replace('\0', "␀") {
                return None;
            }
            let offset = |end| {
                self.text
                    .chars()
                    .take(displayed[..end].chars().count())
                    .map(char::len_utf8)
                    .sum()
            };
            offset(range.start)..offset(range.end)
        };
        if range.is_empty() {
            return Some(self.selection.clone());
        }
        Some(
            self.selection
                .single()?
                .clone()
                .fragment(range)
                .ok()?
                .into(),
        )
    }
}

struct Follow {
    key: String,
    index: usize,
    selection: Selection,
}

#[derive(Default)]
pub struct Frame {
    pub id: String,
    pub qr: bool,
    pub busy: bool,
    pub copied: Cell<bool>,
    pub error: String,
    pub codes: Vec<Code>,
    pub width: f32,
    pub height: f32,
    pub menu: Projection,
    pub selected: Cell<usize>,
    follow_up: RefCell<Option<Follow>>,
}

#[derive(Default)]
struct Readout {
    owner: Weak<Application>,
    ticket: u64,
    attempt: u32,
    frame: Rc<Frame>,
    pending: Vec<Code>,
    automatic: bool,
    dismiss: Option<fn(u64)>,
}

thread_local! {
    static ACTIVE:RefCell<HashMap<u64,Readout>>=RefCell::default();
}
pub fn frame(token: u64) -> Option<Rc<Frame>> {
    ACTIVE.with_borrow(|items| Some(items.get(&token)?.frame.clone()))
}

impl Readout {
    fn next(&mut self, qr: bool) -> u64 {
        self.pending.clear();
        self.ticket = self.ticket.wrapping_add(1).max(1);
        self.frame = Rc::new(Frame {
            id: format!("{}r", self.ticket),
            qr,
            busy: true,
            ..Default::default()
        });
        self.ticket
    }
    fn retry(&mut self, id: &str) -> Option<(u64, u32)> {
        if self.frame.id != id || !self.frame.qr || self.frame.busy || !self.frame.codes.is_empty()
        {
            return None;
        }
        self.attempt = self.attempt.checked_add(1)?;
        Some((self.next(true), self.attempt))
    }
    fn add(&mut self, ticket: u64, text: &str, bounds: Rect, link: bool) {
        if self.frame.busy
            && self.ticket == ticket
            && !text.is_empty()
            && (self.frame.qr || self.pending.is_empty())
        {
            let Some(owner) = self.owner.upgrade() else {
                return;
            };
            let selection = owner
                .tasks
                .temporary(text, crate::content::Origin::Operation);
            self.pending
                .push(Code::new(text, selection, bounds, self.frame.qr && link))
        }
    }
    fn finish(
        &mut self,
        ticket: u64,
        width: u32,
        height: u32,
        copied: bool,
        message: &str,
    ) -> bool {
        if !self.frame.busy || self.ticket != ticket {
            return false;
        }
        self.frame = Rc::new(Frame {
            id: ticket.to_string(),
            qr: self.frame.qr,
            busy: false,
            codes: std::mem::take(&mut self.pending),
            menu: Projection::preview_for(1, None),
            width: width as f32,
            height: height as f32,
            copied: Cell::new(copied),
            error: message.to_owned(),
            selected: Cell::new(0),
            follow_up: RefCell::default(),
        });
        true
    }
}

impl Frame {
    pub fn select(&self, index: usize) -> bool {
        if index >= self.codes.len() || self.selected.replace(index) == index {
            return false;
        }
        self.follow_up.take();
        true
    }

    /// Pin the exact selection for both the visible buttons and their
    /// overflow menus. A changed or ambiguous range invalidates older clicks.
    pub fn follow_target(&self, displayed: &str, range: Option<Range<usize>>) -> Option<String> {
        let index = self.selected.get();
        let code = self.codes.get(index)?;
        let mut target = self.follow_up.borrow_mut();
        let Some(selection) = range.and_then(|r| code.fragment(displayed, r)) else {
            target.take();
            return None;
        };
        if let Some(previous) = target.as_ref()
            && previous.index == index
            && previous.selection.same_inputs(&selection)
        {
            return Some(previous.key.clone());
        }
        let key = uuid::Uuid::new_v4().to_string();
        *target = Some(Follow {
            key: key.clone(),
            index,
            selection,
        });
        Some(key)
    }
    pub fn copy_fragment(
        &self,
        index: usize,
        displayed: &str,
        range: Range<usize>,
    ) -> Option<Selection> {
        if index != self.selected.get() || range.is_empty() {
            return None;
        }
        self.codes.get(index)?.fragment(displayed, range)
    }
    fn selected_input(&self, key: &str) -> Option<Selection> {
        let target = self.follow_up.borrow();
        let input = target.as_ref()?;
        (input.key == key && input.index == self.selected.get()).then(|| input.selection.clone())
    }
    fn code(&self, id: &str) -> Option<&Code> {
        let (stamp, index) = id.split_once('/')?;
        let index = index.parse::<usize>().ok()?;
        if stamp != self.id || index != self.selected.get() {
            return None;
        }
        self.codes.get(index)
    }
    fn follow(
        &self,
        app: &Application,
        selection: Selection,
        run: bool,
        value: &str,
        anchor: Rect,
        english: bool,
    ) -> Result<(), Failure> {
        let mut arguments = None;
        let mut template = None;
        if run {
            if self.menu.lease != Projection::preview_for(1, None).lease {
                return Err(Failure::Stale);
            }
            let (script, choice) = self.menu.selected(value).ok_or(Failure::Stale)?;
            arguments = app
                .editor()
                .invocation(script, &choice)
                .ok_or(Failure::Stale)?
                .plan(script, english)?;
            if script {
                presenter::dismiss();
                let request = pad::Request {
                    script: Some(choice.id),
                    revision: Some(choice.revision),
                    arguments,
                    anchor: Some([anchor.x, anchor.y, anchor.width, anchor.height]),
                    ..Default::default()
                };
                return pad::open(request, selection)
                    .then_some(())
                    .ok_or(Failure::Platform);
            }
            template = Some(choice.id);
        }
        app.open_ai(
            selection,
            if self.qr { "二维码" } else { "OCR" },
            template,
            arguments,
            !run,
        )
        .then_some(())
        .ok_or(Failure::Platform)
    }
}

pub enum Delivery {
    Ignore,
    Retry(u64, u32),
    Height(usize),
    Select,
    Copy(Outcome),
    Open(Arc<str>),
    Saving(crate::notes::Save),
    Pinning(async_channel::Receiver<bool>),
    Dismiss,
    Manage,
    Failed(Failure),
}

pub fn perform(
    token: u64,
    op: &str,
    id: &str,
    value: &str,
    anchor: Rect,
    english: bool,
    write: impl FnOnce(&str) -> Write,
) -> Delivery {
    use Delivery::*;
    // Release the registry before a platform or presentation call. A new
    // popup may replace this one synchronously as the current command runs.
    let Some((frame, owner)) = ACTIVE.with_borrow(|all| {
        let slot = all.get(&token)?;
        Some((slot.frame.clone(), slot.owner.upgrade()?))
    }) else {
        return Ignore;
    };
    if !DesktopWorkspace::application().is_some_and(|app| Rc::ptr_eq(&app, &owner)) {
        return Ignore;
    }
    match op {
        "capture" => {
            let Some(code) = frame.codes.first() else {
                return Ignore;
            };
            if frame.qr || frame.id != id || frame.copied.get() {
                return Ignore;
            }
            // Claim before writing. Re-entry or a delayed observer cannot
            // duplicate this copy or turn a library preview into a write.
            if !ACTIVE.with_borrow_mut(|all| {
                all.get_mut(&token)
                    .is_some_and(|slot| std::mem::take(&mut slot.automatic))
            }) {
                return Ignore;
            }
            let done = owner.copy_readout(&code.selection, write).outcome();
            frame.copied.set(done == Outcome::Confirmed);
            return Copy(done);
        }
        "retry" => {
            return ACTIVE
                .with_borrow_mut(|all| all.get_mut(&token)?.retry(id))
                .map_or(Ignore, |(id, attempt)| Retry(id, attempt));
        }
        "height" if id == frame.id => {
            return value
                .parse()
                .ok()
                .filter(|n| (40..=480).contains(n))
                .map_or(Ignore, Height);
        }
        "select"
            if id == frame.id && value.parse::<usize>().is_ok_and(|i| i < frame.codes.len()) =>
        {
            return Select;
        }
        _ => (),
    }
    if matches!(op, "chooseAI" | "run" | "manage") {
        let Some(selection) = frame.selected_input(id) else {
            return Ignore;
        };
        if op == "manage" {
            return Manage;
        }
        return frame
            .follow(&owner, selection, op == "run", value, anchor, english)
            .map_or_else(Failed, |()| Dismiss);
    }
    let Some(code) = frame.code(id) else {
        return Ignore;
    };
    match op {
        "copy" => {
            let done = owner.copy_readout(&code.selection, write).outcome();
            if done == Outcome::Confirmed && !frame.qr {
                frame.copied.set(true);
            }
            Copy(done)
        }
        "open" if code.link => Open(code.text.clone()),
        "pin" => {
            if code.pinning.replace(true) {
                return Ignore;
            }
            let (sender, receipt) = async_channel::bounded(1);
            let pending = Rc::downgrade(&frame);
            let index = frame.selected.get();
            let accepted = crate::pins::registry::managed::pin_text_observed(
                code.text.clone(),
                None,
                Some(anchor),
                Box::new(move |mounted| {
                    if let Some(frame) = pending.upgrade() {
                        frame.codes[index].pinning.set(false);
                    }
                    let _ = sender.try_send(mounted);
                }),
            );
            if accepted {
                Pinning(receipt)
            } else {
                code.pinning.set(false);
                Failed(Failure::Platform)
            }
        }
        "note" => code.save_note(&owner),
        _ => Ignore,
    }
}

pub fn begin(token: u64, qr: bool, automatic: bool, dismiss: fn(u64)) -> u64 {
    let Some(app) = DesktopWorkspace::application() else {
        return 0;
    };
    ACTIVE.with_borrow_mut(|all| {
        let slot = all.entry(token).or_default();
        slot.owner = Rc::downgrade(&app);
        slot.attempt = 0;
        slot.automatic = automatic && !qr;
        slot.dismiss = Some(dismiss);
        slot.next(qr)
    })
}
pub fn finish_ocr(token: u64, ticket: u64, text: &str, error: &str) -> bool {
    ACTIVE.with_borrow_mut(|all| {
        all.get_mut(&token).is_some_and(|slot| {
            if slot.frame.qr {
                return false;
            }
            slot.add(ticket, text, Rect::default(), false);
            slot.finish(ticket, 0, 0, false, error)
        })
    })
}

pub fn finish_native(
    token: u64,
    ticket: u64,
    width: u32,
    height: u32,
    error: &str,
    en: bool,
) -> bool {
    ACTIVE.with_borrow_mut(|all| {
        let Some(slot) = all.get_mut(&token) else {
            return false;
        };
        if !slot.frame.busy || slot.ticket != ticket {
            return false;
        }
        if !slot.frame.qr {
            slot.pending.retain(|code| !code.text.trim().is_empty());
        }
        let message = if !slot.pending.is_empty() {
            ""
        } else if !error.is_empty() {
            error
        } else {
            match (slot.frame.qr, slot.automatic, en) {
                (true, _, true) => "No readable QR code found",
                (true, _, false) => "没有找到可读取的二维码",
                (false, true, true) => "No text recognized. Adjust the selection and try again.",
                (false, true, false) => "未识别到文字，可调整选区后重试。",
                (false, false, true) => "No text recognized",
                (false, false, false) => "没有识别到文字",
            }
        };
        slot.finish(ticket, width, height, false, message)
    })
}

pub(crate) fn dismiss_all() {
    // Invalidate first, then release UI resources. Native task cancellation
    // may synchronously dispatch another completion.
    for (token, entry) in ACTIVE.take() {
        if let Some(close) = entry.dismiss {
            close(token);
        }
    }
}

pub fn close(token: u64) {
    ACTIVE.with_borrow_mut(|all| all.remove(&token));
}
pub fn add(token: u64, ticket: u64, text: &str, bounds: Rect, link: bool) {
    ACTIVE.with_borrow_mut(|all| {
        if let Some(slot) = all.get_mut(&token) {
            slot.add(ticket, text, bounds, link);
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn workspace() -> (Root, DesktopWorkspace) {
        let root = Root(std::env::temp_dir().join(crate::library::new_record_id()));
        let db = andthen_storage::live::Live::open(&root.0, false, 1 << 28).unwrap();
        (root, DesktopWorkspace::isolated(db))
    }
    #[test]
    fn automatic_capture_claim_is_single_use_and_shutdown_revokes_native_readers() {
        let (_root, _desktop) = workspace();
        thread_local! {static CLOSED:Cell<u32>=const{Cell::new(0)};}
        let launched = begin(112, false, true, |key| {
            assert!(frame(key).is_none());
            CLOSED.set(CLOSED.get() + 1);
        });
        assert_ne!(launched, 0);
        ACTIVE.with_borrow_mut(|r| {
            r.get_mut(&112)
                .unwrap()
                .add(launched, "原文", Rect::default(), false)
        });
        assert!(finish_native(112, launched, 0, 0, "", false));
        let claim = || {
            perform(
                112,
                "capture",
                &launched.to_string(),
                "",
                Rect::default(),
                false,
                |s| {
                    assert_eq!(s, "原文");
                    Write::Published {
                        generation: 1,
                        application: None,
                    }
                },
            )
        };
        assert!(matches!(claim(), Delivery::Copy(Outcome::Confirmed)));
        assert!(matches!(claim(), Delivery::Ignore));
        dismiss_all();
        dismiss_all();
        assert_eq!(CLOSED.get(), 1);
        assert!(!finish_native(112, launched, 0, 0, "late", false));
        assert!(matches!(claim(), Delivery::Ignore));
    }

    #[test]
    fn readout_keeps_original_bytes_private_and_save_requires_one_authorized_intent() {
        use crate::workspace::jobs;
        let (root, _desktop) = workspace();
        let app = DesktopWorkspace::application().unwrap();
        let profile = app
            .preferences
            .get_or_init(|| Rc::new(crate::preferences::Profile::open(&root.0.join("settings"))));
        profile.remember(true);
        let db = app.store().unwrap();
        let jobs = jobs::bind();
        let initial = db.revision();
        let ticket = begin(121, false, true, |_| {});
        assert!(finish_ocr(121, ticket, "甲\0乙🌱", ""));
        let value = frame(121).unwrap();
        let fragment = value.copy_fragment(0, "甲␀乙🌱", 3..9).unwrap();
        assert_eq!(fragment.single().unwrap().text(), Some("\0乙"));
        assert!(value.copy_fragment(1, "甲␀乙🌱", 3..9).is_none());
        assert!(value.copy_fragment(0, "甲␀丙🌱", 3..9).is_none());
        let writes = Cell::new(0);
        let command = |action: &str| {
            let id = if action == "capture" {
                value.id.clone()
            } else {
                format!("{}/0", value.id)
            };
            perform(121, action, &id, "", Rect::default(), true, |s| {
                assert_eq!(s, "甲\0乙🌱");
                writes.set(writes.get() + 1);
                Write::Published {
                    generation: writes.get(),
                    application: Some("org.test.local".into()),
                }
            })
        };
        for action in ["capture", "copy"] {
            assert!(matches!(
                command(action),
                Delivery::Copy(Outcome::Confirmed)
            ));
        }
        assert_eq!(writes.get(), 2);
        app.clipboard(2).flush().unwrap();
        assert_eq!(db.revision(), initial);
        app.tasks.set_library_writable(false).unwrap();
        assert!(matches!(command("note"), Delivery::Failed(_)));
        assert!(frame(121).is_some());
        app.tasks.set_library_writable(true).unwrap();
        let Delivery::Saving(save) = command("note") else {
            panic!("note not admitted")
        };
        assert!(matches!(command("note"), Delivery::Ignore));
        jobs::drive(jobs.try_recv().unwrap()).unwrap();
        let result = jobs::runtime().unwrap().block_on(save.receipt()).unwrap();
        assert_eq!(result.version(), Some(1));
        assert!(matches!(command("note"), Delivery::Ignore));
        assert!(app.tasks.pending().is_empty());
        close(121);
        jobs::shutdown();
    }

    #[test]
    fn no_copy_on_empty_observation_or_missing_qr_payload() {
        let (_root, _desktop) = workspace();
        for qr in [false, true] {
            let ticket = begin(117, qr, true, |_| {});
            if !qr {
                ACTIVE.with_borrow_mut(|r| {
                    r.get_mut(&117)
                        .unwrap()
                        .add(ticket, "  \n", Rect::default(), false)
                });
            }
            assert!(finish_native(117, ticket, 0, 0, "", true));
            let output = frame(117).unwrap();
            assert!(output.codes.is_empty());
            assert!(!output.error.is_empty());
            assert!(matches!(
                perform(
                    117,
                    "capture",
                    &ticket.to_string(),
                    "",
                    Rect::default(),
                    true,
                    |_| unreachable!()
                ),
                Delivery::Ignore
            ));
            close(117);
        }
    }

    #[test]
    fn old_retry_and_menu_rows_cannot_target_new_observations() {
        let (_root, _desktop) = workspace();
        let mut table = Readout {
            owner: Rc::downgrade(&DesktopWorkspace::application().unwrap()),
            ..Default::default()
        };
        let busy = table.next(true);
        assert!(table.retry("1r").is_none());
        assert!(table.finish(busy, 0, 0, false, "retry"));
        let (ticket, attempt) = table.retry("1").unwrap();
        assert_eq!(attempt, 1);
        table.add(busy, "old", Rect::default(), false);
        assert!(!table.finish(busy, 0, 0, false, ""));
        let raw = "圖\0e\u{301}";
        table.add(ticket, raw, Rect::new(-0.25, 0., 0.5, 0.5), false);
        table.add(ticket, "two", Rect::new(0., 0., f64::NAN, 0.5), false);
        assert!(table.finish(ticket, 800, 600, false, ""));
        assert!(table.retry("2").is_none());
        let frame = table.frame;
        assert!(frame.code("1/0").is_none());
        let first = frame.code("2/0").unwrap();
        assert_eq!(first.text.as_ref(), raw);
        assert_eq!(first.bounds, Some(Rect::new(0., 0., 0.25, 0.5)));
        let shown = "圖␀e\u{301}";
        let key = frame.follow_target(shown, Some(3..7)).unwrap();
        let selection = frame.selected_input(&key).unwrap();
        assert_eq!(selection.single().unwrap().text(), Some("\0e"));
        assert_eq!(selection.single().unwrap().range(), Some(3..5));
        assert!(frame.follow_target(shown, Some(3..4)).is_none());
        assert!(frame.selected_input(&key).is_none());
        let key = frame.follow_target(shown, Some(0..0)).unwrap();
        assert_eq!(
            frame.selected_input(&key).unwrap().single().unwrap().text(),
            Some(raw)
        );
        assert!(frame.select(1));
        assert!(frame.selected_input(&key).is_none());
        assert!(frame.code("2/0").is_none());
        assert_eq!(frame.code("2/1").unwrap().bounds, None);
    }
}
