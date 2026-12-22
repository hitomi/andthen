//! The workspace schedules foreground continuations on the owning GPUI
//! thread. Only explicitly frozen work can cross to the shared I/O runtime.
use std::{cell::RefCell, pin::Pin, sync::OnceLock};
use tokio::runtime::{Builder, Runtime};

pub type Job = Pin<Box<dyn Future<Output = Result<(), String>>>>;
thread_local! {
    static PENDING:RefCell<Option<async_channel::Sender<Job>>>=const{RefCell::new(None)};
}

pub fn bind() -> async_channel::Receiver<Job> {
    let (sender, receiver) = async_channel::unbounded();
    PENDING.replace(Some(sender));
    receiver
}

pub fn shutdown() {
    PENDING.take();
}

pub fn task(job: impl Future<Output = Result<(), String>> + 'static) -> bool {
    // Dropping a rejected job may release a native lease or enqueue cleanup.
    // End the borrow before either can happen.
    let sender = PENDING.with_borrow(Clone::clone);
    sender.is_some_and(|s| s.try_send(Box::pin(job)).is_ok())
}

/// Run a foreground continuation on a host without a GPUI event loop.
/// Graphical hosts poll the same future on their event loop.
pub fn drive(job: Job) -> Result<(), String> {
    runtime()
        .ok_or_else(|| "I/O executor unavailable".to_owned())?
        .block_on(job)
}

pub(crate) fn runtime() -> Option<&'static Runtime> {
    static IO: OnceLock<Option<Runtime>> = OnceLock::new();
    IO.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("AndThen I/O")
            .enable_all()
            .build()
            .ok()
    })
    .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jobs_need_no_ai_presenter_and_stop_accepting_work_after_shutdown() {
        let first = bind();
        assert!(task(async { Ok(()) }));
        let second = bind();
        assert!(first.is_closed());
        assert!(task(async { Err("second".into()) }));
        shutdown();
        assert!(!task(async { Ok(()) }));
        let rt = runtime().unwrap();
        assert_eq!(rt.block_on(first.try_recv().unwrap()), Ok(()));
        assert_eq!(
            rt.block_on(second.try_recv().unwrap()),
            Err("second".into())
        );
    }
}
