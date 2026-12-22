//! Pinned playback has one lifetime and one playhead per overlay. Only the
//! output plane, decode backend and device controls depend on the platform.
use super::{Event, post};
use andthen_application::{pins::registry::managed::Movie, recording::media::playback::Sample};
use std::cell::{Cell, RefCell};

#[cfg(target_os = "macos")]
#[path = "macos_player.rs"]
mod device;
#[cfg(windows)]
#[path = "windows_player.rs"]
mod device;

pub(super) type Time = Sample;
pub(super) struct Player {
    token: u64,
    device: device::Device,
    source: Movie,
    loading: Cell<bool>,
    pub state: Cell<Time>,
    pub issue: RefCell<String>,
}
impl Player {
    pub fn new(w: &gpui::Window, token: u64, reference: Movie) -> Option<Self> {
        let device = device::Device::new(w, token, &reference)?;
        post(Event::VerifyMovie(token));
        Some(Self {
            token,
            device,
            source: reference,
            loading: Default::default(),
            state: Default::default(),
            issue: Default::default(),
        })
    }
    pub fn control(&self, op: &str, value: &str) {
        if op == "retry" {
            if !self.issue.borrow().is_empty() {
                post(Event::VerifyMovie(self.token));
            }
            return;
        }
        let sample = self.state.get();
        if self.loading.get() || sample.duration <= 0. || sample.interrupted {
            return;
        }
        let command = match op {
            "play" => "player.play",
            "loop" => "player.loop",
            "mute" => "player.mute",
            "seek" => "player.seek",
            _ => return,
        };
        self.device.control(sample.transport(command, value))
    }
    pub fn frame_ready(&self) -> bool {
        self.state.get().duration > 0.
            && self.issue.borrow().is_empty()
            && self.device.frame_ready()
    }
    #[cfg(target_os = "macos")]
    pub fn layout(&self, placement: Option<(andthen_core::Rect, f64)>) {
        self.device.layout(placement);
    }
    pub fn present(&self, visible: bool) {
        self.device.present(visible)
    }
    #[cfg(windows)]
    pub(super) fn plane(&self) -> Option<gpui::Entity<crate::platform::video::Plane>> {
        self.device.plane()
    }
}
pub(super) fn verify(token: u64, cx: &mut gpui::AsyncApp) {
    let Some(d) = super::get(token) else { return };
    let Some(player) = d.player.get() else { return };
    if player.loading.replace(true) {
        return;
    }
    player.device.reset();
    post(Event::Media(token, Time::default(), String::new()));
    // Validate the exact identity bound to this plane. A retry restores the
    // newest playhead without authorizing a different source file.
    let job = player.source.restore(crate::english());
    cx.spawn(async move |cx| {
        let checked = device::check(job, cx).await;
        let Some(d) = super::get(token) else { return };
        let Some(player) = d.player.get() else { return };
        player.loading.set(false);
        let result = checked.and_then(|bound| {
            let movie = super::pins::movie(&d.owner)
                .filter(|movie| movie.path() == player.source.path())
                .ok_or_else(crate::playback::unavailable)?;
            player.device.open(bound, movie.head(), cx)
        });
        if let Err(reason) = result {
            post(Event::Media(token, Time::default(), reason.into()));
        }
    })
    .detach();
}
