//! Mix fixed-rate stereo on the video clock. Device timestamps and sink
//! durations are in 100 ns units. Never concatenate two asynchronous inputs:
//! gaps (including an idle loopback device) must stay silent.
use super::Options;
use std::collections::VecDeque;

pub const RATE: u32 = 48_000;
const TICKS: i64 = 10_000_000;
const CHUNK: i64 = RATE as i64 / 50;
const MAX_AHEAD: i64 = RATE as i64 * 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    System,
    Microphone,
}

pub struct Packet {
    pub timestamp: i64,
    pub duration: i64,
    pub pcm: Vec<u8>,
}

/// Evidence that packets from each selected input contributed to the
/// emitted interval. Padding synthesized by the mixer cannot set either bit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contributions {
    pub system: bool,
    pub microphone: bool,
}

pub struct Mixer {
    options: Options,
    queue: VecDeque<[i32; 2]>,
    next: [i64; 2],
    first: [Option<i64>; 2],
    position: i64,
}
fn sample(t: i64) -> i64 {
    t.saturating_mul(i64::from(RATE)) / TICKS
}
fn clock(n: i64) -> i64 {
    n.saturating_mul(TICKS) / i64::from(RATE)
}

impl Mixer {
    pub fn new(options: Options) -> Option<Self> {
        (options.system || options.microphone).then(|| Self {
            options,
            queue: VecDeque::new(),
            next: [0; 2],
            first: [None; 2],
            position: 0,
        })
    }
    pub fn sources(&self) -> impl Iterator<Item = Source> {
        [
            self.options.system.then_some(Source::System),
            self.options.microphone.then_some(Source::Microphone),
        ]
        .into_iter()
        .flatten()
    }

    /// A silent packet has the same duration as an ordinary one, even when
    /// the platform supplies no readable pointer.
    pub fn push(&mut self, source: Source, start: i64, frames: u32, bytes: Option<&[u8]>) -> bool {
        let index = match source {
            Source::System if self.options.system => 0,
            Source::Microphone if self.options.microphone => 1,
            _ => return false,
        };
        if i64::from(frames) > MAX_AHEAD || bytes.is_some_and(|b| b.len() != frames as usize * 4) {
            return false;
        }
        let mut first = sample(start);
        let previous = self.next[index];
        // Keep adjacent packets contiguous in spite of small QPC jitter.
        // Larger discontinuities align to the device timestamp to avoid drift.
        if previous != 0 && first.abs_diff(previous) <= 96 {
            first = previous;
        }
        let end = first + i64::from(frames);
        if end > self.position + MAX_AHEAD {
            return false;
        }
        self.next[index] = end.max(previous);
        let begin = first.max(self.position).max(previous);
        if end <= begin {
            return true;
        }
        self.first[index].get_or_insert(begin);
        let Some(data) = bytes else {
            return true;
        };
        let offset = (begin - self.position) as usize;
        if (end - self.position) as usize > self.queue.len() {
            self.queue.resize((end - self.position) as usize, [0; 2]);
        }
        let input = &data[((begin - first) * 4) as usize..];
        for (output, pair) in self
            .queue
            .iter_mut()
            .skip(offset)
            .zip(input.as_chunks::<4>().0)
        {
            output[0] += i32::from(i16::from_le_bytes([pair[0], pair[1]]));
            output[1] += i32::from(i16::from_le_bytes([pair[2], pair[3]]));
        }
        true
    }
    pub fn contributions(&self) -> Contributions {
        let [system, microphone] = self
            .first
            .map(|first| first.is_some_and(|t| t < self.position));
        Contributions { system, microphone }
    }
    /// Drain up to a common watermark. A small lead lets the other device
    /// contribute its corresponding samples. Finalization drains the tail.
    pub fn take(&mut self, elapsed: i64, finalizing: bool) -> Option<Packet> {
        let mut remaining = sample(elapsed) - self.position;
        if !finalizing {
            remaining -= CHUNK * 4;
            if remaining < CHUNK {
                return None;
            }
        }
        if remaining <= 0 {
            return None;
        }
        let count = remaining.min(CHUNK);
        let timestamp = clock(self.position);
        let divisor = if self.options.microphone && self.options.system {
            2
        } else {
            1
        };
        let mut pcm = Vec::with_capacity(count as usize * 4);
        for _ in 0..count {
            for channel in self.queue.pop_front().unwrap_or_default() {
                pcm.extend_from_slice(&((channel / divisor) as i16).to_le_bytes());
            }
        }
        self.position += count;
        Some(Packet {
            timestamp,
            duration: clock(self.position) - timestamp,
            pcm,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consent_independently_selects_devices_and_muted_allocates_nothing() {
        assert!(Mixer::new(Options::default()).is_none());
        for (system, microphone, source) in [
            (true, false, Source::System),
            (false, true, Source::Microphone),
        ] {
            let mut m = Mixer::new(Options {
                system,
                microphone,
                ..Options::default()
            })
            .unwrap();
            assert_eq!(m.sources().collect::<Vec<_>>(), vec![source]);
            assert!(!m.push(
                if system {
                    Source::Microphone
                } else {
                    Source::System
                },
                0,
                1,
                None
            ));
            let stereo = [0, 128, 255, 127];
            assert!(m.push(source, 0, 1, Some(&stereo)));
            assert_eq!(m.take(209, true).unwrap().pcm, stereo);
        }
    }
    #[test]
    fn delayed_packets_mix_into_the_same_interval_with_silent_gaps_and_no_overflow() {
        let mut m = Mixer::new(Options {
            system: true,
            microphone: true,
            ..Options::default()
        })
        .unwrap();
        let stereo = [0, 128, 255, 127];
        assert!(m.push(Source::Microphone, 100_000, 480, Some(&stereo.repeat(480))));
        assert!(m.push(Source::System, 0, 960, Some(&stereo.repeat(960))));
        assert!(m.take(200_000, false).is_none());
        let a = m.take(1_000_000, false).unwrap();
        assert_eq!(a.timestamp, 0);
        assert_eq!(a.duration, 200_000);
        assert_eq!(&a.pcm[..4], &[0, 192, 255, 63]);
        assert_eq!(&a.pcm[480 * 4..], &stereo.repeat(480));
        assert!(m.push(Source::System, 0, 960, Some(&stereo.repeat(960))));
        let tail = m.take(300_000, true).unwrap();
        assert_eq!(tail.timestamp, a.duration);
        assert_eq!(tail.duration, 100_000);
        assert_eq!(tail.pcm, vec![0; 480 * 4]);
        assert!(m.take(300_000, true).is_none());
    }
    #[test]
    fn silence_from_a_device_counts_but_stale_and_padded_packets_do_not() {
        let mut mix = Mixer::new(Options {
            system: true,
            microphone: true,
            ..Default::default()
        })
        .unwrap();
        assert!(mix.push(Source::System, 0, 480, None));
        assert!(mix.push(Source::Microphone, 400_000, 480, None));
        assert_eq!(mix.contributions(), Contributions::default());
        mix.take(200_000, true).unwrap();
        assert_eq!(
            mix.contributions(),
            Contributions {
                system: true,
                microphone: false
            }
        );
        assert!(mix.push(Source::Microphone, 0, 1, None));
        mix.take(400_000, true).unwrap();
        assert!(!mix.contributions().microphone);
        mix.take(500_000, true).unwrap();
        assert!(mix.contributions().microphone);
    }
    #[test]
    fn never_allocates_for_corrupt_timestamps_and_delayed_clock_does_not_rewind() {
        let mut m = Mixer::new(Options {
            system: true,
            ..Options::default()
        })
        .unwrap();
        assert!(!m.push(Source::System, i64::MAX, 48, None));
        assert!(!m.push(Source::System, 0, u32::MAX, None));
        assert!(!m.push(Source::System, 0, 3, Some(&[0; 4])));
        assert!(m.push(Source::System, -10_000, 96, Some(&[1; 384])));
        assert_eq!(m.take(10_000, true).unwrap().pcm, [1; 192]);
        assert!(m.take(4_999, true).is_none());
    }
}
