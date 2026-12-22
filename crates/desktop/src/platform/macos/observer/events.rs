//! AppKit event sources are scoped to a single input workspace. Blocks own
//! only its generation: a queued notification cannot enter a replacement.
//! Key monitors are separately leased to the authorized foreground process.
use super::super::hotkey;
use andthen_application::input::bubbles;
use andthen_core::{
    Rect,
    input::{CYCLE, andthen_input_selects_text, clipboard::control::Gesture},
};
use block2::RcBlock;
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApplication, NSApplicationDidChangeScreenParametersNotification, NSEvent,
    NSEventMask as Mask, NSEventType as Event, NSPopUpMenuWindowLevel, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    rc::Rc,
};

struct Monitor(Retained<AnyObject>);
impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: main-thread token removed exactly once from AppKit.
        unsafe { NSEvent::removeMonitor(&self.0) }
    }
}

struct Subscription(
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);
impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: this is the center that retained the notification token.
        unsafe { self.0.removeObserver((*self.1).as_ref()) }
    }
}

struct Events {
    id: u64,
    mode: Cell<i32>,
    queued: Cell<bool>,
    pointer: RefCell<Option<Monitor>>,
    keys: RefCell<Option<(i32, Monitor)>>,
    _local: Option<Monitor>,
    _activate: Subscription,
    _screens: Subscription,
}

thread_local! {
    static NEXT:Cell<u64>=const{Cell::new(0)};
    static ACTIVE: RefCell<Option<Rc<Events>>>=const{RefCell::new(None)};
}
fn active() -> Option<Rc<Events>> {
    ACTIVE.with_borrow(Clone::clone)
}
fn current(id: u64) -> Option<Rc<Events>> {
    active().filter(|s| s.id == id)
}
fn front() -> Option<i32> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
}

pub(super) fn install() {
    let id = NEXT.with(|slot| {
        let id = slot.get().wrapping_add(1);
        slot.set(id);
        id
    });
    let local = RcBlock::new(move |raw: NonNull<NSEvent>| {
        if let Some(s) = current(id) {
            // SAFETY: the local monitor borrows the original event until return.
            s.local(unsafe { raw.as_ref() });
        }
        raw.as_ptr()
    });
    let mask =
        Mask::LeftMouseDown | Mask::RightMouseDown | Mask::OtherMouseDown | Mask::FlagsChanged;
    // SAFETY: events are never modified or swallowed.
    let local =
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &local) }.map(Monitor);
    let activation = RcBlock::new(move |_: NonNull<NSNotification>| {
        if let Some(s) = current(id) {
            drop(s.keys.take());
            bubbles::activated(front().unwrap_or(0), std::process::id() as i32);
            if current(id).is_some() {
                s.configure(false);
            }
        }
    });
    let layout = RcBlock::new(move |_: NonNull<NSNotification>| {
        if current(id).is_some() {
            bubbles::layout_changed();
            super::super::freeze::layout_changed();
            super::super::recording::layout_changed();
        }
    });
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let screens = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();
    // SAFETY: framework notification names are constants. Delivery is on main,
    // and the blocks capture only an integer generation.
    let (activate, layout) = unsafe {
        (
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceDidActivateApplicationNotification),
                None,
                Some(&queue),
                &activation,
            ),
            screens.addObserverForName_object_queue_usingBlock(
                Some(NSApplicationDidChangeScreenParametersNotification),
                None,
                Some(&queue),
                &layout,
            ),
        )
    };
    ACTIVE.replace(Some(Rc::new(Events {
        id,
        mode: Cell::new(0),
        queued: Cell::new(false),
        pointer: RefCell::default(),
        keys: RefCell::default(),
        _local: local,
        _activate: Subscription(center, activate),
        _screens: Subscription(screens, layout),
    })));
}

pub(super) fn stop() {
    drop(ACTIVE.take());
}

pub(super) fn configure(mode: i32, queued: bool, reset: bool) {
    if let Some(s) = active() {
        s.mode.set(mode);
        s.queued.set(queued);
        s.configure(reset);
    }
}

pub(super) fn tick() {
    if let Some(s) = active() {
        let flags = if s.mode.get() == CYCLE {
            hotkey::modifiers(NSEvent::modifierFlags_class())
        } else {
            0
        };
        bubbles::pulse(s.mode.get(), s.queued.get(), flags);
    }
}
pub(super) fn changed() {
    if let Some(s) = active() {
        bubbles::changed(s.mode.get());
    }
}

impl Events {
    fn global(&self, mask: Mask, pid: Option<i32>) -> Option<Monitor> {
        let id = self.id;
        let block = RcBlock::new(move |raw: NonNull<NSEvent>| {
            if let Some(s) = current(id) {
                if let Some(pid) = pid
                    && (s.keys.borrow().as_ref().map(|k| k.0) != Some(pid) || front() != Some(pid))
                {
                    return;
                }
                // SAFETY: global monitors lend NSEvent only during this callback.
                s.global_event(unsafe { raw.as_ref() });
            }
        });
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block).map(Monitor)
    }

    fn configure(&self, reset: bool) {
        if reset {
            drop(self.keys.take());
            drop(self.pointer.take());
        }
        if self.pointer.borrow().is_none() {
            self.pointer.replace(self.global(
                Mask::LeftMouseDown | Mask::LeftMouseUp | Mask::RightMouseDown | Mask::ScrollWheel,
                None,
            ));
        }
        let pid = NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .and_then(|app| {
                let pid = app.processIdentifier();
                let name = app.bundleIdentifier().map(|s| s.to_string());
                bubbles::observe_keys(name.as_deref(), pid, self.mode.get()).then_some(pid)
            });
        if current(self.id).is_none() || self.keys.borrow().as_ref().map(|k| k.0) == pid {
            return;
        }
        drop(self.keys.take());
        if let Some(pid) = pid
            && front() == Some(pid)
            && let Some(keys) =
                self.global(Mask::KeyDown | Mask::KeyUp | Mask::FlagsChanged, Some(pid))
        {
            self.keys.replace(Some((pid, keys)));
        }
    }

    fn released(&self, e: &NSEvent) -> bool {
        if e.r#type() != Event::FlagsChanged {
            return false;
        }
        if self.mode.get() == CYCLE {
            bubbles::release_cycle(hotkey::modifiers(e.modifierFlags()));
        }
        true
    }
    fn local(&self, e: &NSEvent) {
        if self.released(e) {
            return;
        }
        if crate::quick::active::andthen_input_pointer(e.windowNumber() as i64) {
            return;
        }
        if e.r#type() != Event::OtherMouseDown
            && let Some(mtm) = MainThreadMarker::new()
            && !e
                .window(mtm)
                .is_some_and(|w| w.level() == NSPopUpMenuWindowLevel)
        {
            bubbles::shortcut("closeInput", None);
        }
    }

    fn global_event(&self, e: &NSEvent) {
        if self.released(e) {
            return;
        }
        let event = match e.r#type() {
            Event::LeftMouseDown => 1,
            Event::LeftMouseUp => 2,
            Event::RightMouseDown => 3,
            Event::ScrollWheel => 4,
            Event::KeyDown => 5,
            Event::KeyUp => 6,
            _ => return,
        };
        let mut gesture = Gesture {
            mode: self.mode.get(),
            event,
            ..Default::default()
        };
        let mut anchor = Rect::default();
        let modifiers = hotkey::modifiers(e.modifierFlags());
        match event {
            1 => {
                gesture.marked = MainThreadMarker::new()
                    .and_then(|mtm| NSApplication::sharedApplication(mtm).keyWindow())
                    .is_some_and(|w| hotkey::marked(&w))
            }
            2 => {
                let p = NSEvent::mouseLocation();
                anchor.x = p.x;
                anchor.y = p.y;
            }
            5 | 6 => {
                // AppKit raises an exception on keyCode/isARepeat for mouse events.
                gesture.key = e.keyCode();
                gesture.repeating = e.isARepeat();
                gesture.escape = gesture.key == 53;
                if event == 5 && gesture.escape && crate::quick::active::andthen_input_pointer(-1) {
                    return;
                }
                gesture.selects = andthen_input_selects_text(
                    hotkey::semantic(gesture.key.into()),
                    modifiers == 1 << 8,
                    modifiers & (1 << 9) != 0,
                );
            }
            _ => (),
        }
        bubbles::gesture(gesture, anchor, modifiers);
    }
}
