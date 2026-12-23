//! Read the shared machine profile at dispatch. A scene freezes pin visibility
//! only once, while shortcut edits take effect on the next key event.
use crate::{
    preferences::tools::{
        CYCLE_COLOR_FORMAT, Capture, REFRESH_CAPTURE, TOGGLE_DISPLAY, TOGGLE_LOUPE, edit_code,
    },
    workspace::DesktopWorkspace,
};
use andthen_core::graphics::{
    keyboard::{self, Context, Key},
    markup,
};

fn profile<T>(read: impl FnOnce(&Capture) -> T) -> Option<T> {
    let app = DesktopWorkspace::application()?;
    Some(app.preferences.get()?.with_capture(read))
}

pub(super) fn include_pins(detached: bool) -> bool {
    profile(|capture| capture.include_pins).unwrap_or(detached)
}

#[repr(C)]
pub struct Decision {
    pub command: u8,
    pub shape: u8,
}

fn resolve(capture: &Capture, context: Context, mut key: Key) -> Decision {
    let action = capture
        .keys
        .iter()
        .find(|(_, value)| edit_code(value) == Some(key.code.to_ascii_uppercase()))
        .map(|(id, _)| id.as_str());
    let (binding, shape) = match action {
        Some("矩形") => (1, markup::RECTANGLE),
        Some("文字") => (1, markup::TEXT),
        Some("箭头") => (1, markup::ARROW),
        Some("马赛克") => (1, markup::MOSAIC),
        Some("取色") => (2, markup::SELECT),
        Some("上次选区") => (3, markup::SELECT),
        Some(TOGGLE_DISPLAY) => (4, markup::SELECT),
        Some(REFRESH_CAPTURE) => (5, markup::SELECT),
        Some(TOGGLE_LOUPE) => (6, markup::SELECT),
        Some(CYCLE_COLOR_FORMAT) => (7, markup::SELECT),
        _ => (0, markup::SELECT),
    };
    key.binding = binding;
    Decision {
        command: keyboard::command(context, key) as u8,
        shape,
    }
}

pub fn resolve_key(context: Context, key: Key) -> Decision {
    profile(|p| resolve(p, context, key))
        .unwrap_or_else(|| resolve(&Capture::default(), context, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capture::scene::{Request, Scene, event},
        preferences::Profile,
    };
    use andthen_storage::live::Live;
    use keyboard::Command;
    use std::rc::Rc;

    #[test]
    fn screen_shortcuts_follow_bindings_only_in_a_frozen_capture() {
        let mut capture = Capture::default();
        let aiming = Context {
            can_repeat_region: true,
            ..Default::default()
        };
        let selected = Context {
            canvas: true,
            ..Default::default()
        };
        let press = |capture: &Capture, ctx, code, repeat| {
            resolve(
                capture,
                ctx,
                Key {
                    code,
                    repeat,
                    ..Default::default()
                },
            )
            .command
        };
        for (code, action) in [
            (b'\t', Command::ToggleDisplay),
            (keyboard::F5, Command::RefreshCapture),
            (b'Z', Command::ToggleLoupe),
            (b'C', Command::CycleColorFormat),
        ] {
            assert_eq!(press(&capture, aiming, code, false), action as u8);
            assert_eq!(press(&capture, aiming, code, true), Command::Consume as u8);
            if action != Command::ToggleDisplay {
                assert_eq!(press(&capture, selected, code, false), action as u8);
            }
            for ctx in [
                Context {
                    editor: true,
                    ..aiming
                },
                Context {
                    capture_blocked: true,
                    ..aiming
                },
                Context::default(),
            ] {
                assert_eq!(press(&capture, ctx, code, false), Command::Pass as u8);
            }
        }
        assert_eq!(press(&capture, selected, b'\t', false), Command::Pass as u8);
        for (code, primary, shift, expected) in [
            (b'Z', true, false, Command::Undo),
            (b'Z', true, true, Command::Redo),
            (b'C', true, true, Command::CopyScreen),
            (b'C', true, false, Command::Pass),
            (b'C', false, true, Command::Pass),
        ] {
            let key = Key {
                code,
                primary,
                shift,
                ..Default::default()
            };
            assert_eq!(resolve(&capture, selected, key).command, expected as u8);
        }
        capture.keys.remove(TOGGLE_DISPLAY);
        capture.keys.insert(REFRESH_CAPTURE.into(), "Tab".into());
        assert_eq!(
            press(&capture, aiming, b'\t', false),
            Command::RefreshCapture as u8
        );
        assert_eq!(
            press(&capture, aiming, keyboard::F5, false),
            Command::Pass as u8
        );
    }

    #[test]
    fn capture_freezes_pin_visibility_but_dispatches_the_current_keymap() {
        let dir = std::env::temp_dir().join(format!("andthen-capture-{}", uuid::Uuid::new_v4()));
        {
            let db = Live::open(&dir, false, 4096).unwrap();
            let _desktop = DesktopWorkspace::isolated(db);
            let app = DesktopWorkspace::application().unwrap();
            let profile = app
                .preferences
                .get_or_init(|| Rc::new(Profile::open(&dir.join("profile"))));
            let mut scene = Scene::default();
            scene.drive(Request {
                event: event::START,
                pins: false,
                ..Default::default()
            });
            assert!(scene.pins());
            profile.panel_edit("includePins", "", "0", true);
            assert!(scene.pins());
            let mut next = Scene::default();
            next.drive(Request {
                event: event::LAST,
                pins: true,
                ..Default::default()
            });
            assert!(!next.pins());

            let select = |code, repeat| {
                resolve_key(
                    Context {
                        canvas: true,
                        ..Default::default()
                    },
                    Key {
                        code,
                        repeat,
                        binding: 2,
                        ..Default::default()
                    },
                )
            };
            assert_eq!(select(b'T', false).shape, markup::TEXT);
            profile.panel_edit("edit", "文字", "B", true);
            assert_eq!(select(b'T', false).command, Command::Pass as u8);
            assert_eq!(select(b'B', false).shape, markup::TEXT);
            assert_eq!(select(b'B', false).command, Command::Tool as u8);
            assert_eq!(select(b'B', true).command, Command::Pass as u8);
            assert_eq!(select(b'I', false).command, Command::Pick as u8);
            assert_eq!(select(b'F', false).command, Command::Pass as u8);
            profile.panel_edit("edit", TOGGLE_LOUPE, "X", true);
            profile.panel_edit("edit", CYCLE_COLOR_FORMAT, "", true);
            assert_eq!(select(b'Z', false).command, Command::Pass as u8);
            assert_eq!(select(b'X', false).command, Command::ToggleLoupe as u8);
            assert_eq!(select(b'C', false).command, Command::Pass as u8);
            let previous = resolve_key(
                Context {
                    can_repeat_region: true,
                    ..Default::default()
                },
                Key {
                    code: b'F',
                    ..Default::default()
                },
            );
            assert_eq!(previous.command, Command::Previous as u8);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
