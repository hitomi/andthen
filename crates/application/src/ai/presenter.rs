//! A typed, synchronous handoff from the workspace to its GPUI presenter.
//! The presenter consumes the staged source before another gesture can run.
use std::{cell::Cell, collections::HashMap};
use uuid::Uuid;

pub struct Request {
    pub ticket: Uuid,
    pub template: Option<Uuid>,
    pub arguments: Option<HashMap<String, String>>,
    pub offer: bool,
    pub mounted: Option<async_channel::Sender<()>>,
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
    present(Request {
        ticket,
        template,
        arguments,
        offer,
        mounted: None,
    })
}

pub fn open_observed(
    ticket: Uuid,
    template: Option<Uuid>,
    arguments: Option<HashMap<String, String>>,
    offer: bool,
    sender: async_channel::Sender<()>,
) -> bool {
    present(Request {
        ticket,
        template,
        arguments,
        offer,
        mounted: Some(sender),
    })
}

fn present(request: Request) -> bool {
    PRESENT.get().is_some_and(|ui| (ui.open)(request))
}
