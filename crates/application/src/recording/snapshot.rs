//! A quick still owns its delivery independently from the take and toolbar.
//! Closing preview or stopping the movie cannot cancel an acquired frame.
use std::collections::HashMap;
#[derive(Default)]
pub struct Queue {
    next: u64,
    jobs: HashMap<u64, Action>,
}
wire_event! {
    Input { Request, Acquired, Encoded, Saved, Error, Cancelled, Expired, }
}
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Ignore,
    Acquire,
    Encode,
    Commit,
    Success,
    Failed,
    TimedOut,
}
#[repr(C)]
pub struct Step {
    pub ticket: u64,
    pub action: Action,
    pub timeout_ms: u32,
}
impl Queue {
    pub fn apply(&mut self, mut ticket: u64, input: Input) -> Step {
        let current = self.jobs.get(&ticket).copied();
        let action = match (current, input) {
            (None, Input::Request) if ticket == 0 && self.next < u64::MAX => {
                self.next += 1;
                ticket = self.next;
                Action::Acquire
            }
            (Some(Action::Acquire), Input::Acquired) => Action::Encode,
            (Some(Action::Encode), Input::Encoded) => Action::Commit,
            (Some(Action::Commit), Input::Saved) => Action::Success,
            (Some(Action::Acquire), Input::Expired) => Action::TimedOut,
            (Some(_), Input::Error) => Action::Failed,
            (Some(_), Input::Cancelled) => Action::Ignore,
            _ => {
                return Step {
                    ticket,
                    action: Action::Ignore,
                    timeout_ms: 0,
                };
            }
        };
        match action {
            Action::Acquire | Action::Encode | Action::Commit => {
                self.jobs.insert(ticket, action);
            }
            _ => {
                self.jobs.remove(&ticket);
            }
        }
        Step {
            ticket,
            action,
            timeout_ms: if action == Action::Acquire { 5000 } else { 0 },
        }
    }
}

/// Full resolution still with its native, color-managed thumbnail.
pub struct Still {
    pub png: Vec<u8>,
    pub thumbnail: Vec<u8>,
    pub width: u32,
    pub height: u32,
}
use crate::{
    content::Acquisition, content::Origin, content::Selection, content::access::Intent,
    content::access::Policy, workspace::DesktopWorkspace, workspace::tasks::Error,
    workspace::tasks::Tasks,
};
use std::rc::Rc;

/// The acquisition belongs to the workspace, not to a controller or a movie.
/// The take id is local attribution only. It cannot grant access to a file.
pub struct Frame {
    take: super::control::Active,
    owner: Rc<Tasks>,
    input: Acquisition,
}

#[derive(Clone, Copy)]
pub(crate) struct SnapshotSource {
    pub take: uuid::Uuid,
    pub captured_at_ms: u64,
}

pub struct Acquired {
    source: SnapshotSource,
    owner: Rc<Tasks>,
    input: Acquisition,
}
pub struct Saved {
    pub selection: Selection,
    pub digest: String,
}

fn policy() -> Policy {
    Policy {
        same_library: true,
        current: true,
        authorized: true,
        ..Default::default()
    }
}
impl super::control::Active {
    pub fn request_snapshot(&self) -> Result<Frame, Error> {
        use super::control::Display;
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        if !app.recorder.owns(self)
            || !matches!(self.display(), Display::Preview | Display::Recording { .. })
        {
            return Err(Error::Stale);
        }
        let owner = app.tasks.clone();
        let input = owner
            .reader()?
            .begin(Origin::Snapshot, Intent::Confirm, policy())?;
        Ok(Frame {
            take: self.clone(),
            owner,
            input,
        })
    }
}
impl Frame {
    /// Bind the device receipt to the still-active take before starting
    /// encoding. Neither a later movie nor a new toolbar can supply it.
    pub fn acquired(self) -> Result<Acquired, Error> {
        use super::control::Display;
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        if !Rc::ptr_eq(&app.tasks, &self.owner)
            || !app.recorder.owns(&self.take)
            || !matches!(
                self.take.display(),
                Display::Preview | Display::Recording { .. }
            )
        {
            return Err(Error::Stale);
        }
        let captured_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis()
            .try_into()
            .map_err(|_| Error::Invalid)?;
        Ok(Acquired {
            source: SnapshotSource {
                take: self.take.take_id(),
                captured_at_ms,
            },
            owner: self.owner,
            input: self.input,
        })
    }
}
impl Acquired {
    pub async fn publish(self, still: Still, english: bool) -> Result<Saved, Error> {
        let app = DesktopWorkspace::application()
            .filter(|app| Rc::ptr_eq(&app.tasks, &self.owner))
            .ok_or(Error::Retired)?;
        let task = app.accept_snapshot(self.input, policy(), self.source, still, english)?;
        let receipt = task.ensure().await?;
        Ok(Saved {
            selection: receipt.selection,
            digest: receipt.baseline.image.ok_or(Error::Missing)?,
        })
    }
}
impl Queue {
    pub fn pending(&self) -> usize {
        self.jobs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshot_survives_its_toolbar_while_a_second_preview_times_out() {
        let mut queue = Queue::default();
        let first = queue.apply(0, Input::Request);
        assert_eq!(first.timeout_ms, 5000);
        assert_eq!(
            queue.apply(first.ticket, Input::Acquired).action,
            Action::Encode
        );
        let second = queue.apply(0, Input::Request);
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(
            queue.apply(second.ticket, Input::Expired).action,
            Action::TimedOut
        );
        assert_eq!(
            queue.apply(second.ticket, Input::Acquired).action,
            Action::Ignore
        );
        assert_eq!(
            queue.apply(first.ticket, Input::Encoded).action,
            Action::Commit
        );
        assert_eq!(
            queue.apply(first.ticket, Input::Saved).action,
            Action::Success
        );
        assert_eq!(
            queue.apply(first.ticket, Input::Saved).action,
            Action::Ignore
        );
        assert!(queue.jobs.is_empty());
    }
}
