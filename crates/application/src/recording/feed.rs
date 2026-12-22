//! One confirmed source governs both the video encoder and its stills.
//! The platform enumerates windows and creates filters. It cannot substitute
//! the current owner of a recycled ID or promote a toolbar to a reference.
use super::panel::Screen;
use andthen_core::{
    Rect,
    graphics::desktop::andthen_capture_align,
    recording::{
        Issue, OwnWindow, Selection, Target,
        draft::{Plan, andthen_recording_pipeline},
        output_pixels,
    },
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Failure {
    Missing = 1,
    Area,
    Target,
    Moved,
    Microphone,
    Privacy,
}
impl From<Issue> for Failure {
    fn from(value: Issue) -> Self {
        match value {
            Issue::Area => Self::Area,
            Issue::Missing => Self::Missing,
            Issue::Target => Self::Target,
        }
    }
}
impl Failure {
    pub fn message(self, en: bool) -> &'static str {
        let text = |zh, english| if en { english } else { zh };
        match self {
            Self::Missing => text(
                "目标显示器已断开或显示参数已变化。",
                "The selected display was disconnected or its configuration changed.",
            ),
            Self::Area => text(
                "请在一块屏幕内选择至少 16 × 16 点的区域。",
                "Select an area at least 16 × 16 points on one display.",
            ),
            Self::Target => text(
                "窗口已关闭、最小化或无法访问。",
                "The selected window is closed, minimized, or unavailable.",
            ),
            Self::Moved => text(
                "窗口已移出原录制范围。",
                "The window moved outside the recording area.",
            ),
            Self::Microphone => text(
                "未获麦克风权限，已关闭麦克风，仍可使用系统声音或静音录制。",
                "Microphone access denied. You can still record system audio or mute the recording.",
            ),
            Self::Privacy => text(
                "无法确认录屏中应包含的窗口，请重新选择录制范围。",
                "The windows in this recording could not be verified. Select the area again.",
            ),
        }
    }
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Settings {
    pub source: Rect,
    pub width: u32,
    pub height: u32,
    pub window: u32,
    pub kind: u8,
    pub crop: bool,
    pub compose: bool,
    pub process_only: bool,
    pub cursor: bool,
    pub system: bool,
    pub mic: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Observation {
    pub bounds: Rect,
    pub window: u32,
    pub owner: i32,
    pub visible: bool,
    pub matches: bool,
    pub microphone: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Surface {
    pub id: u32,
    pub owner: i32,
    pub visible: bool,
    pub normal: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Start,
    Live,
    Snapshot,
    Delivered,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Layers {
    references: BTreeSet<u32>,
    windows: BTreeSet<u32>,
}
#[derive(Clone)]
pub struct Feed {
    screen: Screen,
    plan: Plan,
    own: i32,
    control: u32,
    hevc: bool,
    applied: Option<Layers>,
}
impl Feed {
    pub fn new(
        screen: Screen,
        plan: Plan,
        hevc: bool,
        own: i32,
        control: u32,
    ) -> Result<Self, Failure> {
        let feed = Self {
            screen,
            plan,
            hevc,
            own,
            control,
            applied: None,
        };
        feed.selection()?.validate(screen.valid, plan.has_window)?;
        if plan.has_window
            && (!plan.has_owner || plan.owner <= 0 || plan.window == 0 || plan.window == control)
        {
            return Err(Failure::Target);
        }
        Ok(feed)
    }

    fn selection(&self) -> Result<Selection, Failure> {
        Ok(Selection {
            target: match self.plan.kind {
                0 => Target::Display,
                1 => Target::Window,
                2 => Target::Region,
                _ => return Err(Failure::Target),
            },
            display: self.screen.frame,
            scale: self.screen.scale,
            bounds: self.plan.bounds,
        })
    }

    pub fn settings(&self) -> Settings {
        let p = self.plan;
        let scale = self.screen.scale;
        let route = andthen_recording_pipeline(self.screen.frame, scale, p);
        let (width, height) = output_pixels(
            route.source.width * scale,
            route.source.height * scale,
            self.hevc,
        );
        Settings {
            source: route.source,
            width,
            height,
            window: if p.has_window { p.window } else { 0 },
            kind: p.kind,
            crop: route.crop,
            compose: route.compose,
            process_only: route.isolate && p.owner == self.own,
            cursor: p.options.cursor,
            system: p.options.system,
            mic: p.options.microphone,
        }
    }

    /// Validate the same physical screen and window owner on both sides of a
    /// suspension. An isolated window can move during recording; a composed
    /// source is bound to its initial crop for the entire take.
    pub fn inspect(
        &self,
        now: Observation,
        phase: Phase,
        prior: Option<Rect>,
    ) -> Result<Rect, Failure> {
        let source = self.selection()?;
        let p = self.plan;
        source.validate(now.matches && self.screen.valid, p.has_window)?;
        if phase == Phase::Start && p.options.microphone && !now.microphone {
            return Err(Failure::Microphone);
        }
        if !p.has_window {
            return Ok(p.bounds);
        }
        if !now.visible || now.window != p.window || now.owner != p.owner {
            return Err(Failure::Target);
        }
        if !source.accepts_window(now.bounds, p.options.pins, phase == Phase::Start)
            || prior.is_some_and(|r| r.width != now.bounds.width || r.height != now.bounds.height)
        {
            return Err(Failure::Moved);
        }
        Ok(now.bounds)
    }

    /// Stills keep odd native edge pixels and never inherit the encoder cap.
    pub fn still(&self, bounds: Rect) -> (u32, u32) {
        let scale = self.screen.scale;
        let aligned = andthen_capture_align(self.screen.frame, scale, bounds);
        (
            (aligned.width * scale).round() as u32,
            (aligned.height * scale).round() as u32,
        )
    }

    fn normal(&self, visible: &[u32]) -> BTreeSet<u32> {
        if self.plan.has_window {
            return BTreeSet::new();
        }
        visible
            .iter()
            .copied()
            .filter(|id| *id != self.control && *id != 0)
            .collect()
    }

    pub fn needs_refresh(&self, pins: &[u32], visible: &[u32]) -> bool {
        self.applied.as_ref().is_none_or(|applied| {
            self.plan.options.pins && applied.references != pins.iter().copied().collect()
                || self.normal(visible) != applied.windows
        })
    }

    /// Return ordered platform indices, with the target first for composition.
    /// A missing pin is retried on the next poll; the filter must never include
    /// a foreign replacement at its former numeric ID.
    pub fn filter(
        &mut self,
        windows: &[Surface],
        pins: &[u32],
        visible: &[u32],
        can_exclude_own: bool,
    ) -> Result<Option<Vec<usize>>, Failure> {
        let p = self.plan;
        if !p.has_window && !can_exclude_own {
            return Err(Failure::Privacy);
        }
        let mut layers = Layers {
            references: Default::default(),
            windows: self.normal(visible),
        };
        let mut selected = vec![];
        let pinned: BTreeSet<u32> = pins.iter().copied().collect();
        if p.has_window {
            let mut target = windows
                .iter()
                .enumerate()
                .filter(|(_, w)| w.id == p.window && w.visible);
            let Some((i, w)) = target.next() else {
                return Err(Failure::Target);
            };
            if w.owner != p.owner || pinned.contains(&p.window) || target.next().is_some() {
                return Err(Failure::Target);
            }
            selected.push(i);
        }
        for (i, w) in windows.iter().enumerate() {
            if !w.visible || w.owner != self.own || w.id == 0 {
                continue;
            }
            let policy = OwnWindow {
                target_or_control: w.id == self.control || p.has_window && w.id == p.window,
                pinned: pinned.contains(&w.id),
                include_pins: p.options.pins,
                window_capture: p.has_window,
                normal_layer: w.normal,
            };
            if !policy.allowed() {
                continue;
            }
            if policy.pinned {
                layers.references.insert(w.id);
            }
            selected.push(i);
        }
        if self.applied.as_ref() == Some(&layers) {
            return Ok(None);
        }
        self.applied = Some(layers);
        Ok(Some(selected))
    }
}

#[cfg(test)]
mod tests;
