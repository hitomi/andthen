//! Staging is synchronous. Only a matching first frame can consume the
//! original admission. Dropping a request releases both it and the source.
use super::service::Book;
use crate::workspace::{Application, DesktopWorkspace};
use std::{
    cell::Cell,
    collections::HashMap,
    rc::{Rc, Weak},
};
use uuid::Uuid;

pub struct Request {
    pub ticket: Uuid,
    pub template: Option<Uuid>,
    pub arguments: Option<HashMap<String, String>>,
    pub offer: bool,
    pub mount: Mount,
}

type Acceptance = Box<dyn FnOnce(&Application) -> bool>;

#[must_use]
pub struct Mount {
    owner: Weak<Application>,
    ticket: Uuid,
    settings: isize,
    accept: Option<Acceptance>,
}

impl Mount {
    pub fn presented(mut self, key: u64, epoch: u64) -> bool {
        let Some(app) = DesktopWorkspace::application() else {
            return false;
        };
        self.owner.ptr_eq(&Rc::downgrade(&app))
            && app.tasks.check_open().is_ok()
            && Book::desktop().is_some_and(|book| book.revision() == self.settings)
            && app.conversations.matches_frame(key, self.ticket, epoch)
            && self.accept.take().is_some_and(|accept| accept(&app))
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if self.accept.is_some()
            && let Some(app) = self.owner.upgrade()
        {
            app.conversations.take_images(self.ticket);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Present {
    pub dismiss: fn(),
    pub open: fn(Request) -> bool,
}

pub(crate) fn dismiss() {
    if let Some(ui) = PRESENT.get() {
        (ui.dismiss)();
    }
}

thread_local! {static PRESENT:Cell<Option<Present>>=const{Cell::new(None)};}

pub fn install(present: Option<Present>) {
    PRESENT.set(present);
}

pub fn open(
    ticket: Uuid,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer: bool,
) -> bool {
    open_checked(ticket, template, arguments, offer, |_| true)
}

pub fn open_observed(
    ticket: Uuid,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer: bool,
    sender: async_channel::Sender<()>,
) -> bool {
    open_checked(ticket, template, arguments, offer, move |_| {
        sender.try_send(()).is_ok()
    })
}

pub(crate) fn open_checked(
    ticket: Uuid,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer: bool,
    accept: impl FnOnce(&Application) -> bool + 'static,
) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let Some(book) = Book::desktop() else {
        app.conversations.take_images(ticket);
        return false;
    };
    let request = Request {
        ticket,
        template,
        arguments,
        offer,
        mount: Mount {
            owner: Rc::downgrade(&app),
            ticket,
            settings: book.revision(),
            accept: Some(Box::new(accept)),
        },
    };
    PRESENT.get().is_some_and(|ui| (ui.open)(request))
}
