use super::{Event, post};
use crate::platform::video::{self, Bound, Engine};
use andthen_application::{
    pins::registry::managed::Movie,
    recording::media::playback::{Action, Head, Result},
};
use std::cell::RefCell;
pub(super) use video::check;

pub(super) struct Device {
    token: u64,
    engine: RefCell<Option<Engine>>,
}
impl Device {
    pub fn new(_: &gpui::Window, token: u64, _: &Movie) -> Option<Self> {
        Some(Self {
            token,
            engine: Default::default(),
        })
    }
    pub fn reset(&self) {
        self.engine.take();
    }
    pub fn open(&self, bound: Bound, head: Head, cx: &mut gpui::AsyncApp) -> Result<()> {
        let token = self.token;
        let engine = Engine::open(bound, head, false, cx, move |state, _| {
            match state {
                Ok(t) => post(Event::Media(token, t, String::new())),
                Err(reason) => post(Event::Media(token, Default::default(), reason.into())),
            };
        })?;
        self.engine.replace(Some(engine));
        Ok(())
    }
    pub fn control(&self, action: Action) {
        if let Some(e) = self.engine.borrow().as_ref() {
            e.control(action)
        }
    }
    pub fn frame_ready(&self) -> bool {
        self.engine
            .borrow()
            .as_ref()
            .is_some_and(Engine::frame_ready)
    }
    pub fn present(&self, visible: bool) {
        if let Some(e) = self.engine.borrow().as_ref() {
            e.present(visible)
        }
    }
    pub(super) fn plane(&self) -> Option<gpui::Entity<video::Plane>> {
        self.engine.borrow().as_ref().map(Engine::plane)
    }
}
