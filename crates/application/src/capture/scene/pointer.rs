//! The scene owns a gesture across all displays. The host measures glyphs
//! before entering the scene, so a press and its canvas hit are synchronous.
use super::{
    Scene, aim,
    route::{Event, Native, Update},
};
use crate::markup::{
    self, Canvas, Metrics,
    gestures::{self, Effect},
};
use andthen_core::{
    Point, Rect,
    graphics::{
        keyboard::Command,
        markup::SELECT,
        selection::{
            CaptureDrag, DRAW, MOVE, Release, andthen_capture_begin, andthen_capture_drag,
            andthen_capture_release,
        },
    },
};

pub const DOWN: u8 = 0;
pub const MOVE_TO: u8 = 2;
pub const UP: u8 = 3;

#[derive(Default, Clone, Copy)]
pub(super) enum Gesture {
    #[default]
    Idle,
    Crop {
        plan: CaptureDrag,
        snap: Rect,
        preview: Option<Rect>,
    },
    Mark,
}

impl Gesture {
    pub(super) fn dragging(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    fn crop(plan: CaptureDrag, snap: Rect) -> Self {
        Self::Crop {
            plan,
            snap,
            preview: None,
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub enum Action {
    #[default]
    Ignore,
    Sample,
    FinishText,
    Confirm,
    Region,
    Snap,
    Live,
}

impl Scene {
    fn paint(
        &self,
        input: Event,
        action: markup::Action,
        canvas: &mut Canvas,
        metrics: &[Metrics],
        out: &mut Native,
    ) -> Effect {
        let selection = self.selection();
        let size = input.pixels;
        if selection.width <= 0. || selection.height <= 0. || size.x <= 0. || size.y <= 0. {
            return Effect::Ignored;
        }
        let (frame, scale) = if self.historical() {
            (selection, size.x / selection.width)
        } else {
            andthen_core::graphics::desktop::canvas_at(self.rasters(), selection, size, input.point)
        };
        out.frame = frame;
        let point = Point::new(
            (input.point.x - frame.x) * size.x / frame.width,
            (input.point.y - frame.y) * size.y / frame.height,
        );
        let effect = canvas.pointer_event(
            action,
            gestures::Input {
                point,
                scale,
                clicks: input.clicks,
                shift: input.shift,
                ..Default::default()
            },
            metrics,
        );
        out.art = effect as u8;
        effect
    }

    pub(super) fn pointer(
        &mut self,
        input: Event,
        art: Option<(&mut Canvas, &[Metrics])>,
        editor: bool,
        out: &mut Update,
    ) {
        use Gesture::*;
        out.native.consume = true;
        if !self.ready() {
            return;
        }
        match (input.phase, self.pointer) {
            (DOWN, Idle) if self.picking() => out.native.action = Action::Sample,
            (DOWN, Idle) if input.editing_text => out.native.action = Action::FinishText,
            (DOWN, Idle) => {
                out.native.stop = true;
                let drawing = art.as_ref().is_some_and(|(c, _)| c.cursor_tool() != SELECT);
                let plan = andthen_capture_begin(
                    self.selection,
                    input.point,
                    self.historical(),
                    drawing || input.clicks >= 2,
                    self.aim.live,
                );
                match plan.mode {
                    0 => {}
                    MOVE => {
                        let effect = if let Some((canvas, metrics)) = art {
                            self.paint(
                                input,
                                markup::Action::Press,
                                canvas,
                                metrics,
                                &mut out.native,
                            )
                        } else {
                            Effect::Pass
                        };
                        match effect {
                            Effect::Preview => self.pointer = Mark,
                            Effect::Pass | Effect::Ignored if input.clicks == 2 => {
                                if editor {
                                    out.native.command = Command::Confirm as u8;
                                } else {
                                    out.native.action = Action::Confirm;
                                }
                            }
                            Effect::Pass | Effect::Ignored if !self.historical() => {
                                self.pointer = Gesture::crop(plan, Rect::default());
                            }
                            _ => {}
                        }
                    }
                    DRAW => {
                        self.pointer =
                            Gesture::crop(plan, self.point_at(input.point, input.option));
                        out.projection = Some(false);
                    }
                    _ => self.pointer = Gesture::crop(plan, Rect::default()),
                }
            }
            (MOVE_TO | UP, Mark) => {
                let action = if input.phase == UP {
                    self.pointer = Idle;
                    markup::Action::End
                } else {
                    markup::Action::Move
                };
                if let Some((canvas, _)) = art {
                    self.paint(input, action, canvas, &[], &mut out.native);
                }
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
                let change = andthen_capture_drag(plan, input.point);
                if plan.live && !change.drag.live {
                    out.native.sync = true;
                    self.aim.freeze();
                }
                out.native.frame = change.box_rect;
                if input.phase == UP {
                    self.pointer = Idle;
                    out.native.action =
                        match andthen_capture_release(change.drag, change.box_rect, snap) {
                            Release::Live => Action::Live,
                            Release::Snap => {
                                out.native.frame = snap;
                                if self.display_mode() {
                                    Action::Region
                                } else {
                                    Action::Snap
                                }
                            }
                            Release::Region => Action::Region,
                            Release::Ignore => Action::Ignore,
                        };
                    if out.native.action != Action::Ignore {
                        return;
                    }
                } else {
                    let next = change.preview.then_some(change.box_rect);
                    self.pointer = Crop {
                        plan: change.drag,
                        snap,
                        preview: next,
                    };
                    if next == preview {
                        return;
                    }
                    out.hide_bar = preview.is_none();
                }
                // Clip the preview without replacing the committed canvas.
                if self.selection.width <= 0. {
                    self.aim(input.navigation(aim::CLEAR));
                }
                out.projection = Some(false);
                if input.phase == UP {
                    out.native.repaint = self.selection.width > 0.;
                    out.native.refresh = true;
                    self.track(input, aim::FLAGS, out);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::scene::{Lease, Session};

    #[test]
    fn live_click_becomes_a_region_without_retargeting_window() {
        let mut scene = aim::live_scene();
        scene.active = Some(Session::desktop());
        let mut r = Event {
            point: Point::new(-120., 20.),
            ..Default::default()
        };
        let start = scene.route(r, None, false);
        assert_eq!(start.projection, Some(false));
        assert!(scene.pointer.dragging());
        r.phase = MOVE_TO;
        r.point = Point::new(-117., 22.);
        let drag = scene.route(r, None, false);
        assert!(drag.native.sync && !scene.live());
        assert!(matches!(
            scene.pointer,
            Gesture::Crop {
                preview: Some(_),
                ..
            }
        ));
        assert!(drag.hide_bar && drag.projection == Some(false));
        r.phase = UP;
        r.point = Point::new(-116.5, 25.);
        let end = scene.route(r, None, false).native;
        assert_eq!(end.action, Action::Region);
        assert_eq!(end.frame, Rect::new(-120., 20., 3.5, 5.));
        assert_eq!(scene.route(r, None, false).native.action, Action::Ignore);
    }

    #[test]
    fn only_current_canvas_can_claim_the_drag_or_confirm() {
        let lease = Lease::default();
        assert!(lease.activate_editor());
        let mut scene = lease.change();
        let rect = Rect::new(0., 0., 100., 100.);
        scene.select_region(rect, rect.origin(), false);
        let down = Event {
            point: Point::new(50., 50.),
            pixels: Point::new(100., 100.),
            clicks: 1,
            ..Default::default()
        };
        let up = Event { phase: UP, ..down };
        let mut old = Canvas::test_canvas(andthen_core::graphics::markup::PEN);
        assert_eq!(
            scene.route(down, Some((&mut old, &[])), true).native.art,
            Effect::Preview as u8
        );
        assert!(scene.gesture_active());
        scene.abort_drag();
        let mut canvas = Canvas::test_canvas(SELECT);
        let stale = scene.route(up, Some((&mut canvas, &[])), true).native;
        assert_eq!(stale.art, Effect::Ignored as u8);
        assert_ne!(stale.command, Command::Confirm as u8);
        assert!(!canvas.toolbar().undo && !old.toolbar().undo);
        assert_eq!(
            scene
                .route(Event { clicks: 2, ..down }, Some((&mut canvas, &[])), true)
                .native
                .command,
            Command::Confirm as u8
        );
        let mut pen = Canvas::test_canvas(andthen_core::graphics::markup::PEN);
        let start = scene.route(down, Some((&mut pen, &[])), true).native;
        assert_eq!(start.art, Effect::Preview as u8);
        assert_ne!(start.command, Command::Confirm as u8);
        super::super::accept(&mut scene, Rect::new(0., 0., 120., 120.));
        assert!(scene.gesture_active());
        scene.route(up, Some((&mut pen, &[])), true);
        assert!(!scene.gesture_active());
    }
}
