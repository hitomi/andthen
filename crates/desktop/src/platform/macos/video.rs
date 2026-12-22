//! A single AVFoundation device contract. Library and pin planes both stay
//! attached under GPUI, and observe only their own currently verified item.
use super::{host, library::Text};
use crate::playback::unavailable;
use andthen_application::recording::media::playback::{
    Action, File, Head, Result, Sample, Transport,
};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSAutoresizingMaskOptions as Resize, NSView, NSWindowOrderingMode};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
};

#[repr(C)]
struct Output {
    decoder: *mut c_void,
    plane: *mut NSView,
}

#[repr(u8)]
#[derive(Clone, Copy)]
enum Command {
    Stop,
    Read,
    Play,
    Pause,
    Mute,
    Loop,
    Seek,
    SeekPlay,
}
type Notify = extern "C" fn(u64, u8, Facts);
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Port {
    create: extern "C" fn() -> Output,
    open: extern "C" fn(*mut c_void, Text, u64, bool, bool, Notify) -> bool,
    apply: extern "C" fn(*mut c_void, Command, f64) -> Facts,
    release: extern "C" fn(*mut c_void),
}

#[repr(C)]
struct Facts {
    seconds: f64,
    duration: f64,
    ready: bool,
    failed: bool,
    playing: bool,
    advancing: bool,
    muted: bool,
    looping: bool,
}
impl Facts {
    fn sample(&self) -> Sample {
        Sample {
            seconds: self.seconds,
            duration: self.duration,
            playing: self.playing,
            muted: self.muted,
            looping: self.looping,
            interrupted: self.failed,
        }
    }
}

thread_local! {
    // The library window reuses its GPUI NativeView across selection changes.
    static LIBRARY:OnceCell<Option<Rc<Decoder>>>=const{OnceCell::new()};
    static NEXT:Cell<u64>=const{Cell::new(0)};
    static LIVE:RefCell<HashMap<u64,Weak<Decoder>>>=RefCell::default();
}
pub(super) fn library() -> Option<Rc<Decoder>> {
    LIBRARY.with(|slot| {
        slot.get_or_init(|| Decoder::new(None, |_| super::schedule(super::library::Work::Playback)))
            .clone()
    })
}
pub(super) fn surface() -> Option<NonNull<c_void>> {
    let output = library()?;
    Some(NonNull::from(&*output.plane).cast())
}

pub(crate) struct Decoder {
    port: Port,
    raw: NonNull<c_void>,
    plane: Retained<NSView>,
    ticket: Cell<u64>,
    transport: Cell<Transport>,
    last: Cell<Sample>,
    changed: Box<dyn Fn(Sample)>,
}

extern "C" fn receive(ticket: u64, event: u8, facts: Facts) {
    let Some(device) = LIVE.with_borrow(|map| map.get(&ticket)?.upgrade()) else {
        return;
    };
    if device.ticket.get() != ticket {
        return;
    }
    if event == 2 || facts.failed {
        device.interrupt();
        return;
    }
    if !facts.ready {
        return;
    }
    let mut transport = device.transport.get();
    let Some((mut sample, adjustment)) =
        transport.update(facts.sample(), event == 1, facts.advancing)
    else {
        device.interrupt();
        return;
    };
    device.transport.set(transport);
    if let Some(seek) = adjustment.seek {
        device.apply(
            if adjustment.play {
                Command::SeekPlay
            } else {
                Command::Seek
            },
            seek,
        );
        sample.seconds = seek;
    } else if adjustment.play {
        device.apply(Command::Play, 0.);
    }
    sample.playing |= adjustment.play;
    if device.ticket.get() == ticket {
        device.publish(sample);
    }
}

impl Decoder {
    pub(crate) fn new(
        parent: Option<NonNull<c_void>>,
        changed: impl Fn(Sample) + 'static,
    ) -> Option<Rc<Self>> {
        MainThreadMarker::new()?;
        // Resolve only the NSView belonging to the initiating GPUI window.
        // A different key window must never receive this pin's video layer.
        let host_view = match parent {
            Some(parent) => {
                // SAFETY: the GPUI AppKit window handle lends this NSView for construction.
                let view = unsafe { parent.cast::<NSView>().as_ref() };
                Some(view.window()?.contentView()?)
            }
            None => None,
        };
        let port = host().media.video;
        let output = (port.create)();
        let raw = NonNull::new(output.decoder)?;
        // SAFETY: the retained AV device lends its NSView until release.
        // Keep one Rust retain so observers are removed before the view is detached.
        let Some(plane) = (unsafe { Retained::retain(output.plane) }) else {
            (port.release)(raw.as_ptr());
            return None;
        };
        let decoder = Rc::new(Self {
            port,
            raw,
            plane,
            ticket: Cell::new(0),
            transport: Cell::default(),
            last: Cell::default(),
            changed: Box::new(changed),
        });
        if let Some(parent) = host_view {
            let plane = &decoder.plane;
            plane.setHidden(true);
            plane.setFrame(parent.bounds());
            plane.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
            plane.setWantsLayer(true);
            let layer = plane.layer()?;
            layer.setCornerRadius(10.);
            layer.setMasksToBounds(true);
            parent.addSubview_positioned_relativeTo(plane, NSWindowOrderingMode::Below, None);
        }
        Some(decoder)
    }
    fn apply(&self, op: Command, value: f64) -> Facts {
        (self.port.apply)(self.raw.as_ptr(), op, value)
    }
    fn publish(&self, sample: Sample) {
        self.last.set(sample);
        (self.changed)(sample)
    }
    fn forget(&self) {
        let ticket = self.ticket.take();
        if ticket != 0 {
            let _ = LIVE.try_with(|map| map.borrow_mut().remove(&ticket));
        }
    }
    pub(crate) fn stop(&self) {
        self.forget();
        self.apply(Command::Stop, 0.);
        self.last.take();
    }
    fn interrupt(&self) {
        self.stop();
        self.publish(Sample {
            interrupted: true,
            ..Default::default()
        });
    }
    pub(crate) fn open(self: &Rc<Self>, file: File, head: Head, autoplay: bool) -> Result<()> {
        self.forget();
        self.last.take();
        let ticket = NEXT.get().wrapping_add(1).max(1);
        NEXT.set(ticket);
        self.ticket.set(ticket);
        LIVE.with_borrow_mut(|map| map.insert(ticket, Rc::downgrade(self)));
        self.transport.set(Transport::open(&head, autoplay));
        if !(self.port.open)(
            self.raw.as_ptr(),
            Text::borrow(file.path()),
            ticket,
            head.muted,
            head.looping,
            receive,
        ) {
            self.stop();
            return Err(unavailable());
        }
        Ok(())
    }
    pub(crate) fn frame_ready(&self) -> bool {
        use objc2::runtime::NSObjectProtocol;
        let Some(layer) = self.plane.layer() else {
            return false;
        };
        if !layer.isKindOfClass(objc2::class!(AVPlayerLayer)) {
            return false;
        }
        // SAFETY: DesktopVideoSurface owns this AVPlayerLayer. This main-thread
        // query distinguishes a decoded picture from AVPlayerItem readyToPlay.
        unsafe { objc2::msg_send![&*layer, isReadyForDisplay] }
    }
    // A pin's video is an AVPlayerLayer underneath GPUI. During a fold
    // the parent stays large, so its autoresizing mask alone is insufficient.
    pub(crate) fn layout_pin(&self, placement: Option<(andthen_core::Rect, f64)>) {
        use objc2_foundation::{NSPoint, NSRect, NSSize};
        let Some(parent) = self.plane.window().and_then(|window| window.contentView()) else {
            return;
        };
        let bounds = parent.bounds();
        let (frame, radius) = match placement {
            Some((r, radius)) => {
                let y = if parent.isFlipped() {
                    r.y
                } else {
                    bounds.size.height - r.y - r.height
                };
                (
                    NSRect::new(NSPoint::new(r.x, y), NSSize::new(r.width, r.height)),
                    radius,
                )
            }
            None => (bounds, 10.),
        };
        if self.plane.frame() != frame {
            self.plane.setFrame(frame);
        }
        if let Some(layer) = self.plane.layer()
            && layer.cornerRadius() != radius
        {
            layer.setCornerRadius(radius);
        }
    }

    pub(crate) fn present(&self, on: bool) {
        self.plane.setHidden(!on);
    }
    pub(super) fn snapshot(&self) -> Sample {
        self.last.get()
    }
    pub(super) fn sample(&self) -> Sample {
        if self.ticket.get() == 0 {
            return self.last.get();
        }
        self.checked(self.apply(Command::Read, 0.))
    }
    fn checked(&self, facts: Facts) -> Sample {
        let last = self.last.get();
        if last.duration <= 0. {
            return last;
        }
        if !facts.ready {
            return last;
        }
        Transport::default()
            .update(facts.sample(), false, false)
            .map_or(last, |p| p.0)
    }
    pub(crate) fn control(&self, action: Action) {
        if self.ticket.get() == 0 {
            return;
        }
        let mut transport = self.transport.get();
        transport.command(&action);
        self.transport.set(transport);
        let ticket = self.ticket.get();
        let (op, value) = match action {
            Action::Pause => (Command::Pause, 0.),
            Action::Resume { rewind: true } => (Command::SeekPlay, 0.),
            Action::Resume { rewind: false } => (Command::Play, 0.),
            Action::Mute(on) => (Command::Mute, f64::from(on)),
            Action::Loop(on) => (Command::Loop, f64::from(on)),
            Action::Seek(t) if t.is_finite() => (Command::Seek, t),
            _ => return,
        };
        let facts = self.apply(op, value);
        if self.ticket.get() == ticket {
            let mut sample = self.checked(facts);
            if matches!(op, Command::Seek | Command::SeekPlay) && sample.duration > 0. {
                sample.seconds = value.clamp(0., sample.duration);
            }
            self.publish(sample);
        }
    }
}
impl Drop for Decoder {
    fn drop(&mut self) {
        self.forget();
        (self.port.release)(self.raw.as_ptr());
        self.plane.removeFromSuperview();
    }
}
