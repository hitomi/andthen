//! Install the native command inbox without starting the user's devices.
//! A later trial can reuse this queue after the previous guard has dropped.
use super::{Connection, HOST, REQUESTS, Request, Windows, deliver_library};
use andthen_application::local::Session;
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

thread_local! {
    static ACTIVE: RefCell<Weak<Connection>> = const { RefCell::new(Weak::new()) };
}

#[must_use]
pub(crate) fn install(session: Session, cx: &gpui::AsyncApp) -> Rc<Connection> {
    assert!(HOST.get().is_none());
    let guard = Rc::new(Connection::trial(session));
    assert!(ACTIVE.replace(Rc::downgrade(&guard)).upgrade().is_none());
    if REQUESTS.get().is_none() {
        let (tx, rx) = async_channel::unbounded();
        assert!(REQUESTS.set(tx).is_ok());
        cx.spawn(async move |cx| {
            let mut windows = Windows::default();
            while let Ok(request) = rx.recv().await {
                if let Request::Library(binding, work) = request
                    && let Some(session) = ACTIVE.with_borrow(Weak::upgrade)
                {
                    deliver_library(Some(&session), &mut windows, binding, *work, cx).await;
                }
            }
        })
        .detach();
    }
    guard
}
