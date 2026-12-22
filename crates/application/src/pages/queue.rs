//! A library window needs only the latest pending read. Never hold the queue
//! lock during a read or while releasing the adapter captured by a closure.
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Queue {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    worker: bool,
    shutdown: bool,
    running: Option<Arc<AtomicBool>>,
    pending: Option<Job>,
}

struct Job {
    submitted: Instant,
    delay: Duration,
    work: Box<dyn FnOnce(Arc<AtomicBool>) + Send>,
}

impl State {
    fn interrupt(&self) {
        if let Some(flag) = &self.running {
            flag.store(true, Ordering::Release);
        }
    }
}

impl Queue {
    /// Delay is measured from submission, including time consumed by an older
    /// read winding down. A failed spawn leaves the queue available for retry.
    pub fn submit(
        &self,
        delay: Duration,
        work: impl FnOnce(Arc<AtomicBool>) + Send + 'static,
    ) -> bool {
        let mut state = self.shared.state.lock().unwrap();
        if !state.worker {
            let shared = self.shared.clone();
            if thread::Builder::new()
                .name("AndThen query".into())
                .spawn(move || shared.run())
                .is_err()
            {
                drop(state);
                return false;
            }
            state.worker = true;
        }
        state.interrupt();
        let previous = state.pending.replace(Job {
            submitted: Instant::now(),
            delay,
            work: Box::new(work),
        });
        drop(state);
        self.shared.wake.notify_one();
        drop(previous);
        true
    }

    pub fn cancel(&self) {
        let mut state = self.shared.state.lock().unwrap();
        state.interrupt();
        let previous = state.pending.take();
        drop(state);
        self.shared.wake.notify_one();
        drop(previous);
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.interrupt();
        state.shutdown = true;
        drop(state);
        // The worker releases any pending adapter. Do not wait on the UI
        // thread for an outstanding SQLite call or a captured destructor.
        self.shared.wake.notify_one();
    }
}

impl Shared {
    fn run(&self) {
        // Reuse the worker across short bursts of typing and pagination.
        const IDLE: Duration = Duration::from_secs(2);
        let mut state = self.state.lock().unwrap();
        loop {
            if state.shutdown {
                let unused = state.pending.take();
                drop(state);
                drop(unused);
                return;
            }
            let Some(next) = &state.pending else {
                let (guard, timeout) = self.wake.wait_timeout(state, IDLE).unwrap();
                state = guard;
                if timeout.timed_out() && state.pending.is_none() {
                    // Publish the exit while holding the same mutex submit
                    // uses to decide whether it must launch a new worker.
                    state.worker = false;
                    return;
                }
                continue;
            };
            let wait = next.delay.saturating_sub(next.submitted.elapsed());
            if !wait.is_zero() {
                // Bound the OS timeout even for an arbitrarily large delay.
                state = self
                    .wake
                    .wait_timeout(state, wait.min(Duration::from_secs(3600)))
                    .unwrap()
                    .0;
                continue;
            }
            let job = state.pending.take().unwrap();
            let cancelled = Arc::new(AtomicBool::new(false));
            state.running = Some(cancelled.clone());
            drop(state);
            // An unwinding adapter must not strand a later submission behind
            // a dead worker. No job-local state is reused across requests.
            let _ = catch_unwind(AssertUnwindSafe(|| (job.work)(cancelled)));
            state = self.state.lock().unwrap();
            state.running = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver, Sender};

    const LIMIT: Duration = Duration::from_secs(5);

    fn wait<T>(rx: &Receiver<T>) -> T {
        rx.recv_timeout(LIMIT).expect("worker did not respond")
    }

    // Gate the active read on a channel rather than relying on sleeps or
    // assuming the worker has reached a particular instruction by a deadline.
    fn gated(queue: &Queue) -> (Sender<()>, Arc<AtomicBool>, thread::ThreadId) {
        let (started, ready) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        assert!(queue.submit(Duration::ZERO, move |flag| {
            started.send((flag, thread::current().id())).unwrap();
            wait(&gate);
        }));
        let (flag, id) = wait(&ready);
        (release, flag, id)
    }

    struct Probe(Arc<Shared>, Sender<bool>);
    impl Drop for Probe {
        fn drop(&mut self) {
            let _ = self.1.send(self.0.state.try_lock().is_ok());
        }
    }

    #[test]
    fn newest_request_interrupts_active_read_and_releases_replaced_adapter_unlocked() {
        let queue = Queue::default();
        let (release, active, worker) = gated(&queue);
        let (freed, dropped) = mpsc::channel();
        let probe = Probe(queue.shared.clone(), freed);
        let (ran, finished) = mpsc::channel();
        let old = ran.clone();
        assert!(queue.submit(Duration::ZERO, move |_| {
            drop(probe);
            old.send(None).unwrap();
        }));
        assert!(active.load(Ordering::Acquire));
        assert!(queue.submit(Duration::ZERO, move |flag| {
            ran.send(Some((thread::current().id(), flag.load(Ordering::Acquire))))
                .unwrap();
        }));
        assert!(wait(&dropped));
        release.send(()).unwrap();
        assert_eq!(wait(&finished), Some((worker, false)));
    }

    #[test]
    fn cancel_removes_pending_read_and_replacement_bypasses_long_delay() {
        let queue = Queue::default();
        let (release, active, _) = gated(&queue);
        queue.cancel();
        assert!(active.load(Ordering::Acquire));
        let (old, dropped) = mpsc::channel();
        assert!(queue.submit(Duration::ZERO, move |_| old.send(()).unwrap()));
        queue.cancel();
        assert_eq!(
            dropped.recv_timeout(LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        release.send(()).unwrap();
        let (ran, result) = mpsc::channel();
        let delayed = ran.clone();
        assert!(queue.submit(Duration::MAX, move |_| delayed.send(false).unwrap()));
        assert!(queue.submit(Duration::ZERO, move |_| ran.send(true).unwrap()));
        assert!(wait(&result));
    }

    #[test]
    fn dropping_a_window_returns_before_its_active_read_and_abandons_the_next_one() {
        let queue = Queue::default();
        let (release, active, _) = gated(&queue);
        let (pending, result) = mpsc::channel();
        assert!(queue.submit(Duration::ZERO, move |_| pending.send(()).unwrap()));
        drop(queue);
        assert!(active.load(Ordering::Acquire));
        release.send(()).unwrap();
        assert_eq!(
            result.recv_timeout(LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
