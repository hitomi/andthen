//! Workspace command planning. Only action IDs, capabilities and lifecycle
//! results enter core. No clipboard contents, URLs or credentials are passed.
pub mod lifecycle;
use uuid::Uuid;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Ignore,
    CheckScreen,
    CheckControl,
    ScreenGuide,
    ControlGuide,
    CaptureBusy,
    Capture,
    Previous,
    RecordRegion,
    Record,
    RecordToggle,
    RecordSnapshot,
    Peek,
    Paste,
    Cycle,
    Special,
    Visibility,
    PinClipboard,
    Follow,
}
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Context {
    pub screen: i32,
    pub control: i32,
    pub capture: bool,
    pub recording: bool,
    pub bound: bool,
}

#[repr(C)]
pub struct Plan {
    pub command: Command,
    pub retry_screen: bool,
    pub close_input: bool,
    pub close_tips: bool,
    pub close_thumbnail: bool,
}
impl Plan {
    fn new(command: Command) -> Self {
        use Command::*;
        let prepare = matches!(command, Capture | Previous | Record);
        Self {
            command,
            retry_screen: prepare || matches!(command, CaptureBusy | RecordRegion),
            close_input: prepare,
            close_tips: prepare,
            close_thumbnail: command == Record,
        }
    }
}

fn follow(id: &str) -> Option<(bool, Uuid)> {
    let (kind, key) = id.split_once('.')?;
    let script = match kind {
        "template" => false,
        "script" => true,
        _ => return None,
    };
    let id = Uuid::parse_str(key).ok()?;
    // GlobalAction encodes UUIDs as canonical uppercase hyphenated strings.
    if key != id.hyphenated().to_string().to_ascii_uppercase() {
        return None;
    }
    Some((script, id))
}

pub fn plan(id: &str, c: Context, enabled: impl FnOnce(bool, Uuid) -> bool) -> Plan {
    use Command::*;
    // Shortcuts use stable identifiers, independent of labels and toolbar order.
    let action = match id {
        "截图" => Capture,
        "专用复制" => Special,
        "剪贴板快览" => Peek,
        "快速粘贴" => Paste,
        // Menu activations lack a held modifier. Open the quick picker rather
        // than arming a cycle that could never receive a release event.
        "循环选择" => {
            if c.bound {
                Cycle
            } else {
                Paste
            }
        }
        "截取上次区域" => Previous,
        "贴出当前剪贴板" => PinClipboard,
        "显示或隐藏全部贴窗" => Visibility,
        "录屏" => Record,
        "开始或停止录制" => RecordToggle,
        "录屏快速截图" => RecordSnapshot,
        _ => {
            return match follow(id) {
                Some((script, id)) if enabled(script, id) => Plan::new(Follow),
                _ => Plan::new(Ignore),
            };
        }
    };
    let command = match action {
        Capture | Previous | Record if c.screen == 0 => CheckScreen,
        Capture | Previous | Record if c.screen != 1 => ScreenGuide,
        Paste | Cycle | Special if c.control == 0 => CheckControl,
        Paste | Cycle | Special if c.control != 1 => ControlGuide,
        Capture | Previous if c.capture => CaptureBusy,
        Record if c.capture && !c.recording => RecordRegion,
        _ => action,
    };
    Plan::new(command)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Content {
    Ignore,
    Copy,
    CopyText,
    Open,
    Note,
    History,
    Follow,
    Script,
    Ocr,
    Qr,
    Pin,
    Ai,
    Scan,
    PinImage,
    PinVideo,
    PinText,
    ResolveMasks,
}
#[repr(C)]
pub struct ContentContext {
    pub action: i32,
    pub image: bool,
    pub video: bool,
    pub verified_url: bool,
    pub pending_masks: bool,
}
pub fn andthen_workspace_content(c: ContentContext) -> Content {
    use Content::*;
    const INTENTS: [Content; 12] = [
        Ignore, Copy, CopyText, Open, Note, History, Follow, Script, Ocr, Qr, Pin, Ai,
    ];
    match INTENTS.get(c.action as usize).copied().unwrap_or(Ignore) {
        Open if !c.verified_url => Ignore,
        Ocr if !c.image => Ignore,
        Qr if c.image => Scan,
        Pin if c.image && c.pending_masks => ResolveMasks,
        Pin if c.image => PinImage,
        Pin if c.video => PinVideo,
        Pin => PinText,
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Exit {
    Blocked,
    Busy,
    Confirm,
    FlushNotes,
    Recover,
    FlushHistory,
    FlushPins,
    Restart,
    Approve,
    Queued,
    Rejected,
}
#[repr(C)]
pub struct ExitContext {
    pub completed: i32,
    pub busy: bool,
    pub composing: bool,
    pub succeeded: bool,
    pub has_drafts: bool,
    pub restarting: bool,
}

/// Re-evaluate after modal editors and after draining pending writes. A
/// failed save or a cancelled restart can never fall through to approval.
fn next_exit(c: ExitContext) -> Exit {
    use Exit::*;
    if c.completed == -1 {
        return if c.busy {
            Busy
        } else if c.composing {
            Blocked
        } else {
            Confirm
        };
    }
    if !c.succeeded || c.busy {
        return Blocked;
    }
    match c.completed {
        stage if stage == Confirm as i32 => FlushNotes,
        stage if stage == FlushNotes as i32 => {
            if c.has_drafts {
                Recover
            } else {
                FlushPins
            }
        }
        stage if stage == FlushPins as i32 => FlushHistory,
        stage if stage == FlushHistory as i32 => {
            if c.restarting {
                Restart
            } else {
                Approve
            }
        }
        stage if stage == Restart as i32 => Approve,
        _ => Blocked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_checks_do_not_dismiss_the_user_selection() {
        use Command::*;
        let mut state = Context::default();
        assert_eq!(plan("快速粘贴", state, |_, _| false).command, CheckControl);
        assert_eq!(plan("截图", state, |_, _| false).command, CheckScreen);
        assert_eq!(
            plan("录屏快速截图", state, |_, _| false).command,
            RecordSnapshot
        );
        state.screen = 2;
        let blocked = plan("录屏", state, |_, _| false);
        assert_eq!(blocked.command, ScreenGuide);
        assert!(
            !blocked.close_input
                && !blocked.close_tips
                && !blocked.close_thumbnail
                && !blocked.retry_screen
        );
        state.screen = 1;
        state.capture = true;
        let reuse = plan("录屏", state, |_, _| false);
        assert_eq!(reuse.command, RecordRegion);
        assert!(!reuse.close_thumbnail && reuse.retry_screen);
        assert_eq!(
            plan("截取上次区域", state, |_, _| false).command,
            CaptureBusy
        );
    }

    #[test]
    fn follow_up_keys_check_namespace_enabled_state_and_stable_id() {
        let resolve = |key| {
            plan(key, Context::default(), |script, id| {
                !script && id == Uuid::from_u128(0xab)
            })
        };
        assert_eq!(
            resolve("template.00000000-0000-0000-0000-0000000000AB").command,
            Command::Follow
        );
        assert_eq!(
            resolve("template.00000000-0000-0000-0000-0000000000ab").command,
            Command::Ignore
        );
        assert_eq!(
            resolve("script.00000000-0000-0000-0000-0000000000AB").command,
            Command::Ignore
        );
        assert_eq!(
            resolve("template.00000000-0000-0000-0000-0000000000AC").command,
            Command::Ignore
        );
    }

    #[test]
    fn image_pin_requires_masks_before_rendering_and_unverified_links_are_inert() {
        let route = |intent: Content, pending_masks| {
            andthen_workspace_content(ContentContext {
                action: intent as i32,
                image: true,
                video: false,
                pending_masks,
                verified_url: false,
            })
        };
        assert_eq!(route(Content::Pin, true), Content::ResolveMasks);
        assert_eq!(route(Content::Pin, false), Content::PinImage);
        assert_eq!(route(Content::Qr, false), Content::Scan);
        assert_eq!(route(Content::Open, false), Content::Ignore);
    }

    #[test]
    fn restart_never_bypasses_failed_writes_or_unsaved_drafts() {
        use Exit::*;
        let next = |stage: Exit, succeeded, has_drafts| {
            next_exit(ExitContext {
                completed: stage as i32,
                succeeded,
                has_drafts,
                restarting: true,
                busy: false,
                composing: false,
            })
        };
        for stage in [Confirm, FlushNotes, FlushPins, FlushHistory, Restart] {
            assert_eq!(next(stage, false, false), Blocked);
        }
        assert_eq!(next(FlushNotes, true, true), Recover);
        assert_eq!(next(FlushNotes, true, false), FlushPins);
        assert_eq!(next(FlushPins, true, false), FlushHistory);
        assert_eq!(next(FlushHistory, true, false), Restart);
        assert_eq!(next(Restart, true, false), Approve);
    }
}
