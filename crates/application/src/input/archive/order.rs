//! The clipboard FIFO and the two deletion surfaces share one workspace
//! boundary. Suspense starts before entering native code and ends only after
//! publication, verified abandonment, or a non-publishing device result.
use super::{Result, commit, port::Observation};
use crate::input::monitor::Monitor;
use andthen_storage::{content::CommitFact, live::Live};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const STALE: i32 = -603;
#[derive(Default, Clone)]
pub(crate) struct Orders {
    state: Arc<Mutex<State>>,
}
#[derive(Default)]
struct State {
    generation: u64,
    #[cfg(test)]
    lose_reply: bool,
    outstanding: usize,
    deleting: bool,
    failed: HashMap<Uuid, (Uuid, Observation)>,
}
impl State {
    fn busy(&self) -> bool {
        self.deleting || self.outstanding != 0 || !self.failed.is_empty()
    }
}

pub(crate) struct Review(Orders, u64);
pub(crate) struct Clearing(Orders);
impl Drop for Clearing {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().deleting = false;
    }
}
impl Review {
    pub(crate) fn begin(&self) -> Result<Clearing> {
        let mut state = self.0.state.lock().map_err(|_| STALE)?;
        if state.busy() || state.generation != self.1 {
            return Err(STALE);
        }
        state.deleting = true;
        Ok(Clearing(self.0.clone()))
    }
}

pub(in crate::input) struct Reservation(Orders);
impl Drop for Reservation {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().outstanding -= 1;
    }
}
impl Reservation {
    /// Only a granted observation advances the revision. A failed device call
    /// can block a concurrent deletion but cannot invalidate a later review.
    pub(in crate::input) fn accepted(self) -> Self {
        let mut state = self.0.state.lock().unwrap();
        state.generation = state
            .generation
            .checked_add(1)
            .expect("history revisions exhausted");
        drop(state);
        self
    }
    pub(super) fn finish(
        self,
        db: &Live,
        mut observation: Observation,
        discard: bool,
    ) -> Result<commit::Commit> {
        let key = observation.key();
        let result = if discard {
            db.commit_fact(key).and_then(|fact| {
                if fact == CommitFact::Uncommitted {
                    db.abandon_publication(key)?;
                }
                Ok(commit::Commit::Saved {
                    history: false,
                    scan: Ok(None),
                })
            })
        } else {
            observation.save(db)
        };
        #[cfg(test)]
        let result =
            if result.is_ok() && std::mem::take(&mut self.0.state.lock().unwrap().lose_reply) {
                Err(-999)
            } else {
                result
            };
        if result.is_err() {
            self.0
                .state
                .lock()
                .unwrap()
                .failed
                .insert(key, (Uuid::new_v4(), observation));
        }
        result
    }
}

impl Orders {
    #[cfg(test)]
    pub(super) fn lose_next_reply(&self) {
        self.state.lock().unwrap().lose_reply = true;
    }
    pub(crate) fn busy(&self) -> bool {
        self.state.lock().unwrap().busy()
    }
    pub(crate) fn review(&self) -> Result<Review> {
        let state = self.state.lock().map_err(|_| STALE)?;
        if state.busy() {
            return Err(STALE);
        }
        Ok(Review(self.clone(), state.generation))
    }
    pub(in crate::input) fn reserve(&self) -> Result<Reservation> {
        let mut state = self.state.lock().map_err(|_| STALE)?;
        if state.deleting {
            return Err(STALE);
        }
        state.outstanding += 1;
        Ok(Reservation(self.clone()))
    }
    pub(crate) fn pending(&self) -> Vec<(Uuid, Uuid)> {
        self.state
            .lock()
            .unwrap()
            .failed
            .iter()
            .map(|(id, (token, _))| (*id, *token))
            .collect()
    }
    pub(crate) fn repair(
        &self,
        monitor: &Monitor,
        live: Arc<Live>,
        key: Uuid,
        token: Uuid,
        discard: bool,
    ) -> Result<()> {
        let (hold, observation) = {
            let mut state = self.state.lock().map_err(|_| STALE)?;
            if state.deleting {
                return Err(STALE);
            }
            let (current, observation) = state.failed.get_mut(&key).ok_or(STALE)?;
            if *current != token {
                return Err(STALE);
            }
            if !discard {
                observation.authorize(monitor)?;
            }
            let (_, observation) = state.failed.remove(&key).ok_or(STALE)?;
            state.outstanding += 1;
            (Reservation(self.clone()), observation)
        };
        commit::submit(monitor, live, move |db| {
            hold.finish(db, observation, discard)
        });
        Ok(())
    }
}

use crate::workspace::tasks::{Pending, Tasks, runtime::Actions};
pub(crate) static REPAIR: Actions = Actions {
    label: (
        "已复制，历史登记失败。重试仅补记这次复制。",
        "Copied. Retry adds this event to history without copying again.",
    ),
    retry: Some(|owner, item, _| repair_event(owner, item, false).map(|()| None)),
    abandon: Some(|owner, item| repair_event(owner, item, true)),
    folder: false,
};
impl Orders {
    pub(crate) fn append_pending(&self, owner: &Tasks, out: &mut Vec<Pending>) {
        out.extend(
            self.pending()
                .into_iter()
                .map(|(key, token)| Pending::new(owner, key, token, &REPAIR)),
        );
    }
}
fn repair_event(
    owner: &Tasks,
    item: Pending,
    discard: bool,
) -> std::result::Result<(), crate::workspace::tasks::Error> {
    use crate::workspace::{DesktopWorkspace, tasks::Error};
    let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
    if !std::ptr::eq(owner, app.tasks.as_ref()) {
        return Err(Error::Stale);
    }
    owner.history.repair(
        &app.clipboard(0),
        owner.live.get().ok_or(Error::Retired)?.clone(),
        item.key,
        item.token,
        discard,
    )?;
    Ok(())
}
