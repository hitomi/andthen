//! A delete suspends temporary aliases before entering the storage
//! transaction. Only the exact committed position can invalidate a lease.
use super::*;
use andthen_storage::content::OutputState;

pub(crate) struct Deletion {
    owner: Rc<Tasks>,
    positions: Vec<(Uuid, usize)>,
    ids: Vec<Uuid>,
}
impl Tasks {
    pub(crate) fn before_delete(self: &Rc<Self>, ids: &[Uuid]) -> Result<Deletion, Error> {
        self.check_open()?;
        let live = self.live.get().ok_or(Error::Retired)?;
        let positions = live.deletion_positions(ids)?;
        let mut ids = ids.to_vec();
        for &(key, position) in &positions {
            if let OutputState::Available(reference) = live.output_state(key, position)? {
                ids.push(reference.id());
            }
        }
        ids.sort_unstable();
        ids.dedup();
        self.content.suspend_records(&ids)?;
        let mut holds = self.deleting.borrow_mut();
        for &(key, position) in &positions {
            *holds.entry((key, position)).or_default() += 1;
            self.suspend_output(key, position);
        }
        Ok(Deletion {
            owner: self.clone(),
            positions,
            ids,
        })
    }

    /// Reconcile after a transaction, a lost callback or reconnect. A
    /// partial receipt settles the obligation without returning a subset.
    pub fn reconcile(&self) -> Result<(), Error> {
        self.drain();
        let live = self.live.get().ok_or(Error::Retired)?;
        self.content.reconcile_records(live)?;
        let unresolved = self.uncertain.borrow().iter().copied().collect::<Vec<_>>();
        for (key, position) in unresolved {
            if self.deleting.borrow().contains_key(&(key, position)) {
                continue;
            }
            let state = live.output_state(key, position)?;
            self.resolve_output(key, position, state == OutputState::Deleted);
            self.uncertain.borrow_mut().remove(&(key, position));
        }
        self.deliveries.borrow_mut().forget_deleted();
        let work = self
            .executions
            .borrow()
            .iter()
            .filter_map(|(&id, e)| {
                if matches!(e.state, State::PendingSave(_)) {
                    Some((id, e.sequence, e.publication.current()?))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for (id, sequence, save) in work {
            let Some(state) = save.resolve(live, &self.content)? else {
                continue;
            };
            let mut entries = self.executions.borrow_mut();
            if let Some(entry) = entries.get_mut(&id)
                && entry.sequence == sequence
            {
                entry.publication.release();

                entry.state = state;
                entry.sequence += 1;
                if entry.disposable() {
                    entries.remove(&id);
                }
                self.mailbox.notify();
            }
        }
        Ok(())
    }
}
impl Drop for Deletion {
    fn drop(&mut self) {
        self.owner.content.release_records(&self.ids);
        for pos in self.positions.drain(..) {
            let mut holds = self.owner.deleting.borrow_mut();
            let count = holds.get_mut(&pos).expect("reserved by this deletion");
            *count -= 1;
            if *count == 0 {
                holds.remove(&pos);
                self.owner.uncertain.borrow_mut().insert(pos);
            }
        }
        // Failed reads keep the aliases suspended and the close vote busy.
        let _ = self.owner.reconcile();
    }
}
