//! Validate the media timeline and boundary payloads before admitting a
//! recording. Native decoders supply borrowed segment lists and PCM facts;
//! no asset, task, or decoder handle survives an inspection call.
use super::Audio;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Stamp {
    value: i64,
    scale: i32,
}

impl Stamp {
    // Never round through seconds. Even the largest legal timestamp times
    // a 32-bit timescale and a millisecond denominator fits in i128.
    fn difference(self, rhs: Self) -> (i128, i128) {
        let (a, b) = (i128::from(self.scale), i128::from(rhs.scale));
        (
            i128::from(self.value) * b - i128::from(rhs.value) * a,
            a * b,
        )
    }
    fn synchronized(self, other: Self) -> bool {
        let (delta, denominator) = self.difference(other);
        delta.abs() * 4 <= denominator
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Span {
    start: Stamp,
    end: Stamp,
}
impl Span {
    fn usable(self) -> bool {
        self.start.scale > 0 && self.end.scale > 0 && self.end.difference(self.start).0 > 0
    }
    fn overlaps(self, other: Self) -> bool {
        self.usable()
            && self.end.difference(other.start).0 > 0
            && other.end.difference(self.start).0 > 0
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Edit {
    range: Span,
    empty: bool,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Track {
    range: Span,
    boundary_ms: i32,
    valid: bool,
    gap: bool,
    decoded: bool,
}

pub fn track(timing: Span, enabled: bool, playable: bool, audio: bool, segments: &[Edit]) -> Track {
    let fallback = Track {
        range: timing,
        ..Default::default()
    };
    if !enabled || !playable || (audio && !timing.usable()) {
        return fallback;
    }
    let Some(first) = segments.iter().find(|e| !e.empty) else {
        return fallback;
    };
    let Some(last) = segments.iter().rfind(|e| !e.empty) else {
        return fallback;
    };
    let range = Span {
        start: first.range.start,
        end: last.range.end,
    };
    if !range.usable() {
        return fallback;
    }
    let (length, units) = range.end.difference(range.start);
    Track {
        range,
        // Probe the complete short track once or two small boundary windows.
        boundary_ms: if audio && length * 10 > units { 100 } else { 0 },
        valid: true,
        gap: audio && segments.iter().any(|s| s.empty && s.range.overlaps(range)),
        decoded: false,
    }
}

/// Packet sinks expose one interleaved audio track. Keep only timing facts
/// from accepted packets and confirm both boundaries from the finalized file.
/// All Media Foundation timestamps use 100 ns ticks.
#[derive(Default, Clone, Copy)]
pub struct PacketClock {
    video_end: i64,
    audio_end: Option<i64>,
    gap: bool,
}

pub enum AudioTrack {
    Missing,
    Unknown,
    Unreadable,
    Decoded { start: i64, end: i64, gap: bool },
}

impl PacketClock {
    pub fn video(&mut self, timestamp: i64, duration: i64) {
        self.video_end = timestamp.saturating_add(duration);
    }

    pub fn audio(&mut self, timestamp: i64, duration: i64) {
        self.gap |= self.audio_end.is_some_and(|end| timestamp > end);
        self.audio_end = Some(timestamp.saturating_add(duration));
    }

    pub fn video_duration(self) -> i64 {
        self.video_end
    }

    pub fn tail_probe(self) -> i64 {
        self.audio_end
            .unwrap_or(self.video_end)
            .saturating_sub(1_000_000)
            .max(0)
    }

    pub fn assess(self, evidence: AudioTrack, interrupted: bool) -> Audio {
        let tick = |value| Stamp {
            value,
            scale: 10_000_000,
        };
        let video = Span {
            start: tick(0),
            end: tick(self.video_end),
        };
        let track = match evidence {
            AudioTrack::Missing => return assess(video, !interrupted, &[]),
            AudioTrack::Unknown => return assess(video, false, &[]),
            AudioTrack::Unreadable => Track::default(),
            AudioTrack::Decoded { start, end, gap } => {
                let range = Span {
                    start: tick(start),
                    end: tick(end),
                };
                Track {
                    range,
                    valid: range.usable(),
                    decoded: true,
                    gap: self.gap || gap,
                    ..Default::default()
                }
            }
        };
        assess(video, !interrupted, &[track])
    }
}

pub fn assess(video: Span, loaded: bool, audio: &[Track]) -> Audio {
    let unavailable = !loaded || audio.iter().any(|t| !t.valid || (!t.gap && !t.decoded));
    Audio {
        tracks: audio.len(),
        mixed: None,
        unavailable,
        gap: !unavailable && audio.iter().any(|t| t.gap),
        synchronized: video.usable()
            && audio.iter().all(|t| {
                t.range.usable()
                    && t.range.start.synchronized(video.start)
                    && t.range.end.synchronized(video.end)
            }),
    }
}

/// The primary seek is the first playable frame. The alternate seek uses
/// this fraction of the active video track, never a capture preview.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Poster {
    pub width: u32,
    pub height: u32,
    pub fallback: f64,
}

pub const POSTER: Poster = Poster {
    width: 760,
    height: 500,
    fallback: 0.5,
};

#[cfg(all(test, unix))]
pub(super) fn intact() -> (Span, Track) {
    let range = Span {
        start: Stamp { value: 0, scale: 1 },
        end: Stamp { value: 2, scale: 1 },
    };
    (
        range,
        Track {
            range,
            valid: true,
            decoded: true,
            ..Default::default()
        },
    )
}

#[repr(C)]
pub struct Sample {
    file: i64,
    offset: i64,
    length: i64,
    bytes: usize,
    header: usize,
}
impl Sample {
    pub fn valid(&self, mut read: impl FnMut(usize, &mut [u8]) -> bool) -> bool {
        if self.file <= 0
            || (self.offset != -1
                && (self.offset < 0
                    || self.offset > self.file
                    || self.length < 0
                    || self.length > self.file - self.offset))
        {
            return false;
        }
        // Codecs without a NAL header need only the storage extent check.
        let width = self.header;
        if width == 0 {
            return true;
        }
        if width > 4 || self.bytes == 0 || self.bytes as u64 > self.file as u64 {
            return false;
        }
        let mut start = 0;
        while start < self.bytes {
            let mut prefix = [0; 4];
            if width > self.bytes - start || !read(start, &mut prefix[4 - width..]) {
                return false;
            }
            let length = u32::from_be_bytes(prefix) as usize;
            start += width;
            if length == 0 || length > self.bytes - start {
                return false;
            }
            start += length;
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn span(start: i64, end: i64) -> Span {
        Span {
            start: Stamp {
                value: start,
                scale: 1000,
            },
            end: Stamp {
                value: end,
                scale: 1000,
            },
        }
    }
    fn edit(start: i64, end: i64, empty: bool) -> Edit {
        Edit {
            range: span(start, end),
            empty,
        }
    }
    #[test]
    fn packet_clocks_and_native_edits_share_the_same_warning_rules() {
        let mut clock = PacketClock::default();
        clock.video(0, 10_000_000);
        clock.audio(0, 5_000_000);
        let evidence = |end| AudioTrack::Decoded {
            start: 0,
            end,
            gap: false,
        };
        use andthen_core::recording::Sound;
        assert_eq!(clock.tail_probe(), 4_000_000);
        let normal = clock.assess(evidence(10_000_000), false);
        assert!(matches!(normal.assessment(true), Sound::Ok));
        assert!(matches!(normal.assessment(false), Sound::Unexpected));
        let mismatch = clock.assess(evidence(6_000_000), false);
        assert!(matches!(mismatch.assessment(true), Sound::OutOfSync));
        assert!(!mismatch.warning(true, true).is_empty());
        assert!(matches!(
            clock.assess(AudioTrack::Missing, false).assessment(true),
            Sound::Absent
        ));
        assert!(matches!(
            clock.assess(AudioTrack::Unknown, false).assessment(false),
            Sound::Unknown
        ));
        assert!(matches!(
            clock.assess(AudioTrack::Unreadable, false).assessment(true),
            Sound::Unreadable
        ));
        clock.audio(5_000_001, 4_999_999);
        assert!(matches!(
            clock.assess(evidence(10_000_000), false).assessment(true),
            Sound::Gap
        ));
        assert!(matches!(
            clock.assess(evidence(10_000_000), true).assessment(true),
            Sound::Unreadable
        ));
    }
    #[test]
    fn ignores_empty_leading_edits_but_detects_even_one_missing_interior_tick() {
        let edits = [
            edit(0, 10, true),
            edit(10, 99, false),
            edit(99, 100, true),
            edit(100, 990, false),
            edit(990, 1000, true),
        ];
        let video = track(Span::default(), true, true, false, &edits);
        let gap = track(span(0, 1000), true, true, true, &edits);
        assert!(video.valid && !video.gap && gap.gap);
        assert_eq!(gap.range, span(10, 990));
        assert_eq!(gap.boundary_ms, 100);
        let mut short = track(span(0, 99), true, true, true, &edits[..2]);
        assert_eq!(short.boundary_ms, 0);
        assert!(!short.gap);
        short.decoded = true;
        assert!(assess(video.range, true, &[short, gap]).gap);
        assert!(!track(span(0, 1000), false, true, false, &edits).valid);
        assert!(assess(video.range, true, &[Track::default()]).unavailable);
        assert!(assess(video.range, false, &[]).unavailable);
        assert!(!assess(video.range, true, &[]).unavailable);
    }
    #[test]
    fn one_aac_track_needs_evidence_for_both_requested_sources() {
        use super::super::{Contributions, Options};
        let options = Options {
            system: true,
            microphone: true,
            ..Default::default()
        };
        let video = span(0, 1000);
        let track = Track {
            range: video,
            valid: true,
            decoded: true,
            ..Default::default()
        };
        let single = || assess(video, true, &[track]);
        assert!(!single().selected_warning(options, true).is_empty());
        assert!(
            assess(video, true, &[track, track])
                .selected_warning(options, true)
                .is_empty()
        );
        let mixed = |microphone| {
            single().with_mix(Contributions {
                system: true,
                microphone,
            })
        };
        assert!(!mixed(false).selected_warning(options, false).is_empty());
        assert!(mixed(true).selected_warning(options, true).is_empty());
    }
    #[test]
    fn synchronization_uses_exact_clock_units_at_both_boundaries() {
        let video = Span {
            start: Stamp {
                value: 3,
                scale: 10,
            },
            end: Stamp {
                value: 13,
                scale: 10,
            },
        };
        let checked = |range| {
            assess(
                video,
                true,
                &[Track {
                    range,
                    valid: true,
                    decoded: true,
                    ..Default::default()
                }],
            )
            .synchronized
        };
        assert!(checked(span(550, 1550)));
        assert!(!checked(span(551, 1550)));
        assert!(!checked(span(550, 1551)));
        assert!(!checked(Span::default()));
    }
    #[test]
    fn rejects_incomplete_payloads_invalid_extents_and_short_headers_without_overflow() {
        let valid = |data: &[u8], width, offset| {
            Sample {
                file: 64,
                offset,
                length: 7,
                bytes: data.len(),
                header: width,
            }
            .valid(|start, buf| {
                buf.copy_from_slice(&data[start..start + buf.len()]);
                true
            })
        };
        assert!(valid(&[0, 2, 1, 2, 0, 1, 2], 2, 57));
        assert!(!valid(&[0, 2, 1, 2, 0, 1], 2, 57));
        assert!(!valid(&[0, 0], 2, 0));
        assert!(!valid(&[0], 4, 0));
        assert!(valid(&[], 0, -1));
        assert!(!valid(&[], 0, i64::MAX));
        assert!(!valid(&[], 0, 58));
    }
}
