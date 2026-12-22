//! Manual edits, shutdown, and handoff run on a stable snapshot of session
//! objects. Every host response revalidates identity, including after a close.

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Save,
    Exit,
    Shutdown,
    Remove,
    Expand,
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Read,
    Stop,
    CancelTasks,
    Drop,
    Detach,
    Close,
    Restore,
    Activate,
    Show,
    CancelProgress,
    Write,
    Saved,
    Failed,
    BlockExit,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct State {
    pub current: bool,
    pub committed: bool,
    pub busy: bool,
    pub unsaved: bool,
    pub attached: bool,
    pub ok: bool,
}

pub fn apply(event: Event, count: usize, mut port: impl FnMut(usize, Step) -> State) -> bool {
    use Step::*;
    let mut first_failure = None;
    for i in 0..count {
        let s = port(i, Read);
        if !s.current {
            continue;
        }
        match event {
            Event::Exit if !s.unsaved || s.busy => continue,
            Event::Save | Event::Exit => {
                if !s.committed || !port(i, CancelProgress).current {
                    continue;
                }
                let reply = port(i, Write);
                if !reply.current {
                    continue;
                }
                if reply.ok {
                    port(i, Saved);
                } else if event == Event::Exit {
                    if port(i, BlockExit).current {
                        first_failure.get_or_insert(i);
                    }
                } else {
                    port(i, Failed);
                }
            }
            Event::Expand if !s.attached => {
                if !port(i, Detach).current {
                    continue;
                }
                let after = port(i, Close);
                if !after.current || (!after.committed && !port(i, Activate).current) {
                    continue;
                }
                port(i, Show);
            }
            Event::Expand => continue,
            Event::Remove => {
                // Deletion must not write the pending answer back to the
                // removed conversation, even if cancellation finishes late.
                if port(i, CancelTasks).current {
                    port(i, Drop);
                }
            }
            Event::Shutdown if s.busy => {
                port(i, Stop);
            }
            Event::Shutdown => continue,
        }
    }
    if event == Event::Shutdown {
        // Unwind all network work before returning any pending capture.
        for i in 0..count {
            let s = port(i, Read);
            if s.current && s.attached {
                let after = port(i, Close);
                if after.current && after.attached {
                    port(i, Restore);
                }
            }
        }
    }
    if let Some(i) = first_failure {
        port(i, Show);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use Step::*;
    fn active() -> State {
        State {
            current: true,
            committed: true,
            ok: true,
            ..Default::default()
        }
    }

    #[test]
    fn exit_attempts_the_whole_batch_before_showing_the_first_failure() {
        let mut trace = vec![];
        assert!(!apply(Event::Exit, 4, |i, step| {
            if step != Read {
                trace.push((i, step));
            }
            State {
                unsaved: true,
                busy: i == 1,
                ok: i == 2,
                ..active()
            }
        }));
        assert_eq!(
            trace,
            [
                (0, CancelProgress),
                (0, Write),
                (0, BlockExit),
                (2, CancelProgress),
                (2, Write),
                (2, Saved),
                (3, CancelProgress),
                (3, Write),
                (3, BlockExit),
                (0, Show)
            ]
        );
    }

    #[test]
    fn closing_a_capture_never_reopens_or_restores_it_twice() {
        let mut steps = vec![];
        let mut attached = true;
        let mut callback = |_, step| {
            if step == Close {
                attached = false;
            }
            if step != Read {
                steps.push(step);
            }
            State {
                attached,
                busy: true,
                ..active()
            }
        };
        assert!(apply(Event::Expand, 1, &mut callback));
        assert!(apply(Event::Shutdown, 1, &mut callback));
        assert_eq!(steps, [Stop, Close]);
    }

    #[test]
    fn stale_session_cannot_be_saved_or_activated_after_reentry() {
        for event in [Event::Expand, Event::Save] {
            assert!(apply(event, 1, |_, step| match step {
                Read | Detach => State {
                    committed: event == Event::Save,
                    ..active()
                },
                Close | CancelProgress => State::default(),
                _ => panic!("acted on evicted session"),
            }));
        }
        let mut events = vec![];
        apply(Event::Remove, 1, |_, step| {
            events.push(step);
            active()
        });
        assert_eq!(events, [Read, CancelTasks, Drop]);
    }
}
