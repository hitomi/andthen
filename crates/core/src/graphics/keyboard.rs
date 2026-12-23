//! Keyboard policy shared by frozen selections and windowed editors. Native
//! hosts first exclude other windows and active input methods. Primary means
//! Command on macOS, Control on Windows.

// Printable keys and Tab use ASCII. Named keys occupy a separate range.
pub const LEFT: u8 = 0x80;
pub const RIGHT: u8 = 0x81;
pub const UP: u8 = 0x82;
pub const DOWN: u8 = 0x83;
pub const F5: u8 = 0x84;

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Context {
    pub editor: bool,
    pub canvas: bool,
    pub selected: bool,
    pub cropping: bool,
    pub busy: bool,
    pub picker: bool,
    pub dragging: bool,
    pub can_repeat_region: bool,
    pub display_mode: bool,
    /// A recovered image or active text field must not change the frozen desktop.
    pub capture_blocked: bool,
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Key {
    pub code: u8,
    pub binding: u8,
    pub primary: bool,
    pub shift: bool,
    pub other: bool,
    pub repeat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum Command {
    Pass,
    Consume,
    Escape,
    Confirm,
    Crop,
    Undo,
    Redo,
    Delete,
    Pick,
    Previous,
    Tool,
    Fit,
    Actual,
    ZoomIn,
    ZoomOut,
    Close,
    CopyScreen,
    ToggleDisplay,
    RefreshCapture,
    NudgeLeft,
    NudgeRight,
    NudgeUp,
    NudgeDown,
    ToggleLoupe,
    CycleColorFormat,
}

/// Repeats also count when an earlier pixel movement is still being rendered.
pub fn nudge(key: Key) -> Option<Command> {
    if key.primary || key.shift || key.other {
        return None;
    }
    Some(match key.code {
        LEFT => Command::NudgeLeft,
        RIGHT => Command::NudgeRight,
        UP => Command::NudgeUp,
        DOWN => Command::NudgeDown,
        _ => return None,
    })
}

pub fn command(ctx: Context, key: Key) -> Command {
    use Command::*;
    let plain = !(key.primary || key.shift || key.other);
    let once = |action| if key.repeat { Consume } else { action };
    if ctx.editor && key.primary && !key.other {
        match key.code {
            b'0' => return Fit,
            b'1' => return Actual,
            b'=' | b'+' => return ZoomIn,
            b'-' => return ZoomOut,
            b'W' if !key.shift => return Close,
            _ => {}
        }
    }
    if key.code == 27 {
        return once(Escape);
    }
    if ctx.cropping {
        return if key.code == 13 && plain {
            once(Crop)
        } else {
            Pass
        };
    }
    // A picture of the workbench is independent of any crop or tool in use.
    if !ctx.editor && key.primary && key.shift && !key.other && key.code == b'C' {
        return once(CopyScreen);
    }
    if ctx.busy {
        return Pass;
    }
    let frozen = !ctx.editor && !ctx.capture_blocked && (ctx.can_repeat_region || ctx.canvas);
    // Updating the readout leaves an in-progress selection or stroke intact.
    // The explicit eyedropper always needs its loupe, but can switch formats.
    if frozen && plain {
        match key.binding {
            6 if !ctx.picker => return once(ToggleLoupe),
            7 => return once(CycleColorFormat),
            _ => {}
        }
    }
    if ctx.picker || ctx.dragging {
        return Pass;
    }
    if ctx.canvas && key.primary && !key.other && key.code == b'Z' {
        return if key.shift { Redo } else { Undo };
    }
    if !plain {
        return Pass;
    }
    if frozen {
        if ctx.canvas
            && let Some(action) = nudge(key)
        {
            return action;
        }
        if ctx.can_repeat_region {
            if key.binding == 4 {
                return once(ToggleDisplay);
            }
            if ctx.display_mode && key.code == 13 {
                return once(Confirm);
            }
        }
        if key.binding == 5 {
            return once(RefreshCapture);
        }
    }
    if ctx.selected && key.code == 127 {
        return Delete;
    }
    if key.repeat {
        return Pass;
    }
    if ctx.canvas && key.code == 13 {
        return Confirm;
    }
    match key.binding {
        1 if ctx.canvas => Tool,
        2 => Pick,
        3 if ctx.can_repeat_region => Previous,
        _ => Pass,
    }
}

/// Space is momentary even when a capture starts between the down and up
/// events. Holding the shortcut's Option modifier must not disable snapping.
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Snap {
    pub held: bool,
    pub suppress_option: bool,
}
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SnapChange {
    pub state: Snap,
    pub consume: bool,
    pub refresh: bool,
    pub live: bool,
    pub skip: bool,
}

impl Snap {
    pub fn transition(
        mut self,
        event: u8,
        option: bool,
        ready: bool,
        blocked: bool,
        repeat: bool,
    ) -> SnapChange {
        let was_held = self.held;
        let consume = match event {
            1 if ready && !blocked => {
                if !repeat {
                    self.held = true;
                }
                self.held
            }
            2 => {
                self.held = false;
                was_held
            }
            _ => false,
        };
        let refresh = event == 0 || was_held != self.held;
        if refresh && !option {
            self.suppress_option = false;
        }
        let skip = option && !self.suppress_option;
        SnapChange {
            state: self,
            consume,
            refresh,
            live: self.held && !skip && ready,
            skip,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_selected_region_moves_and_arrows_may_repeat() {
        let selected = Context {
            canvas: true,
            ..Default::default()
        };
        for (code, movement) in [
            (LEFT, Command::NudgeLeft),
            (RIGHT, Command::NudgeRight),
            (UP, Command::NudgeUp),
            (DOWN, Command::NudgeDown),
        ] {
            let key = Key {
                code,
                ..Default::default()
            };
            assert_eq!(command(selected, key), movement);
            assert_eq!(
                command(
                    selected,
                    Key {
                        repeat: true,
                        ..key
                    }
                ),
                movement
            );
            assert_eq!(command(selected, Key { shift: true, ..key }), Command::Pass);
            assert_eq!(command(Context::default(), key), Command::Pass);
            for blocked in [
                Context {
                    editor: true,
                    ..selected
                },
                Context {
                    busy: true,
                    ..selected
                },
                Context {
                    picker: true,
                    ..selected
                },
                Context {
                    dragging: true,
                    ..selected
                },
                Context {
                    capture_blocked: true,
                    ..selected
                },
            ] {
                assert_eq!(command(blocked, key), Command::Pass);
            }
        }
    }

    #[test]
    fn copy_screen_is_local_to_capture_and_never_repeats() {
        let key = Key {
            code: b'C',
            primary: true,
            shift: true,
            binding: 1,
            ..Default::default()
        };
        let ctx = Context::default();
        assert_eq!(command(ctx, key), Command::CopyScreen);
        assert_eq!(
            command(
                Context {
                    canvas: true,
                    dragging: true,
                    ..ctx
                },
                key
            ),
            Command::CopyScreen
        );
        assert_eq!(
            command(
                ctx,
                Key {
                    repeat: true,
                    ..key
                }
            ),
            Command::Consume
        );
        assert_eq!(
            command(
                ctx,
                Key {
                    shift: false,
                    ..key
                }
            ),
            Command::Pass
        );
        assert_eq!(command(ctx, Key { other: true, ..key }), Command::Pass);
        assert_eq!(
            command(
                Context {
                    editor: true,
                    ..ctx
                },
                key
            ),
            Command::Pass
        );
    }
    #[test]
    fn crop_and_ime_safe_commands_take_priority_over_bindings() {
        let mut ctx = Context {
            canvas: true,
            cropping: true,
            ..Context::default()
        };
        let mut key = Key {
            code: 13,
            binding: 1,
            ..Key::default()
        };
        assert_eq!(command(ctx, key), Command::Crop);
        key.repeat = true;
        assert_eq!(command(ctx, key), Command::Consume);
        ctx.cropping = false;
        assert_eq!(command(ctx, key), Command::Pass);
        key.code = b'Z';
        key.primary = true;
        key.shift = true;
        assert_eq!(command(ctx, key), Command::Redo);
    }
    #[test]
    fn release_during_capture_never_leaves_space_latched() {
        let mut s = Snap {
            held: false,
            suppress_option: true,
        };
        let begin = s.transition(1, true, true, false, false);
        assert!(begin.consume && begin.live);
        s = begin.state.transition(0, false, true, false, false).state;
        assert!(s.transition(0, true, true, false, false).skip);
        let release = s.transition(2, false, false, true, false);
        assert!(release.consume && !release.state.held);
        assert!(
            !release
                .state
                .transition(1, false, true, false, true)
                .consume
        );
    }
}
