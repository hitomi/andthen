//! One event belongs to a desktop, not to the display that delivered it.
//! Resolve canvas hits in the same turn as the press. Neither native input
//! nor an individual GPUI display owns an in-progress stroke or drag.
use super::{
    Scene,
    aim::{self, Navigation},
    keyboard,
    pointer::{self, Action, Input},
};
use crate::markup::{
    self, Canvas, Metrics,
    gestures::{self, Effect},
};
use andthen_core::{
    Point, Rect,
    graphics::{
        keyboard::{Command, Context, Key},
        markup::SELECT,
    },
};

pub const HOVER: u8 = 4;
pub const RIGHT: u8 = 5;
pub const KEY: u8 = 6;
pub const RELEASE: u8 = 7;
pub const FLAGS: u8 = 8;
pub const RESCAN: u8 = 9;

#[derive(Default, Clone, Copy)]
pub struct Event {
    pub point: Point,
    pub pixels: Point,
    pub clicks: usize,
    pub phase: u8,
    pub code: u8,
    pub option: bool,
    pub shift: bool,
    pub primary: bool,
    pub control: bool,
    pub repeat: bool,
    pub editing_text: bool,
    pub cropping: bool,
    pub motion: bool,
}

/// The host consumes native actions only; presentation work stays in GPUI.
#[derive(Default)]
pub struct Native {
    pub frame: Rect,
    pub action: Action,
    pub art: u8,
    pub command: u8,
    pub shape: u8,
    pub consume: bool,
    pub quick_confirm: bool,
    pub stop: bool,
    pub sync: bool,
    pub live: bool,
    pub refresh: bool,
    pub repaint: bool,
    pub failed: bool,
}
#[derive(Default)]
pub struct Update {
    pub native: Native,
    pub projection: Option<bool>,
    pub hide_bar: bool,
}

impl Event {
    fn navigation(self, event: u8) -> Navigation {
        Navigation {
            point: self.point,
            event,
            option: self.option,
            blocked: self.primary || self.control,
            repeated: self.repeat,
        }
    }
}

impl Scene {
    fn track(&mut self, input: Event, event: u8, out: &mut Update) {
        let transition = self.aim(input.navigation(event));
        let native = &mut out.native;
        native.sync |= transition.mode_changed;
        native.live = transition.live;
        native.consume |= transition.consume;
        if transition.mode_changed {
            out.projection = Some(false);
        }
        if !transition.refresh || self.pointer.dragging() || self.selection.width > 0. {
            return;
        }
        if self.picking() {
            return;
        }
        let view = self.aim(input.navigation(aim::HOVER));
        native.refresh |= view.screen_changed;
        if view.target_changed || input.phase == RESCAN {
            out.projection = Some(input.motion && !view.skip && !native.sync);
        }
    }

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

    pub fn route(
        &mut self,
        input: Event,
        art: Option<(&mut Canvas, &[Metrics])>,
        editor: bool,
    ) -> Update {
        let canvas = art.as_ref().map(|(canvas, _)| &**canvas);
        let mut out = Update::default();
        use pointer::{DOWN, HIT, MOVE_TO, UP};
        let work = self.work();
        if input.phase == RELEASE {
            if input.code == b' ' {
                self.track(input, aim::UP, &mut out);
            }
            return out;
        }
        if self.active.is_none() || self.suspended {
            return out;
        }
        let capture_blocked = self.historical() || input.editing_text;
        if work.busy && !work.capturing {
            if !capture_blocked && let Some(command) = self.repeated_nudge(&input, editor) {
                out.native.consume = true;
                out.native.command = command;
            }
            return out;
        }
        match input.phase {
            HOVER | RESCAN | FLAGS => {
                if !work.busy {
                    self.track(input, aim::FLAGS, &mut out);
                }
                out.native.consume = input.phase == HOVER;
            }
            RIGHT => {
                out.native.command = Command::Escape as u8;
                out.native.consume = true;
            }
            KEY => {
                if input.code == b' ' {
                    self.track(input, aim::DOWN, &mut out);
                    if out.native.consume {
                        return out;
                    }
                }
                let context = Context {
                    editor,
                    canvas: canvas.is_some(),
                    selected: canvas.is_some_and(Canvas::has_selection),
                    cropping: input.cropping,
                    busy: work.busy,
                    picker: self.picking(),
                    dragging: self.pointer.dragging(),
                    can_repeat_region: self.selection.width <= 0. && !self.aim.live,
                    display_mode: self.display_mode(),
                    capture_blocked,
                };
                let decision = keyboard::resolve_key(
                    context,
                    Key {
                        code: input.code,
                        primary: input.primary,
                        shift: input.shift,
                        other: input.control || input.option,
                        repeat: input.repeat,
                        ..Default::default()
                    },
                );
                out.native.command = decision.command;
                out.native.shape = decision.shape;
                out.native.consume = decision.command != Command::Pass as u8;
                if decision.command == Command::ToggleDisplay as u8 {
                    self.toggle_display();
                    self.track(input, aim::FLAGS, &mut out);
                    // Update the toolbar even if a borderless window filled the display.
                    out.native.refresh = true;
                    out.projection = Some(false);
                } else if decision.command == Command::Confirm as u8 && self.display_mode() {
                    // Use the key event's current pointer, never an earlier hover.
                    let frame = self.point_at(input.point, input.option);
                    if frame.width > 0. && frame.height > 0. {
                        out.native.action = Action::Region;
                        out.native.frame = frame;
                        out.native.quick_confirm = true;
                    }
                }
            }
            DOWN | MOVE_TO | UP => {
                if input.phase == DOWN {
                    self.track(input, aim::FLAGS, &mut out);
                }
                let sample = Input {
                    phase: input.phase,
                    point: input.point,
                    clicks: input.clicks,
                    editor: self.historical(),
                    drawing: canvas.is_some_and(|c| c.cursor_tool() != SELECT),
                    option: input.option,
                    editing_text: input.editing_text,
                    ..Default::default()
                };
                let change = self.pointer(sample);
                out.native.consume = true;
                out.native.stop = change.stop_reading;
                out.native.frame = change.frame;
                out.native.sync |= change.freeze;
                out.native.live = self.aim.live;
                out.hide_bar = change.hide_bar;
                match change.action {
                    Action::AskCanvas => {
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
                        let hit = self.pointer(Input {
                            phase: HIT,
                            serial: change.serial,
                            consumed: !matches!(effect, Effect::Pass | Effect::Ignored),
                            dragging_mark: effect == Effect::Preview,
                            ..sample
                        });
                        if hit.action == Action::Confirm {
                            if editor {
                                out.native.command = Command::Confirm as u8;
                            } else {
                                out.native.action = Action::Confirm;
                            }
                        }
                    }
                    Action::Draw | Action::EndDraw => {
                        if let Some((canvas, _)) = art {
                            let op = if change.action == Action::EndDraw {
                                markup::Action::End
                            } else {
                                markup::Action::Move
                            };
                            self.paint(input, op, canvas, &[], &mut out.native);
                        }
                    }
                    Action::Highlight => out.projection = Some(false),
                    Action::Update | Action::Reset => {
                        if self.selection.width <= 0. {
                            self.aim(input.navigation(aim::CLEAR));
                        }
                        // Only the clip changes during a drag. Keep the toolbar
                        // layout and annotation texture until the drag ends.
                        out.projection = Some(false);
                        if change.action == Action::Reset {
                            out.native.repaint = self.selection.width > 0.;
                            out.native.refresh = true;
                            self.track(input, aim::FLAGS, &mut out);
                        }
                    }
                    Action::Confirm => out.native.command = Command::Confirm as u8,
                    other => out.native.action = other,
                }
            }
            _ => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::scene::{Request, event};

    fn frozen() -> Scene {
        let mut scene = aim::live_scene();
        scene.active = Some(super::super::Session::desktop());
        assert!(!scene.space(false, false));
        scene.frozen_windows([(11, 20, Rect::new(-130., 0., 100., 50.), "app".into(), false)]);
        scene
    }

    fn tab(point: Point) -> Event {
        Event {
            phase: KEY,
            code: b'\t',
            point,
            ..Default::default()
        }
    }

    #[test]
    fn display_mode_retargets_without_motion_and_survives_space_option_and_refresh() {
        let mut scene = frozen();
        let p = Point::new(-120., 10.);
        let window = scene.hover(p, false);
        assert_eq!(window.width, 100.);
        let change = scene.route(tab(p), None, false);
        assert!(change.native.consume && change.native.refresh && scene.display_mode());
        assert_eq!(change.projection, Some(false));
        let portrait = Rect::new(-200., -50., 200., 300.);
        assert_eq!(scene.focus(&[], false).target, portrait);
        assert_eq!(scene.hover(p, true), Rect::default());
        assert_eq!(scene.hover(p, false), portrait);
        let space = Event {
            code: b' ',
            ..tab(p)
        };
        assert!(scene.route(space, None, false).native.live);
        assert!(!scene.display_mode());
        assert!(scene.observe_live([(42, 8, window, "live".into(), false)], p, false));
        assert_eq!(scene.focus(&[], false).target, window);
        scene.route(
            Event {
                phase: RELEASE,
                ..space
            },
            None,
            false,
        );
        assert!(scene.display_mode());
        assert_eq!(scene.focus(&[], false).target, portrait);
        let fresh = Rect::new(-128., 2., 80., 65.);
        scene.frozen_windows([(43, 9, fresh, "new".into(), false)]);
        scene.route(
            Event {
                phase: RESCAN,
                ..tab(p)
            },
            None,
            false,
        );
        assert_eq!(scene.focus(&[], false).target, portrait);
        scene.route(tab(p), None, false);
        assert!(!scene.display_mode());
        assert_eq!(scene.focus(&[], false).target, fresh);
    }

    #[test]
    fn display_click_edits_drag_selects_a_region_and_return_captures_the_current_screen() {
        let p = Point::new(-120., 10.);
        let press = Event {
            phase: pointer::DOWN,
            point: p,
            clicks: 1,
            ..Default::default()
        };
        let portrait = Rect::new(-200., -50., 200., 300.);
        for (end, expected) in [
            (p, portrait),
            (Point::new(-90., 40.), Rect::new(-120., 10., 30., 30.)),
        ] {
            let mut scene = frozen();
            scene.route(tab(p), None, false);
            scene.route(press, None, false);
            assert!(scene.locked_source().is_none());
            let action = scene
                .route(
                    Event {
                        phase: pointer::UP,
                        point: end,
                        ..press
                    },
                    None,
                    false,
                )
                .native;
            assert_eq!(action.action, Action::Region);
            assert_eq!(action.frame, expected);
            assert!(!action.quick_confirm);
            scene.select_region(action.frame, end, false);
            assert!(!scene.display_mode() && !scene.has_target());
            assert!(!scene.route(tab(p), None, false).native.consume);
        }
        let mut scene = frozen();
        scene.route(tab(p), None, false);
        let enter = Event {
            code: 13,
            ..tab(Point::new(0., 200.))
        };
        let capture = scene.route(enter, None, false).native;
        assert!(capture.quick_confirm && capture.consume);
        assert_eq!(capture.action, Action::Region);
        assert_eq!(capture.frame, Rect::new(0., 0., 300., 200.));
        assert_eq!(scene.active_monitor(), 1);
        assert!(scene.locked_source().is_none());
        assert!(
            !scene
                .route(
                    Event {
                        repeat: true,
                        ..enter
                    },
                    None,
                    false
                )
                .native
                .quick_confirm
        );
    }

    #[test]
    fn capture_shortcuts_do_not_override_text_or_recovered_pixels() {
        use andthen_core::graphics::keyboard::{F5, LEFT};
        for editing_text in [true, false] {
            let mut scene = frozen();
            scene.surface.historical = !editing_text;
            let event = |code| Event {
                code,
                editing_text,
                ..tab(Point::new(-120., 10.))
            };
            for code in [b'\t', F5, b'Z', b'C'] {
                assert!(!scene.route(event(code), None, false).native.consume);
            }
            let mut canvas = Canvas::test_canvas(SELECT);
            for code in [LEFT, b'Z', b'C'] {
                assert!(
                    !scene
                        .route(event(code), Some((&mut canvas, &[])), false)
                        .native
                        .consume
                );
            }
        }
    }

    #[test]
    fn loupe_shortcuts_preserve_the_picker_and_in_progress_drag() {
        let mut scene = frozen();
        let point = Point::new(-120., 10.);
        let key = |code| Event { code, ..tab(point) };
        assert!(scene.install_displays(
            [(scene.displays[0], Point::new(200., 300.), None)],
            false,
            false,
            false
        ));
        assert_eq!(scene.toggle_picker(), Some(true));
        let format = scene.route(key(b'C'), None, false).native;
        assert!(format.consume && format.command == Command::CycleColorFormat as u8);
        assert!(!scene.route(key(b'Z'), None, false).native.consume);
        assert!(scene.picking());
        scene.stop_picker();

        let press = Event {
            point,
            phase: pointer::DOWN,
            clicks: 1,
            ..Default::default()
        };
        scene.route(press, None, false);
        let toggle = scene.route(key(b'Z'), None, false).native;
        assert!(toggle.consume && toggle.command == Command::ToggleLoupe as u8);
        let release = scene.route(
            Event {
                phase: pointer::UP,
                point: Point::new(-90., 40.),
                ..press
            },
            None,
            false,
        );
        assert_eq!(release.native.action, Action::Region);
        assert_eq!(release.native.frame, Rect::new(-120., 10., 30., 30.));
    }

    #[test]
    fn blank_selection_double_click_is_distinct_from_return_and_editor_confirmation() {
        let mut scene = frozen();
        let center = Point::new(-100., 100.);
        scene.select_region(Rect::new(-150., 50., 100., 100.), center, false);
        let mut canvas = Canvas::test_canvas(SELECT);
        let press = Event {
            phase: pointer::DOWN,
            point: center,
            pixels: Point::new(100., 100.),
            clicks: 2,
            ..Default::default()
        };
        let double = scene.route(press, Some((&mut canvas, &[])), false).native;
        assert_eq!(double.action, Action::Confirm);
        assert_ne!(double.command, Command::Confirm as u8);
        let enter = scene
            .route(
                Event {
                    phase: KEY,
                    code: b'\r',
                    ..press
                },
                Some((&mut canvas, &[])),
                false,
            )
            .native;
        assert_eq!(enter.command, Command::Confirm as u8);
        let editor = scene.route(press, Some((&mut canvas, &[])), true).native;
        assert_eq!(editor.command, Command::Confirm as u8);
    }

    #[test]
    fn resizing_preserves_the_grab_offset_and_only_projects_the_preview() {
        let mut scene = Scene {
            active: Some(super::super::Session::desktop()),
            ..Default::default()
        };
        let original = Rect::new(-120., 40., 100., 80.);
        let press = Point::new(-117., 42.);
        scene.select_region(original, press, false);
        let input = |phase, point| Event {
            phase,
            point,
            clicks: 1,
            motion: true,
            ..Default::default()
        };
        scene.route(input(pointer::DOWN, press), None, false);
        let point = Point::new(-116.5, 43.);
        let drag = scene.route(input(pointer::MOVE_TO, point), None, false);
        let expected = Rect::new(-119.5, 41., 99.5, 79.);
        assert_eq!(drag.projection, Some(false));
        assert!(drag.hide_bar && !drag.native.repaint);
        assert_eq!(scene.focus(&[], false).target, expected);
        assert_eq!(scene.selection(), original);
        let end = scene.route(input(pointer::UP, point), None, false);
        assert_eq!(end.native.action, Action::Region);
        assert_eq!(end.native.frame, expected);
    }

    #[test]
    fn a_multidisplay_drag_freezes_the_locked_target_and_restores_the_real_key_state() {
        let mut scene = aim::live_scene();
        scene.active = Some(super::super::Session::desktop());
        let press = Event {
            point: Point::new(-91., 27.),
            phase: pointer::DOWN,
            clicks: 1,
            ..Default::default()
        };
        let down = scene.route(press, None, false);
        assert!(down.native.live && down.native.consume);
        assert_eq!(down.projection, Some(false));
        let last = Point::new(152., 82.);
        let movement = scene.route(
            Event {
                point: last,
                phase: pointer::MOVE_TO,
                ..press
            },
            None,
            false,
        );
        assert!(movement.native.sync && !movement.native.live && movement.hide_bar);
        assert_eq!(movement.projection, Some(false));
        assert_eq!(movement.native.action, Action::Ignore);
        let release = scene.route(
            Event {
                point: last,
                phase: pointer::UP,
                ..press
            },
            None,
            false,
        );
        assert_eq!(release.native.action, Action::Region);
        scene.select_region(release.native.frame, last, false);
        assert_eq!(scene.active_monitor(), 1);
        let up = Event {
            phase: RELEASE,
            code: b' ',
            ..press
        };
        assert!(scene.route(up, None, false).native.consume);
        assert!(!scene.route(up, None, false).native.consume);
    }

    #[test]
    fn editor_resolves_hit_and_commits_one_scaled_stroke_without_a_return_event() {
        let mut scene = Scene::default();
        scene.control(Request {
            event: event::EDITOR,
            ..Default::default()
        });
        let selection = Rect::new(-430., -120., 240., 180.);
        scene.select_region(selection, selection.origin(), false);
        let mut canvas = Canvas::test_canvas(andthen_core::graphics::markup::PEN);
        let press = Event {
            point: Point::new(-385., -70.),
            pixels: Point::new(480., 360.),
            clicks: 1,
            phase: pointer::DOWN,
            ..Default::default()
        };
        let start = scene.route(press, Some((&mut canvas, &[])), true);
        assert!(scene.gesture_active());
        assert_eq!(start.native.action, Action::Ignore);
        assert_eq!(start.native.art, Effect::Preview as u8);
        assert_eq!(start.native.frame, selection);
        let movement = Event {
            point: Point::new(-366., -54.),
            phase: pointer::MOVE_TO,
            ..press
        };
        assert_eq!(
            scene
                .route(movement, Some((&mut canvas, &[])), true)
                .native
                .art,
            Effect::Append as u8
        );
        assert!(!canvas.toolbar().undo);
        let up = Event {
            point: Point::new(-360., -52.),
            phase: pointer::UP,
            ..press
        };
        assert_eq!(
            scene.route(up, Some((&mut canvas, &[])), true).native.art,
            Effect::Redraw as u8
        );
        assert!(!scene.gesture_active());
        assert!(canvas.toolbar().undo);
        assert_eq!(
            scene.route(up, Some((&mut canvas, &[])), true).native.art,
            Effect::Ignored as u8
        );
    }

    #[test]
    fn independent_editor_does_not_enter_live_mode_or_swallow_a_composition_key() {
        let mut scene = Scene::default();
        scene.control(Request {
            event: event::EDITOR,
            ..Default::default()
        });
        let key = Event {
            phase: KEY,
            code: b' ',
            ..Default::default()
        };
        assert!(!scene.route(key, None, true).native.consume);
        let zoom = scene.route(
            Event {
                code: b'1',
                primary: true,
                ..key
            },
            None,
            true,
        );
        assert_eq!(zoom.native.command, Command::Actual as u8);
        assert!(zoom.native.consume);
    }
}
