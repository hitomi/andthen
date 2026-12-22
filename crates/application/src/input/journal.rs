//! Copies, mask lookups and explicit barriers share a FIFO. A lookup must
//! observe earlier writes, including merges of protection from duplicate
//! images. Notification and OCR are allowed only after a durable write.
use super::monitor::Monitor;
use std::{
    cell::{Cell, RefCell},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Work = Box<dyn FnOnce() + Send>;
#[derive(Default)]
pub(super) struct Journal {
    sender: RefCell<Option<mpsc::Sender<Work>>>,
    interrupted: Cell<bool>,
}

impl Journal {
    pub(super) fn submit(&self, job: impl FnOnce() + Send + 'static) {
        let mut work: Work = Box::new(job);
        if let Some(tx) = self.sender.borrow().as_ref() {
            match tx.send(work) {
                Ok(()) => return,
                Err(err) => {
                    // Restart for this observation, but still warn about the
                    // old worker's unacknowledged writes on the next vote.
                    self.interrupted.set(true);
                    work = err.0;
                }
            }
        }
        self.sender.take();
        // Lazy start. The worker owns no reference to the monitor or sender,
        // and drains all accepted observations before shutdown.
        let (tx, rx) = mpsc::channel::<Work>();
        if thread::Builder::new()
            .name("AndThen clipboard".into())
            .spawn(move || {
                for task in rx {
                    task();
                }
            })
            .is_ok()
        {
            match tx.send(work) {
                Ok(()) => {
                    self.sender.replace(Some(tx));
                    return;
                }
                Err(err) => work = err.0,
            }
        }
        // A failed thread launch must not lose an observation or strand a
        // suspended caller. No existing worker remains at this point.
        work()
    }

    // Keep a slow queue in order, but retire a disconnected worker. A
    // retry after reporting the interruption must not wait on it forever.
    fn barrier(&self, limit: std::time::Duration) -> Result<(), RecvTimeoutError> {
        if self.interrupted.take() {
            return Err(RecvTimeoutError::Disconnected);
        }
        let Some(sender) = self.sender.borrow().clone() else {
            return Ok(());
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let result = sender
            .send(Box::new(move || {
                let _ = tx.send(());
            }))
            .map_err(|_| RecvTimeoutError::Disconnected)
            .and_then(|()| rx.recv_timeout(limit));
        if result == Err(RecvTimeoutError::Disconnected) {
            self.sender.take();
        }
        result
    }

    fn flush(&self) -> Result<(), RecvTimeoutError> {
        self.barrier(std::time::Duration::from_millis(120))
    }
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Record {
    pub(super) id: [u8; 16],
    pub(super) stamp: f64,
}

impl Record {
    pub(super) fn now() -> Self {
        Self {
            id: Uuid::new_v4().into_bytes(),
            stamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs_f64()
                - 978_307_200.,
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
enum Step {
    Files = 2,
    Image,
    Append,
    Index,
    Failure,
}

#[cfg(test)]
fn publish(image: bool, files: bool, mut issue: impl FnMut(Step) -> bool) {
    use Step::*;
    if (files && !issue(Files)) || !issue(if image { Image } else { Append }) {
        issue(Failure);
    } else if image {
        issue(Index);
    }
}

impl Monitor {
    pub(crate) fn flush(&self) -> Result<(), RecvTimeoutError> {
        self.journal.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookup_and_shutdown_do_not_overtake_a_copy() {
        let journal = Journal::default();
        let (tx, rx) = mpsc::channel();
        for n in 0..3 {
            let out = tx.clone();
            journal.submit(move || out.send(n).unwrap());
        }
        journal.flush().unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 1, 2]);
        journal.submit(move || tx.send(3).unwrap());
        journal.flush().unwrap();
        assert_eq!(rx.try_recv(), Ok(3));
    }

    #[test]
    fn a_delayed_observation_vetoes_exit_and_stays_ahead_of_new_items() {
        let journal = Journal::default();
        let (resume, blocked) = mpsc::channel();
        let (tx, order) = mpsc::channel();
        let first = tx.clone();
        journal.submit(move || {
            blocked.recv().unwrap();
            first.send(1).unwrap();
        });
        assert_eq!(
            journal.barrier(std::time::Duration::ZERO),
            Err(RecvTimeoutError::Timeout)
        );
        journal.submit(move || tx.send(2).unwrap());
        resume.send(()).unwrap();
        journal.barrier(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(order.try_iter().collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn lost_worker_vetoes_once_before_or_after_accepting_a_barrier() {
        let journal = Journal::default();
        let (tx, rx) = mpsc::channel();
        journal.sender.replace(Some(tx));
        drop(rx);
        assert_eq!(journal.flush(), Err(RecvTimeoutError::Disconnected));
        journal.flush().unwrap();

        let (tx, rx) = mpsc::channel();
        journal.sender.replace(Some(tx));
        let worker = thread::spawn(move || drop(rx.recv().unwrap()));
        assert_eq!(
            journal.barrier(std::time::Duration::from_secs(5)),
            Err(RecvTimeoutError::Disconnected)
        );
        worker.join().unwrap();
        journal.flush().unwrap();
    }

    #[test]
    fn automatic_restart_cannot_hide_an_interrupted_write() {
        let journal = Journal::default();
        let (tx, rx) = mpsc::channel();
        journal.sender.replace(Some(tx));
        drop(rx);
        let (tx, observed) = mpsc::channel();
        journal.submit(move || tx.send(1).unwrap());
        assert_eq!(journal.flush(), Err(RecvTimeoutError::Disconnected));
        journal.barrier(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(observed.try_recv(), Ok(1));
    }

    #[test]
    fn only_committed_images_start_recognition() {
        use Step::*;
        for (image, files, fail, expected) in [
            (false, true, Some(Files), vec![Files, Failure]),
            (false, true, None, vec![Files, Append]),
            (true, false, None, vec![Image, Index]),
            (true, false, Some(Image), vec![Image, Failure]),
        ] {
            let mut seen = vec![];
            publish(image, files, |step| {
                seen.push(step);
                Some(step) != fail
            });
            assert_eq!(seen, expected);
        }
    }
}
