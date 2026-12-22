//! Decoder-independent handling of a verified file. The device can report
//! readiness more than once and end notifications can arrive after a pause.
use super::{Action, Head, Sample};

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Adjust {
    pub seek: Option<f64>,
    pub play: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Transport {
    startup: Option<(f64, bool)>,
}
impl Transport {
    pub fn open(head: &Head, autoplay: bool) -> Self {
        Self {
            startup: Some((head.seconds, autoplay)),
        }
    }

    /// A user command received while opening supersedes the pending restore.
    pub fn command(&mut self, action: &Action) {
        if let Some((seconds, play)) = &mut self.startup {
            match action {
                Action::Pause => *play = false,
                Action::Resume { rewind } => {
                    *play = true;
                    if *rewind {
                        *seconds = 0.
                    }
                }
                Action::Seek(value) => *seconds = *value,
                _ => (),
            }
        }
    }
    /// Called only after the platform has a ready item. A corrupt duration
    /// is terminal. Never issue play again in response to a late end event.
    pub fn update(
        &mut self,
        sample: Sample,
        ended: bool,
        advancing: bool,
    ) -> Option<(Sample, Adjust)> {
        if sample.interrupted || !sample.duration.is_finite() || sample.duration <= 0. {
            return None;
        }
        let mut sample = sample;
        sample.seconds = if sample.seconds.is_finite() {
            sample.seconds.clamp(0., sample.duration)
        } else {
            0.
        };
        let adjustment = if let Some((value, play)) = self.startup.take() {
            Adjust {
                seek: (value.is_finite() && value > 0.).then(|| value.min(sample.duration)),
                play,
            }
        } else if ended && sample.looping && sample.playing && advancing {
            Adjust {
                seek: Some(0.),
                play: false,
            }
        } else {
            Adjust::default()
        };
        Some((sample, adjustment))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ready() -> Sample {
        Sample {
            duration: 5.,
            seconds: 2.,
            playing: true,
            looping: true,
            ..Default::default()
        }
    }
    #[test]
    fn restore_once_per_open_and_explicit_controls_win() {
        let mut t = Transport::open(
            &Head {
                seconds: 42.,
                ..Default::default()
            },
            true,
        );
        t.command(&Action::Pause);
        assert_eq!(
            t.update(ready(), false, false).unwrap().1,
            Adjust {
                seek: Some(5.),
                play: false
            }
        );
        assert_eq!(
            t.update(ready(), false, false).unwrap().1,
            Adjust::default()
        );
        let mut t = Transport::open(&Head::default(), false);
        t.command(&Action::Resume { rewind: false });
        t.command(&Action::Seek(2.25));
        assert_eq!(
            t.update(ready(), false, false).unwrap().1,
            Adjust {
                seek: Some(2.25),
                play: true
            }
        );
    }
    #[test]
    fn late_end_neither_resumes_paused_media_nor_rewinds_a_stopped_loop() {
        let mut t = Transport::default();
        for (sample, advancing) in [
            (
                Sample {
                    playing: false,
                    ..ready()
                },
                true,
            ),
            (
                Sample {
                    looping: false,
                    ..ready()
                },
                true,
            ),
            (ready(), false),
        ] {
            assert_eq!(
                t.update(sample, true, advancing).unwrap().1,
                Adjust::default()
            );
        }
        assert_eq!(
            t.update(ready(), true, true).unwrap().1,
            Adjust {
                seek: Some(0.),
                play: false
            }
        );
    }
    #[test]
    fn bad_duration_and_failed_decoders_cannot_restore() {
        let mut t = Transport::open(&Head::default(), true);
        for sample in [
            Sample {
                interrupted: true,
                ..ready()
            },
            Sample::default(),
            Sample {
                duration: f64::NAN,
                ..ready()
            },
        ] {
            assert!(t.update(sample, false, false).is_none());
        }
        let (sample, action) = t
            .update(
                Sample {
                    seconds: f64::NAN,
                    ..ready()
                },
                false,
                false,
            )
            .unwrap();
        assert_eq!(sample.seconds, 0.);
        assert!(action.play);
    }
}
