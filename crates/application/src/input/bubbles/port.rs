//! The platform owns native handle lifetimes. No AX handle, editor, or borrowed
//! text pointer crosses the application boundary. Publication is synchronous:
//! the platform must call the proof immediately before the OS event.
use super::*;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Selection,
    Check,
    CopyTarget,
    Release,
    Position,
    Shortcut,
    Acquire,
    Retain,
    Inspect,
    Validate,
    Bind,
    After,
    Locate,
    Anchor,
}

#[derive(Default, Clone, Copy)]
pub struct Facts {
    pub pid: i32,
    pub anchor: Rect,
    pub window: Rect,
    pub has_window: bool,
    pub current: bool,
    pub located: bool,
    pub local: bool,
    pub denied: bool,
    pub protected: bool,
}
#[derive(Default)]
pub struct Reading {
    pub generation: i64,
    pub facts: Facts,
    pub app: Option<String>,
    pub bundle: Option<String>,
    pub url: Option<String>,
    pub text: Option<String>,
    pub items: Vec<String>,
    pub image: bool,
    pub rich: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Post {
    Ok,
    Unknown,
    Lost,
    Denied,
    Protected,
    Changed,
}

pub trait TargetPort {
    /// Whether the action panel for this exact frame took focus from the source.
    fn processing_focus(&self, _frame: u64) -> bool {
        false
    }
    /// For Retain, generation is an existing handle; for Acquire/Bind it is the
    /// picker window, which may temporarily become key.
    fn target(&self, op: Op, ticket: u64, generation: i64) -> Option<Reading>;
    fn post(&self, ticket: u64, copy: bool, text: bool, proof: &dyn Fn() -> bool) -> Post;
    /// Restore the previously leased native field while our own picker is
    /// still foreground. Platforms with nonactivating panels need no handoff.
    fn resume(&self, _ticket: u64) -> bool {
        true
    }
    fn read(&self, op: Op, ticket: u64) -> Option<Reading> {
        self.target(op, ticket, 0)
    }
    fn release(&self, ticket: u64) {
        self.read(Op::Release, ticket);
    }
}

#[cfg(test)]
mod tests;
