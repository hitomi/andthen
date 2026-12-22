//! One immutable frozen desktop, one mutable selection, one live transport.
//! Shortcut and GPUI actions read this same state before every operation.
use super::{Options, Plan, control::Display, controls::*, draft::*};
use andthen_core::{
    Point, Rect,
    graphics::selection::{initial_display, visible_windows},
    recording::{draft::*, output_pixels},
};

/// One typed path for keyboard, pointer and button input on every platform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Intent {
    Toggle,
    Snapshot,
    Close,
    Cancel,
    Choose,
    Abort,
    Region { display: usize, bounds: Rect },
    Window { display: usize, id: Option<u32> },
    Mode(Mode),
    Display(usize),
    System,
    Cursor,
    Pins,
    Mic,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Display,
    Window,
    Region,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Hidden,
    Chooser,
    Setup,
    Live,
    Outline {
        live: bool,
    },
}

pub struct Target {
    pub id: u32,
    pub name: String,
    pub frame: Rect,
    pub eligible: bool,
}

#[derive(Default)]
pub struct Snapshot {
    pub surface: Surface,
    pub mode: Mode,
    pub size: String,
    pub folder: String,
    pub status: String,
    pub selected: Option<u32>,
    pub system: bool,
    pub mic: bool,
    pub cursor: bool,
    pub pins: bool,
    pub denied: bool,
    pub checking: bool,
    pub requesting: bool,
    pub saving: bool,
    pub can_toggle: bool,
    pub can_snapshot: bool,
    pub capturing: bool,
    pub saved: bool,
    pub error: String,
    pub displays: Vec<String>,
    pub display: usize,
    pub frame: Rect,
    pub selection: Option<Rect>,
    pub windows: Vec<Target>,
    pub pins_available: bool,
    pub preview_key: Option<(usize, bool)>,
    pub new_frame: bool,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct Screen {
    pub frame: Rect,
    pub scale: f64,
    pub width: u32,
    pub height: u32,
    pub valid: bool,
}
pub struct Window {
    pub id: u32,
    pub frame: Rect,
    pub captured: Option<i32>,
    pub owner: i32,
    pub name: String,
}
pub struct Scene {
    pub screens: Vec<Screen>,
    /// Frontmost first. The platform excludes pins and vanished owners.
    pub windows: Vec<Window>,
    pub cursor: Point,
    pub inherit: Option<(Rect, Option<(u32, i32)>)>,
    pub pins_available: bool,
    pub hevc: bool,
}
pub enum Effect {
    None,
    Cancel(bool),
    Stop,
    Check(u64),
    RequestMic,
    Settings,
    Snapshot(Plan),
}
pub struct Panel {
    scene: Scene,
    display: usize,
    visible: Vec<usize>,
    region: Option<Rect>,
    target: Option<usize>,
    options: Options,
    mode: Mode,
    inline: bool,
    mic: Microphone,
    toolbar: Toolbar,
    confirmation: Confirmation,
    checking: Option<u64>,
    live: bool,
    writer: bool,
}
impl Panel {
    pub fn new(scene: Scene) -> Result<Self, u8> {
        if scene.screens.is_empty() {
            return Err(1);
        }
        let frames: Vec<_> = scene.screens.iter().map(|s| s.frame).collect();
        let display = match scene.inherit {
            Some((bounds, _)) => frames.iter().position(|f| f.encloses(bounds)).ok_or(2u8)?,
            None => initial_display(scene.cursor, &frames),
        };
        let inline = scene.inherit.is_some();
        let mut panel = Self {
            scene,
            display,
            visible: vec![],
            region: None,
            target: None,
            options: Options {
                pins: true,
                cursor: true,
                ..Default::default()
            },
            mode: Mode::Display,
            inline,
            mic: Microphone::default(),
            toolbar: Toolbar {
                active: true,
                ..Default::default()
            },
            confirmation: Default::default(),
            checking: None,
            live: false,
            writer: false,
        };
        panel.update_choices();
        if let Some((bounds, window)) = panel.scene.inherit {
            if let Some((id, pid)) = window {
                panel.target = Some(
                    panel
                        .scene
                        .windows
                        .iter()
                        .position(|w| w.id == id && w.frame == bounds && w.captured == Some(pid))
                        .ok_or(3u8)?,
                );
                panel.mode = Mode::Window;
            } else {
                panel.region = Some(bounds);
                panel.mode = Mode::Region
            }
            let result = panel.resolve(bounds, true);
            if result.issue != 0 {
                return Err(result.issue);
            }
        }
        Ok(panel)
    }
    pub fn display(&self) -> usize {
        self.display
    }
    pub fn bitmap(&self) -> Option<(usize, bool)> {
        (!self.live && !self.inline).then_some((self.display, self.options.pins))
    }
    pub fn feed(
        &self,
        plan: Plan,
        own: i32,
        control: u32,
    ) -> Result<super::feed::Feed, super::feed::Failure> {
        super::feed::Feed::new(self.screen(), plan, self.scene.hevc, own, control)
    }
    pub fn screen(&self) -> Screen {
        self.scene.screens[self.display]
    }
    fn update_choices(&mut self) {
        let frames: Vec<_> = self.scene.windows.iter().map(|w| w.frame).collect();
        self.visible = visible_windows(self.screen().frame, &frames)
    }
    fn intent(&self) -> Draft {
        let window = self.target.map(|i| &self.scene.windows[i]);
        let screen = self.screen();
        Draft {
            display: screen.frame,
            scale: screen.scale,
            region: self.region.unwrap_or_default(),
            window_frame: window.map(|w| w.frame).unwrap_or_default(),
            window: window.map_or(0, |w| w.id),
            captured_owner: window.and_then(|w| w.captured).unwrap_or_default(),
            options: self.options,
            kind: self.mode as u8,
            matched_display: screen.valid,
            has_region: self.region.is_some(),
            has_window: window.is_some(),
            has_owner: window.and_then(|w| w.captured).is_some(),
            pin: false,
        }
    }
    fn resolve(&self, bounds: Rect, inherit: bool) -> Resolution {
        let owner = self.target.map(|i| self.scene.windows[i].owner);
        andthen_recording_resolve(
            self.intent(),
            Request {
                bounds,
                owner: owner.unwrap_or_default(),
                has_owner: owner.is_some(),
                eligible: self.target.is_some_and(|i| self.visible.contains(&i)),
                inherit,
            },
        )
    }
    pub fn plan(&self) -> Option<Plan> {
        let result = self.resolve(self.intent().bounds()?, false);
        (result.issue == 0).then_some(result.plan)
    }
    fn gate(&self, display: Display, plan: Option<Plan>) -> Actions {
        andthen_recording_actions(
            self.toolbar,
            Gate {
                recording: self.live,
                saving: display.saving() || display == Display::Idle,
                checking: self.checking.is_some(),
                requesting: self.mic.waiting,
                ready: if self.live {
                    self.writer
                } else {
                    plan.is_some()
                },
            },
        )
    }
    fn bar(&mut self, event: Command) -> u16 {
        andthen_recording_command(&mut self.toolbar, event as u8)
    }
    pub fn writer_ready(&mut self) {
        self.writer = true
    }
    pub fn snapshot_done(&mut self, saved: bool) -> u16 {
        self.bar(if saved {
            Command::Saved
        } else {
            Command::Failed
        })
    }
    pub fn hide_feedback(&mut self) {
        self.bar(Command::Dismiss);
    }
    pub fn microphone(&mut self, status: u8) -> Effect {
        if self.live {
            return Effect::None;
        }
        let effect = andthen_recording_mic(&mut self.mic, status, self.checking.is_some());
        self.options.microphone = self.mic.enabled;
        match effect {
            super::draft::Effect::CancelCheck => {
                self.checking = None;
                andthen_recording_cancel_check(&mut self.confirmation)
            }
            super::draft::Effect::Request => return Effect::RequestMic,
            super::draft::Effect::OpenSettings => return Effect::Settings,
            _ => {}
        }
        Effect::None
    }
    pub fn confirm(&mut self, ticket: u64, valid: bool) -> Option<Plan> {
        if self.checking != Some(ticket) {
            return None;
        }
        self.checking = None;
        let draft = self.intent();
        if !andthen_recording_confirm(&mut self.confirmation, ticket, draft) || !valid {
            return None;
        }
        let plan = self.plan()?;
        self.live = true;
        self.toolbar = Toolbar {
            active: true,
            ..Default::default()
        };
        Some(plan)
    }
    pub fn command(&mut self, display: Display, op: Intent) -> Effect {
        let plan = self.plan();
        let gate = self.gate(display, plan);
        if op == Intent::Snapshot
            && gate.snapshot
            && let Some(plan) = plan
        {
            self.bar(Command::Capture);
            return Effect::Snapshot(plan);
        }
        if op == Intent::Toggle && gate.toggle {
            if self.live {
                return Effect::Stop;
            }
            if let Some(plan) = plan {
                let draft = self.intent();
                let ticket = andthen_recording_prepare(&mut self.confirmation, draft, plan);
                if ticket != 0 {
                    self.checking = Some(ticket);
                    return Effect::Check(ticket);
                }
            }
        }
        if self.live || display != Display::Preview {
            return Effect::None;
        }
        if matches!(op, Intent::Close | Intent::Cancel) {
            return Effect::Cancel(op == Intent::Close);
        }
        if self.checking.is_some() {
            return Effect::None;
        }
        match op {
            Intent::Choose if !self.inline => {
                self.bar(Command::Choose);
            }
            Intent::Abort => {
                self.bar(Command::Return);
            }
            Intent::Region { display, bounds } if !self.inline && display == self.display => {
                self.bar(Command::Return);
                if self.mode == Mode::Region
                    && bounds.width >= 0.
                    && bounds.height >= 0.
                    && [bounds.x, bounds.y, bounds.width, bounds.height]
                        .into_iter()
                        .all(f64::is_finite)
                {
                    self.region = Some(bounds);
                }
            }
            Intent::Window { display, id } if !self.inline && display == self.display => {
                self.bar(Command::Return);
                if self.mode == Mode::Window {
                    self.target = self.scene.windows.iter().position(|w| {
                        Some(w.id) == id && w.frame.intersection(self.screen().frame).is_some()
                    });
                }
            }
            _ if self.toolbar.choosing => {}
            Intent::Mode(mode) if !self.inline => self.mode = mode,
            Intent::Display(next)
                if !self.inline && next != self.display && next < self.scene.screens.len() =>
            {
                self.display = next;
                self.target = None;
                self.region = None;
                self.update_choices()
            }
            Intent::System => self.options.system ^= true,
            Intent::Cursor => self.options.cursor ^= true,
            Intent::Pins => self.options.pins ^= true,
            Intent::Mic => return self.microphone(3),
            _ => {}
        }
        Effect::None
    }
    pub fn denied(&self) -> bool {
        self.mic.denied && self.inline
    }
    pub fn snapshot(&self, display: Display, en: bool) -> Snapshot {
        let plan = self.plan();
        let gate = self.gate(display, plan);
        let mut data = Snapshot {
            surface: if self.live {
                Surface::Live
            } else if self.inline {
                Surface::Setup
            } else {
                Surface::Chooser
            },
            can_toggle: gate.toggle,
            can_snapshot: gate.snapshot,
            capturing: self.toolbar.capturing,
            saved: self.toolbar.saved,
            ..Default::default()
        };
        if self.live {
            data.status = display.title(en);
            data.saving = display.saving();
            return data;
        }
        let screen = self.screen();
        data.mode = self.mode;
        if let Some(plan) = plan {
            let source = andthen_recording_pipeline(screen.frame, screen.scale, plan).source;
            let (width, height) = output_pixels(
                source.width * screen.scale,
                source.height * screen.scale,
                self.scene.hevc,
            );
            data.size = format!("{width} × {height}")
        }
        data.system = self.options.system;
        data.cursor = self.options.cursor;
        data.pins = self.options.pins;
        data.mic = self.options.microphone;
        data.denied = self.mic.denied;
        data.requesting = self.mic.waiting;
        data.checking = self.checking.is_some();
        if self.inline {
            return data;
        }
        data.displays = self
            .scene
            .screens
            .iter()
            .map(|s| format!("{} × {}", s.width, s.height))
            .collect();
        data.display = self.display;
        data.frame = screen.frame;
        data.selection = self.intent().bounds();
        if self.mode == Mode::Window {
            data.selected = self.target.map(|i| self.scene.windows[i].id);
            data.windows = self
                .scene
                .windows
                .iter()
                .enumerate()
                .filter(|(_, w)| w.frame.intersection(screen.frame).is_some())
                .map(|(i, w)| Target {
                    id: w.id,
                    frame: w.frame,
                    name: w.name.clone(),
                    eligible: self.visible.contains(&i),
                })
                .collect();
        }
        data.pins_available = self.scene.pins_available;
        data.preview_key = self.bitmap();
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{Action, Event, control::Recorder, run::Signal};
    use Display::Preview;

    fn desktop() -> Scene {
        Scene {
            screens: vec![
                Screen {
                    frame: Rect::new(0., 0., 1440., 900.),
                    scale: 2.,
                    width: 2880,
                    height: 1800,
                    valid: true,
                },
                Screen {
                    frame: Rect::new(-800., -300., 800., 1400.),
                    scale: 1.,
                    width: 800,
                    height: 1400,
                    valid: true,
                },
            ],
            cursor: Point::new(-240., 20.),
            inherit: None,
            pins_available: true,
            hevc: true,
            windows: vec![Window {
                id: 9,
                frame: Rect::new(-500., -20., 240., 400.),
                captured: Some(40),
                owner: 40,
                name: "A".into(),
            }],
        }
    }
    fn check(panel: &mut Panel) -> u64 {
        let Effect::Check(id) = panel.command(Preview, Intent::Toggle) else {
            panic!("expected directory probe")
        };
        id
    }

    #[test]
    fn drag_blocks_shortcuts_and_previous_screen_cannot_receive_a_late_selection() {
        let mut panel = Panel::new(desktop()).unwrap();
        assert_eq!(panel.display(), 1);
        panel.command(Preview, Intent::Mode(Mode::Region));
        panel.command(Preview, Intent::Choose);
        assert!(matches!(
            panel.command(Preview, Intent::Toggle),
            Effect::None
        ));
        panel.command(
            Preview,
            Intent::Region {
                display: 1,
                bounds: Rect::new(-740., -200., 180., 260.),
            },
        );
        assert_eq!(panel.snapshot(Preview, false).size, "180 × 260");
        panel.command(Preview, Intent::Display(0));
        panel.command(
            Preview,
            Intent::Region {
                display: 1,
                bounds: Rect::new(15., 30., 80., 120.),
            },
        );
        assert!(panel.plan().is_none());
        panel.command(
            Preview,
            Intent::Region {
                display: 0,
                bounds: Rect::new(15., 30., 80., 120.),
            },
        );
        assert_eq!(panel.snapshot(Preview, true).size, "160 × 240");
    }
    #[test]
    fn stale_window_reply_cannot_end_a_new_drag_or_select_a_sibling_display() {
        let mut panel = Panel::new(desktop()).unwrap();
        panel.command(Preview, Intent::Mode(Mode::Window));
        panel.command(
            Preview,
            Intent::Window {
                display: 1,
                id: Some(9),
            },
        );
        let view = panel.snapshot(Preview, false);
        assert_eq!(view.selected, Some(9));
        assert_eq!(view.selection, Some(view.windows[0].frame));
        panel.command(Preview, Intent::Display(0));
        panel.command(Preview, Intent::Mode(Mode::Display));
        panel.command(Preview, Intent::Choose);
        panel.command(
            Preview,
            Intent::Window {
                display: 1,
                id: Some(9),
            },
        );
        assert!(!panel.snapshot(Preview, false).can_toggle);
        panel.command(Preview, Intent::Abort);
        assert!(panel.snapshot(Preview, false).can_toggle);
    }

    #[test]
    fn revoked_audio_permission_invalidates_the_exact_pending_writer() {
        let mut panel = Panel::new(desktop()).unwrap();
        assert!(matches!(
            panel.command(Preview, Intent::Mic),
            Effect::RequestMic
        ));
        assert!(!panel.snapshot(Preview, false).can_toggle);
        panel.microphone(6);
        panel.command(Preview, Intent::System);
        let pending = check(&mut panel);
        panel.microphone(2);
        let newer = check(&mut panel);
        assert!(panel.confirm(pending, true).is_none());
        let plan = panel.confirm(newer, true).unwrap();
        assert!(!plan.options.microphone && plan.options.system);
        assert!(!panel.snapshot(Display::Preparing, true).can_snapshot);
        panel.writer_ready();
        assert!(matches!(
            panel.command(Display::Preparing, Intent::Snapshot),
            Effect::Snapshot(_)
        ));
        assert!(matches!(
            panel.command(Display::Preparing, Intent::Toggle),
            Effect::Stop
        ));
        assert!(matches!(
            panel.command(Display::Saving, Intent::Snapshot),
            Effect::None
        ));
    }

    #[test]
    fn inherited_window_fails_closed_after_replacement_and_cannot_change_its_target() {
        let mut scene = desktop();
        scene.inherit = Some((scene.windows[0].frame, Some((9, 40))));
        scene.windows[0].owner = 50;
        assert!(matches!(Panel::new(scene), Err(3)));
        let mut scene = desktop();
        scene.inherit = Some((scene.windows[0].frame, Some((9, 40))));
        let mut panel = Panel::new(scene).unwrap();
        panel.command(Preview, Intent::Display(0));
        panel.command(Preview, Intent::Mode(Mode::Display));
        panel.command(Preview, Intent::Cursor);
        panel.command(Preview, Intent::Pins);
        assert_eq!(panel.display(), 1);
        assert!(panel.bitmap().is_none());
        let Effect::Snapshot(still) = panel.command(Preview, Intent::Snapshot) else {
            panic!()
        };
        assert!(still.has_window && !still.options.cursor && !still.options.pins);
        let pending = check(&mut panel);
        assert!(panel.confirm(pending, true) == Some(still));
        assert_eq!(panel.snapshot_done(true), 0);
    }
    #[test]
    fn shortcuts_start_with_ready_controls_and_drop_before_save() {
        let recorder = Recorder::default();
        let lease = recorder.acquire(true).unwrap();
        assert!(!recorder.shortcut_scope());
        assert_eq!(lease.event(Event::PreviewReady), Action::Present);
        assert!(recorder.shortcut_scope());
        lease.begin(Plan::default());
        let run = |signal| lease.run(signal, Default::default(), "", "", 0, false);
        for s in [
            Signal::Launch,
            Signal::Directory,
            Signal::Controls,
            Signal::Constructed,
            Signal::Started,
        ] {
            run(s);
            assert!(recorder.shortcut_scope());
        }
        run(Signal::Stop);
        assert!(!recorder.shortcut_scope());
    }
}
