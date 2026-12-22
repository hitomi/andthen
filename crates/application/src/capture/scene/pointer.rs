//! The scene, rather than any individual display window, owns the gesture.
//! Canvas hit testing can re-enter the controller, so replies must match the
//! original gesture. Window hits and owner metadata never leave the scene.
use super::{Phase, Scene};
use andthen_core::{
    Point, Rect,
    graphics::selection::{
        CaptureDrag, DRAW, MOVE, Release, andthen_capture_begin, andthen_capture_drag,
        andthen_capture_release,
    },
};

pub const DOWN: u8 = 0;
pub const HIT: u8 = 1;
pub const MOVE_TO: u8 = 2;
pub const UP: u8 = 3;

#[derive(Default, Clone, Copy)]
pub(super) enum Gesture {
    #[default]
    Idle,
    Hit {
        plan: CaptureDrag,
        editor: bool,
        clicks: usize,
    },
    Crop {
        plan: CaptureDrag,
        snap: Rect,
        preview: Option<Rect>,
    },
    Mark,
}

impl Gesture {
    pub(super) fn dragging(&self) -> bool {
        matches!(self, Self::Mark | Self::Crop { .. })
    }
    fn crop(plan: CaptureDrag, snap: Rect) -> Self {
        Self::Crop {
            plan,
            snap,
            preview: None,
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Input {
    pub point: Point,
    pub clicks: usize,
    pub serial: u64,
    pub phase: u8,
    pub editor: bool,
    pub drawing: bool,
    pub option: bool,
    pub editing_text: bool,
    pub consumed: bool,
    pub dragging_mark: bool,
}
#[repr(u8)]
#[derive(Default, Debug, PartialEq, Eq)]
pub enum Action {
    #[default]
    Ignore,
    Sample,
    FinishText,
    AskCanvas,
    Highlight,
    Confirm,
    Draw,
    EndDraw,
    Update,
    Reset,
    Region,
    Snap,
    Live,
}
#[repr(C)]
#[derive(Default)]
pub struct Output {
    pub frame: Rect,
    pub serial: u64,
    pub action: Action,
    pub stop_reading: bool,
    pub freeze: bool,
    pub hide_bar: bool,
}

impl Scene {
    pub fn pointer(&mut self, r: Input) -> Output {
        use Action::*;
        use Gesture::*;
        let mut out = Output::default();
        if self.suspended || self.phase != Phase::Ready {
            return out;
        }
        let same = r.serial == self.serial;
        out.action = match (r.phase, self.pointer) {
            (DOWN, Idle) if self.picking() => Sample,
            (DOWN, Idle) if r.editing_text => FinishText,
            (DOWN, Idle) => {
                self.serial = self.serial.wrapping_add(1).max(1);
                out.serial = self.serial;
                out.stop_reading = true;
                let plan = andthen_capture_begin(
                    self.selection,
                    r.point,
                    r.editor,
                    r.drawing || r.clicks >= 2,
                    self.aim.live,
                );
                match plan.mode {
                    0 => Ignore,
                    MOVE => {
                        self.pointer = Hit {
                            plan,
                            editor: r.editor,
                            clicks: r.clicks,
                        };
                        AskCanvas
                    }
                    DRAW => {
                        let snap = self.point_at(r.point, r.option);
                        self.pointer = Gesture::crop(plan, snap);
                        Highlight
                    }
                    _ => {
                        self.pointer = Gesture::crop(plan, Rect::default());
                        Ignore
                    }
                }
            }
            (
                HIT,
                Hit {
                    plan,
                    editor,
                    clicks,
                },
            ) if same => {
                self.pointer = Idle;
                if r.consumed {
                    if r.dragging_mark {
                        self.pointer = Mark;
                    }
                    Ignore
                } else if clicks == 2 {
                    Confirm
                } else {
                    if !editor {
                        self.pointer = Gesture::crop(plan, Rect::default());
                    }
                    Ignore
                }
            }
            (MOVE_TO, Mark) => Draw,
            (UP, Mark) => {
                self.pointer = Idle;
                EndDraw
            }
            (
                MOVE_TO | UP,
                Crop {
                    plan,
                    snap,
                    preview,
                },
            ) => {
                // The last movement may have been coalesced into mouse-up.
                let change = andthen_capture_drag(plan, r.point);
                out.freeze = plan.live && !change.drag.live;
                if out.freeze {
                    self.aim.freeze();
                }
                out.frame = change.box_rect;
                if r.phase == UP {
                    self.pointer = Idle;
                    match andthen_capture_release(change.drag, change.box_rect, snap) {
                        Release::Live => Live,
                        Release::Snap => {
                            out.frame = snap;
                            if self.display_mode() { Region } else { Snap }
                        }
                        Release::Region => Region,
                        Release::Ignore => Reset,
                    }
                } else {
                    let next = change.preview.then_some(change.box_rect);
                    self.pointer = Crop {
                        plan: change.drag,
                        snap,
                        preview: next,
                    };
                    if next == preview {
                        Ignore
                    } else {
                        out.hide_bar = preview.is_none();
                        Update
                    }
                }
            }
            _ => Ignore,
        };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    #[test]
    fn live_click_becomes_a_region_without_retargeting_window() {
        let mut scene = super::super::aim::live_scene();
        let mut r = Input {
            point: Point::new(-120., 20.),
            ..Default::default()
        };
        let start = scene.pointer(r);
        assert_eq!(start.action, Highlight);
        assert!(scene.pointer.dragging());
        r.phase = MOVE_TO;
        r.point = Point::new(-117., 22.);
        let drag = scene.pointer(r);
        assert!(drag.freeze && !scene.aim.live);
        assert!(matches!(
            scene.pointer,
            Gesture::Crop {
                preview: Some(_),
                ..
            }
        ));
        assert_eq!(drag.action, Update);
        r.phase = UP;
        r.point = Point::new(-116.5, 25.);
        let end = scene.pointer(r);
        assert_eq!(end.action, Region);
        assert_eq!(end.frame, Rect::new(-120., 20., 3.5, 5.));
        assert_eq!(scene.pointer(r).action, Ignore);
    }
    #[test]
    fn only_current_canvas_can_claim_the_drag_or_confirm() {
        let rect = Rect::new(0., 0., 100., 100.);
        let mut scene = Scene {
            selection: rect,
            ..Default::default()
        };
        let down = Input {
            point: Point::new(50., 50.),
            editor: true,
            clicks: 2,
            ..Default::default()
        };
        let start = scene.pointer(down);
        assert_eq!(start.action, AskCanvas);
        scene.control(super::super::Request {
            event: super::super::event::ABORT_DRAG,
            ..Default::default()
        });
        let next = scene.pointer(down);
        let mut hit = Input {
            phase: HIT,
            serial: start.serial,
            ..down
        };
        assert_eq!(scene.pointer(hit).action, Ignore);
        hit.serial = next.serial;
        assert_eq!(scene.pointer(hit).action, Confirm);
        hit.serial = scene.pointer(down).serial;
        hit.consumed = true;
        hit.dragging_mark = true;
        assert_eq!(scene.pointer(hit).action, Ignore);
        super::super::accept(&mut scene, rect);
        assert_eq!(scene.pointer(Input { phase: UP, ..down }).action, EndDraw);
    }
}
