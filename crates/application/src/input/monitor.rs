//! One clipboard monitor per platform board. Timer ticks, foreground changes,
//! system prompts, our own writes and dedicated copies share the same epoch.
//! Never retain native samples, clipboard bytes or accessibility objects.
mod passive;
pub use super::archive::commit::{Commit, Recognition};
pub use super::archive::port::Port as NativeSnapshot;
use super::copy::{Action, CopyJob, Sample, Transition};
use andthen_core::input::{
    Poll, ReadPolicy,
    clipboard::{self as board, Effect, Observation, Observer, andthen_board_attribution},
    poll,
};
pub use passive::{Board, Capture, Frontmost, Header};
use std::cell::{Cell, RefCell};

pub struct Monitor {
    pub(super) orders: super::archive::order::Orders,
    pub(super) journal: super::journal::Journal,
    pub(super) state: Cell<Observer>,
    owner: RefCell<Option<Vec<u8>>>,
    source: RefCell<Option<passive::Source>>,
    pub(super) protection: RefCell<Option<super::output::Proof>>,
    pub(super) writing: Cell<bool>,
    copy: RefCell<Option<CopyJob>>,
    polling: Cell<bool>,
    activation: Cell<u64>,
    dismiss: Cell<Option<fn()>>,
    pub(super) committed: Cell<Option<fn(Commit)>>,
}

#[repr(C)]
pub struct Status {
    observed: i64,
    epoch: u64,
    pub(super) effect: Effect,
    dismiss: bool,
    busy: bool,
    active: bool,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Source = 1,
    Retry,
    Header,
    Payload,
    Resolve,
    Match,
    Check,
    Publish,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Origin {
    #[default]
    Unknown,
    Excluded,
    Marker,
    Name,
    Document,
}

#[derive(Default)]
#[repr(C)]
pub struct Facts {
    count: i64,
    origin: i32,
    secure: bool,
    allowed: bool,
    empty: bool,
    markers_allowed: bool,
    marker_present: bool,
    marker_valid: bool,
    same_bundle: bool,
    internal: bool,
    has_name: bool,
    text: bool,
    matches: bool,
    save: bool,
    hint: bool,
}

impl Monitor {
    #[cfg(test)]
    pub(crate) fn new(count: i64) -> Self {
        Self::with_orders(count, Default::default())
    }
    pub(crate) fn with_orders(count: i64, orders: super::archive::order::Orders) -> Self {
        Self {
            orders,
            journal: Default::default(),
            state: Cell::new(Observer::new(count)),
            owner: RefCell::default(),
            source: RefCell::default(),
            protection: RefCell::new(Some(super::output::Proof::unknown(count))),
            writing: Cell::default(),
            copy: RefCell::default(),
            polling: Cell::default(),
            activation: Cell::default(),
            dismiss: Cell::default(),
            committed: Cell::default(),
        }
    }

    pub fn on_commit(&self, callback: Option<fn(Commit)>) {
        self.committed.set(callback);
    }

    pub fn on_dismiss(&self, dismiss: Option<fn()>) {
        self.dismiss.set(dismiss);
    }

    /// Resume from the current generation. Never archive pre-consent content.
    pub fn resume(&self, count: i64) {
        self.change(board::RESUME, count, false);
    }

    pub(super) fn own_write(&self, count: i64) {
        self.change(board::WRITE, count, false);
        self.remember(count, Some("AndThen".into()), None);
    }

    pub(super) fn change(&self, op: i32, count: i64, flag: bool) -> Status {
        let transition = board::andthen_board_transition(self.state.get(), op, count, flag);
        let state = transition.state;
        if op == board::WRITE || state.observed() != self.state.get().observed() {
            self.protection.take();
        }
        self.state.set(state);
        if op == board::WRITE
            || self
                .source
                .borrow()
                .as_ref()
                .is_some_and(|s| s.generation != state.observed())
        {
            self.source.take();
        }
        // Focus can change and return inside an AX or pasteboard call.
        if op == board::LEAVE {
            self.activation.set(self.activation.get().wrapping_add(1));
        }
        match op {
            board::LEAVE | board::RESUME | board::WRITE => {
                self.owner.take();
            }
            board::END => {
                self.copy.take();
                if transition.dismiss {
                    self.owner.take();
                }
            }
            _ => (),
        }
        if transition.dismiss
            && let Some(dismiss) = self.dismiss.get()
        {
            dismiss();
        }
        Status {
            observed: state.observed(),
            epoch: state.recording_epoch(),
            effect: transition.effect,
            dismiss: transition.dismiss,
            busy: state.busy(),
            active: state.active_copy(),
        }
    }

    fn tick(
        &self,
        count: i64,
        mut ask: impl FnMut(Step, &mut Facts, &mut Option<Vec<u8>>) -> bool,
    ) {
        if self.writing.get() || self.polling.replace(true) {
            return;
        }
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false)
            }
        }
        let _guard = Guard(&self.polling);
        let event = self.change(board::POLL, count, false);
        let retry = match event.effect {
            Effect::Read => false,
            Effect::Retry => true,
            _ => return,
        };
        let activation = self.activation.get();
        let previous = self.owner.take();
        let mut owner = None;
        let mut facts = Facts {
            count,
            ..Default::default()
        };
        let step = if retry { Step::Retry } else { Step::Source };
        if !ask(step, &mut facts, &mut owner) {
            return;
        }
        let valid = |facts: &Facts| {
            let state = self.state.get();
            self.activation.get() == activation
                && facts.count == count
                && state.observed() == count
                && !state.busy()
                && event.epoch == state.recording_epoch()
        };
        let policy = poll(Poll {
            idle: !self.state.get().busy(),
            changed: !retry,
            retrying: retry,
            same_owner: previous == owner,
            same_epoch: event.epoch == self.state.get().recording_epoch(),
            current: self.activation.get() == activation
                && facts.count == count
                && self.state.get().observed() == count,
            secure: facts.secure,
            excluded: !facts.allowed,
        });
        match policy {
            ReadPolicy::Drop => return,
            ReadPolicy::Mark => {
                facts.origin = Origin::Excluded as i32;
                ask(Step::Publish, &mut facts, &mut owner);
                return;
            }
            ReadPolicy::Read => (),
        }
        if !ask(Step::Header, &mut facts, &mut owner) || !valid(&facts) {
            return;
        }
        if facts.empty {
            if !retry && self.change(board::EMPTY, count, true).effect == Effect::Retry {
                self.owner.replace(owner);
            }
            return;
        }
        if !facts.markers_allowed {
            if facts.marker_valid {
                facts.origin = Origin::Marker as i32;
                ask(Step::Publish, &mut facts, &mut owner);
            }
            return;
        }
        if !ask(Step::Payload, &mut facts, &mut owner) {
            return;
        }
        let policy = |s: &Facts| {
            andthen_board_attribution(Observation {
                current: valid(s),
                allowed: s.allowed,
                markers_allowed: s.markers_allowed,
                marker_present: s.marker_present,
                marker_valid: s.marker_valid,
                same_bundle: s.same_bundle,
                text: s.text,
                internal: s.internal,
            })
        };
        let source = policy(&facts);
        if !source.record {
            return;
        }
        let mut origin = Origin::Unknown;
        if source.resolve_marker {
            if !facts.same_bundle && !ask(Step::Resolve, &mut facts, &mut owner) {
                return;
            }
            origin = Origin::Name;
        }
        if source.match_selection {
            if !ask(Step::Match, &mut facts, &mut owner) {
                return;
            }
            if facts.matches && facts.has_name {
                origin = Origin::Document
            }
        }
        if !ask(Step::Check, &mut facts, &mut owner) {
            return;
        }
        let final_check = policy(&facts);
        if !final_check.record {
            return;
        }
        facts.origin = origin as i32;
        facts.save = true;
        facts.hint = final_check.offer_hint
            && self.change(board::HINT, count, false).effect == Effect::Ready;
        ask(Step::Publish, &mut facts, &mut owner);
    }
}

pub fn andthen_monitor_begin(session: &Monitor, count: i64, epoch: u64, record: bool) -> bool {
    if session.writing.get() || session.change(board::START, count, false).effect != Effect::Ready {
        return false;
    }
    session.copy.replace(Some(CopyJob::begin(epoch, record)));
    true
}

pub fn andthen_monitor_advance(session: &Monitor, sample: Sample) -> Transition {
    let mut copy = session.copy.borrow_mut();
    let Some(job) = copy.as_mut() else {
        return Transition {
            action: Action::Reject,
            delay_millis: 0,
        };
    };
    let mut state = session.state.get();
    let result = job.advance(&mut state, sample);
    session.state.set(state);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use Step::*;

    #[test]
    fn passive_copy_uses_only_authorized_markers_and_matching_document() {
        for (internal, marker, valid, same, allowed, expected) in [
            (
                false,
                false,
                false,
                false,
                true,
                Some((Origin::Document, true)),
            ),
            (
                true,
                true,
                true,
                true,
                true,
                Some((Origin::Document, false)),
            ),
            (
                false,
                true,
                false,
                false,
                true,
                Some((Origin::Unknown, true)),
            ),
            (false, true, true, false, true, Some((Origin::Name, true))),
            (false, true, false, false, false, None),
        ] {
            let session = Monitor::new(1);
            session.change(board::CONFIGURE, 1, true);
            let mut seen = vec![];
            let mut receipt = None;
            session.tick(2, |step, facts, _| {
                seen.push(step);
                match step {
                    Source => {
                        facts.allowed = true;
                        facts.has_name = true
                    }
                    Header => {
                        facts.marker_present = marker;
                        facts.marker_valid = valid;
                        facts.markers_allowed = allowed;
                        facts.same_bundle = same;
                        facts.internal = internal;
                    }
                    Payload => facts.text = true,
                    Match => facts.matches = true,
                    Publish => {
                        assert!(facts.save);
                        receipt = Some((facts.origin, facts.hint));
                    }
                    _ => (),
                }
                true
            });
            assert_eq!(
                receipt,
                expected.map(|(origin, hint)| (origin as i32, hint))
            );
            assert_eq!(seen.contains(&Payload), allowed);
            assert_eq!(seen.contains(&Match), !marker || same);
            assert_eq!(seen.contains(&Resolve), allowed && valid && !same);
            session.tick(2, |_, _, _| panic!("duplicate observation"));
        }
    }

    #[test]
    fn delayed_payload_is_retried_once_only_for_same_owner() {
        for (owner, empty, expected) in [(1, false, true), (2, false, false), (1, true, false)] {
            let session = Monitor::new(1);
            let mut delivered = false;
            session.tick(2, |step, facts, identity| {
                if step == Source {
                    *identity = Some(vec![1]);
                    facts.allowed = true
                }
                if step == Header {
                    facts.empty = true
                }
                true
            });
            session.tick(2, |step, facts, identity| {
                match step {
                    Retry => {
                        *identity = Some(vec![owner]);
                        facts.allowed = true;
                    }
                    Header => {
                        facts.empty = empty;
                        facts.markers_allowed = true;
                    }
                    Publish => delivered = facts.save,
                    _ => (),
                }
                true
            });
            assert_eq!(delivered, expected);
            session.tick(2, |_, _, _| panic!("third read"));
        }
    }

    #[test]
    fn result_writes_suppress_only_the_own_generation_even_when_set_failed() {
        use crate::{
            input::output::{Receipt, Write},
            workspace::Application,
        };
        let app = Application::default();
        let board = app.clipboard(1);
        assert!(matches!(
            app.copy_output("plain", |_| Write::Cleared(2)),
            Receipt::Failed
        ));
        board.tick(2, |_, _, _| panic!("partial write"));
        assert!(andthen_monitor_begin(&board, 2, 0, true));
        assert!(matches!(
            app.copy_output("plain", |_| Write::Published {
                generation: 3,
                application: Some("app.test".into())
            }),
            Receipt::Copied
        ));
        // A simultaneous dedicated copy cannot claim a result as an
        // external selection, even when it has already changed the board.
        let sample = Sample {
            count: 3,
            focused: true,
            ..Default::default()
        };
        assert_eq!(
            andthen_monitor_advance(&board, sample).action,
            Action::Reject
        );
        board.change(board::END, 3, false);
        board.tick(3, |_, _, _| panic!("re-import or hint"));
        let mut observed = false;
        board.tick(4, |step, _, _| {
            observed = step == Source;
            false
        });
        assert!(observed);
    }

    #[test]
    fn nested_changes_do_not_authorize_old_or_own_content() {
        for op in [board::RESUME, board::WRITE, board::LEAVE] {
            let session = Monitor::new(1);
            session.tick(2, |step, facts, _| {
                match step {
                    Source => facts.allowed = true,
                    Header => facts.markers_allowed = true,
                    Payload => facts.text = true,
                    Match => {
                        session.tick(3, |_, _, _| panic!("reentrant timer"));
                        session.change(op, if op == board::WRITE { 3 } else { 2 }, false);
                        facts.matches = true;
                    }
                    Publish => panic!("stale publication"),
                    _ => (),
                }
                true
            });
            if op == board::WRITE {
                session.tick(3, |_, _, _| panic!("own write"))
            }
        }
    }
}
