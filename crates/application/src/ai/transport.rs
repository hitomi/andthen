//! The application owns the connection and its cancellation. Backpressure is
//! bounded even if presentation stalls. No HTTP work runs on the UI thread.
use super::http;
use crate::workspace::jobs::runtime;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::task::AbortHandle;

const CANCELLED: u16 = 12;
const NETWORK: u16 = 10;
type Event = (u16, String);

pub struct Call {
    events: async_channel::Receiver<Event>,
    stopped: Arc<AtomicBool>,
    task: AbortHandle,
}
impl Call {
    pub fn start(url: String, key: String, body: Vec<u8>) -> Option<Self> {
        let runtime = runtime()?;
        let (sender, events) = async_channel::bounded(4);
        let task = runtime
            .spawn(async move {
                let status = http::run(url, key, body, sender.clone()).await;
                let _ = sender.send((status, String::new())).await;
            })
            .abort_handle();
        Some(Self {
            events,
            task,
            stopped: Arc::default(),
        })
    }

    pub fn cancel(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            self.events.close();
            self.task.abort();
        }
    }

    pub fn next(&self) -> impl Future<Output = Event> + Send + 'static {
        let receiver = self.events.clone();
        let stopped = self.stopped.clone();
        async move {
            let event = receiver.recv().await;
            if stopped.load(Ordering::Acquire) {
                (CANCELLED, String::new())
            } else {
                event.unwrap_or((NETWORK, String::new()))
            }
        }
    }
}
impl Drop for Call {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_wakes_pending_pull_and_discards_buffered_data() {
        let io = runtime().unwrap();
        for queued in [false, true] {
            let (sender, events) = async_channel::bounded(1);
            if queued {
                sender.try_send((0, "late".into())).unwrap();
            }
            let task = io.spawn(std::future::pending::<()>()).abort_handle();
            let call = Call {
                events,
                task,
                stopped: Arc::default(),
            };
            let pending = call.next();
            call.cancel();
            call.cancel();
            assert_eq!(io.block_on(pending), (CANCELLED, String::new()));
            assert!(sender.is_closed());
        }
    }
}
