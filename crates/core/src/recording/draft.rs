//! Freeze the preview into one recording request. Display identity and the
//! current window owner come from the platform, never from a UI row index.
use super::{Issue, Selection, Target};
use crate::{Rect, graphics::desktop::andthen_capture_align};

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq)]
pub struct Options {
    pub system: bool,
    pub microphone: bool,
    pub pins: bool,
    pub cursor: bool,
}

#[repr(C)]
#[derive(Default, Clone, Copy, PartialEq)]
pub struct Plan {
    pub bounds: Rect,
    pub window: u32,
    pub owner: i32,
    pub options: Options,
    pub kind: u8,
    pub has_window: bool,
    pub has_owner: bool,
}

#[repr(C)]
pub struct Draft {
    pub display: Rect,
    pub scale: f64,
    pub region: Rect,
    pub window_frame: Rect,
    pub window: u32,
    pub captured_owner: i32,
    pub options: Options,
    pub kind: u8,
    pub matched_display: bool,
    pub has_region: bool,
    pub has_window: bool,
    pub has_owner: bool,
    pub pin: bool,
}

#[repr(C)]
pub struct Request {
    pub bounds: Rect,
    pub owner: i32,
    pub has_owner: bool,
    pub eligible: bool,
    pub inherit: bool,
}

#[repr(C)]
pub struct Resolution {
    pub plan: Plan,
    pub issue: u8,
}

impl Draft {
    pub fn bounds(&self) -> Option<Rect> {
        match self.kind {
            0 => Some(self.display),
            1 if self.has_window => Some(self.window_frame),
            2 if self.has_region => Some(self.region),
            _ => None,
        }
    }

    /// During a chooser drag, bounds are provisional. An inherited selection
    /// must match the captured and live owner, as well as the visible window.
    fn resolve(&self, request: Request) -> Result<Plan, u8> {
        let kind = if request.inherit {
            if self.has_window { 1 } else { 2 }
        } else {
            self.kind
        };
        let target = match kind {
            0 => Target::Display,
            1 => Target::Window,
            2 => Target::Region,
            _ => return Err(Issue::Target as u8),
        };
        let selection = Selection {
            target,
            display: self.display,
            bounds: request.bounds,
            scale: self.scale,
        };
        let window = target == Target::Window;
        selection
            .validate(self.matched_display, window && self.has_window)
            .map_err(|e| e as u8)?;
        if window {
            if self.pin {
                return Err(4);
            }
            if !request.eligible
                || self.window_frame != request.bounds
                || !request.has_owner
                || (request.inherit && !self.has_owner)
                || (self.has_owner && self.captured_owner != request.owner)
            {
                return Err(Issue::Target as u8);
            }
        }
        Ok(Plan {
            bounds: request.bounds,
            window: if window { self.window } else { 0 },
            owner: if window { request.owner } else { 0 },
            options: self.options,
            kind,
            has_window: window,
            has_owner: window,
        })
    }
}

pub fn andthen_recording_resolve(draft: Draft, request: Request) -> Resolution {
    match draft.resolve(request) {
        Ok(plan) => Resolution { plan, issue: 0 },
        Err(issue) => Resolution {
            plan: Plan::default(),
            issue,
        },
    }
}

/// Unlike live preview, a disk confirmation may not substitute its own region
/// for the one currently selected by the user.
pub fn matches(draft: Draft, plan: Plan) -> bool {
    let Some(bounds) = draft.bounds() else {
        return false;
    };
    let request = Request {
        bounds,
        owner: plan.owner,
        has_owner: plan.has_owner,
        eligible: true,
        inherit: false,
    };
    draft.resolve(request) == Ok(plan)
}

#[repr(C)]
pub struct Tasks {
    pub source: Rect,
    pub crop: bool,
    pub isolate: bool,
    pub compose: bool,
}

/// Both snapshots and video use the same source. Only an isolated window can
/// follow a moving target. Including pins binds the take to a fixed display crop.
pub fn andthen_recording_pipeline(display: Rect, scale: f64, plan: Plan) -> Tasks {
    let aligned = andthen_capture_align(display, scale, plan.bounds);
    let window = plan.kind == 1;
    let compose = window && plan.options.pins;
    Tasks {
        source: Rect::new(
            aligned.x - display.x,
            display.top() - aligned.top(),
            aligned.width,
            aligned.height,
        ),
        crop: compose || plan.kind == 2,
        isolate: window && !compose,
        compose,
    }
}
