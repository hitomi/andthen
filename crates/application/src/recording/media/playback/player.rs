//! Playback controls operate on the current decoder sample, never on a
//! potentially delayed UI snapshot. Files remain usable only through a lease.
use super::{Arc, File, Job, Lease, Result};
use crate::content::{Retention, Selected};
use std::rc::Rc;

/// The pause command belongs to the sampled decoder instance. It stays
/// on the UI thread while the reviewed file is checked on a worker.
#[derive(Clone)]
pub struct Handoff {
    pub(crate) file: File,
    pub(crate) head: super::Head,
    pub(crate) pause: Rc<dyn Fn()>,
}
pub type ActivePlayer = fn(&Selected) -> Option<Handoff>;

impl crate::workspace::tasks::Tasks {
    pub fn install_player(&self, player: ActivePlayer) {
        self.player.set(Some(player));
    }
}

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub playing: bool,
    pub muted: bool,
    pub looping: bool,
    pub seconds: f64,
    pub duration: f64,
    pub interrupted: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Access {
    Pin,
    Open,
    Reveal,
}

pub enum Action {
    None,
    Load(bool),
    Pause,
    Resume { rewind: bool },
    Mute(bool),
    Loop(bool),
    Seek(f64),
    Close,
    Relink,
    Access(Access, Job),
    Unavailable,
}

impl Sample {
    pub fn transport(self, op: &str, value: &str) -> Action {
        match op {
            "player.play" | "player.toggle" if self.playing => Action::Pause,
            "player.play" | "player.toggle" => Action::Resume {
                rewind: self.duration > 0. && self.seconds >= self.duration - 0.01,
            },
            "player.mute" => Action::Mute(!self.muted),
            "player.loop" => Action::Loop(!self.looping),
            "player.seek" if self.duration.is_finite() && self.duration > 0. => value
                .parse::<f64>()
                .ok()
                .filter(|t| t.is_finite())
                .map(|t| Action::Seek(t.clamp(0., self.duration)))
                .unwrap_or(Action::None),
            _ => Action::None,
        }
    }
}

pub struct Player {
    pub target: Arc<Lease>,
    pub busy: bool,
    file: Option<File>,
    loading: bool,
    pending_pin: bool,
    issue: Option<&'static str>,
}
impl Player {
    pub fn handoff(
        &self,
        selected: &Selected,
        sample: Sample,
        pause: Rc<dyn Fn()>,
    ) -> Option<Handoff> {
        let target = &self.target;
        let same = if target.recording() {
            selected.reference().id() == target.id()
                && selected.reference().version() == target.source.version.try_into().ok()
        } else {
            selected.event() == target.event && selected.member() == Some(0)
        };
        if selected.retention() != Retention::Library
            || !same
            || !target.current()
            || sample.interrupted
            || !sample.seconds.is_finite()
            || sample.seconds < 0.
        {
            return None;
        }
        Some(Handoff {
            file: self.file.clone()?,
            head: sample.into(),
            pause,
        })
    }
    pub fn new(target: Arc<Lease>) -> Self {
        Self {
            target,
            busy: false,
            file: None,
            loading: true,
            pending_pin: false,
            issue: None,
        }
    }
    pub fn issue(&self) -> Option<&'static str> {
        self.issue
    }
    pub fn fail(&mut self, reason: &'static str) {
        self.loading = false;
        self.busy = false;
        self.file = None;
        self.pending_pin = false;
        self.issue = Some(reason);
    }
    pub fn loaded(&mut self, file: Result<File>) -> Result<(&str, bool)> {
        self.loading = false;
        match file {
            Ok(file) => Ok((
                self.file.insert(file).path(),
                std::mem::take(&mut self.pending_pin),
            )),
            Err(reason) => {
                self.fail(reason);
                Err(reason)
            }
        }
    }
    pub fn command(&mut self, op: &str, value: &str, av: Sample, en: bool) -> Action {
        if op == "player.close" {
            return Action::Close;
        }
        if self.busy {
            return Action::None;
        }
        if op == "player.retry" || (op == "player.play" && (self.file.is_none() || av.interrupted))
        {
            return Action::Load(op == "player.play");
        }
        if op == "player.relink" && self.target.recording() {
            self.busy = true;
            return Action::Relink;
        }
        let access = match op {
            "player.pin" if self.loading => {
                self.pending_pin = true;
                return Action::None;
            }
            "player.pin" => Access::Pin,
            "player.open" => Access::Open,
            "player.finder" => Access::Reveal,
            _ if self.file.is_some() && !av.interrupted => return av.transport(op, value),
            _ => return Action::None,
        };
        if av.interrupted && access != Access::Reveal {
            return Action::Unavailable;
        }
        let job = match self.file.as_ref() {
            Some(file) => file.verify(en),
            None if access == Access::Reveal => Job::reveal(self.target.clone(), en),
            None => return Action::Unavailable,
        };
        self.busy = true;
        Action::Access(access, job)
    }
}

impl From<Sample> for super::Head {
    fn from(sample: Sample) -> Self {
        Self {
            seconds: sample.seconds,
            muted: sample.muted,
            looping: sample.looping,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playback_toggles_from_the_decoder_and_seeks_only_inside_the_movie() {
        let mut sample = Sample {
            playing: true,
            duration: 4.,
            seconds: 4.,
            ..Default::default()
        };
        assert!(matches!(sample.transport("player.play", ""), Action::Pause));
        sample.playing = false;
        assert!(matches!(
            sample.transport("player.toggle", ""),
            Action::Resume { rewind: true }
        ));
        assert!(matches!(
            sample.transport("player.seek", "-1"),
            Action::Seek(0.)
        ));
        assert!(matches!(
            sample.transport("player.seek", "5"),
            Action::Seek(4.)
        ));
        assert!(matches!(
            sample.transport("player.seek", "NaN"),
            Action::None
        ));
        assert!(matches!(
            sample.transport("player.seek", "inf"),
            Action::None
        ));
        assert!(matches!(
            sample.transport("player.mute", ""),
            Action::Mute(true)
        ));
        assert!(matches!(
            sample.transport("player.loop", ""),
            Action::Loop(true)
        ));
    }
}
