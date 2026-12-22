//! Short-lived, synchronous loans of screen facts. The opaque copy given to
//! ScreenCaptureKit is private to its stream and callbacks, never the next take.
use super::*;
use andthen_application::recording::feed::{Failure, Feed, Observation, Phase, Surface};
use andthen_core::Rect;

impl Driver {
    pub(super) fn source(&self, plan: Plan) -> Option<Feed> {
        let control = self.control()?;
        self.panel
            .borrow()
            .as_ref()?
            .feed(plan, std::process::id() as i32, control)
            .ok()
    }
}

#[unsafe(no_mangle)]
extern "C" fn andthen_movie_feed_release(_source: Box<Feed>) {}

#[repr(C)]
#[derive(Default)]
struct Frame {
    bounds: Rect,
    width: u32,
    height: u32,
    issue: u8,
}
#[unsafe(no_mangle)]
extern "C" fn andthen_movie_inspect(
    source: &Feed,
    now: Observation,
    start: bool,
    prior: *const Rect,
) -> Frame {
    // The snapshot lends its previous frame only for a post-decode check.
    let prior = unsafe { prior.as_ref() }.copied();
    let phase = if start {
        Phase::Start
    } else if prior.is_some() {
        Phase::Delivered
    } else {
        Phase::Snapshot
    };
    match source.inspect(now, phase, prior) {
        Ok(bounds) => {
            let (width, height) = source.still(bounds);
            Frame {
                bounds,
                width,
                height,
                issue: 0,
            }
        }
        Err(e) => Frame {
            issue: e as u8,
            ..Default::default()
        },
    }
}

#[repr(C)]
struct Visible {
    windows: *const u32,
    count: usize,
}

#[repr(C)]
struct Layers {
    windows: *const Surface,
    count: usize,
    selected: *mut usize,
    visible: Visible,
    can_exclude: bool,
}

#[repr(C)]
#[derive(Default)]
struct Filter {
    count: usize,
    issue: u8,
    changed: bool,
}
#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_movie_filter(source: &mut Feed, layers: Layers) -> Filter {
    let mut apply = || {
        if layers.count > 0 && (layers.windows.is_null() || layers.selected.is_null()) {
            return Err(Failure::Privacy);
        }
        let windows = unsafe { bridge::borrow(layers.windows, layers.count) };
        let normals = unsafe { bridge::borrow(layers.visible.windows, layers.visible.count) };
        let pins = crate::pin::managed::window_ids(false);
        let Some(indices) = source.filter(windows, &pins, normals, layers.can_exclude)? else {
            return Ok(Filter::default());
        };
        let count = indices.len();
        if count > layers.count {
            return Err(Failure::Privacy);
        }
        if count > 0 {
            // SAFETY: Swift lends a separate, writable index buffer, with
            // one slot per surface. Each index occurs at most once.
            unsafe { std::ptr::copy_nonoverlapping(indices.as_ptr(), layers.selected, count) };
        }
        Ok(Filter {
            count,
            issue: 0,
            changed: true,
        })
    };
    apply().unwrap_or_else(|e| Filter {
        issue: e as u8,
        ..Default::default()
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn andthen_recorder_observe(
    lease: &Lease,
    source: &Feed,
    now: Observation,
    visible: Visible,
    poll: bool,
    seconds: f64,
) {
    let Some(d) = driver(lease) else { return };
    match source.inspect(now, Phase::Live, None) {
        Err(e) => {
            d.drive(Signal::TargetLost, e.message(crate::english()), 0);
        }
        Ok(bounds) => {
            if now.window != 0 {
                d.follow(bounds);
            }
            if poll {
                let normal = unsafe { bridge::borrow(visible.windows, visible.count) };
                let refresh = source.needs_refresh(&crate::pin::managed::window_ids(false), normal);
                d.advance(
                    Signal::Sample,
                    "",
                    0,
                    refresh.then_some(Driver::update_pins),
                    seconds,
                );
            }
        }
    }
}
