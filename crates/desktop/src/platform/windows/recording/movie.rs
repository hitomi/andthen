//! All COM objects, sample buffers and finalization stay on the recording
//! worker. Only a reviewed receipt is handed back to the GPUI thread.
use super::source::Pixels;
use andthen_application::recording::{
    audio::{Packet, RATE},
    output::Folder,
    register::{
        Finalization,
        take::{Audio, AudioTrack, POSTER, PacketClock, Verified, Witness},
    },
    snapshot::Still,
};
use std::{io::Cursor, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{PCWSTR, Result},
};

pub struct Runtime;
impl Runtime {
    pub fn start() -> Option<Self> {
        // SAFETY: every instance is created in a dedicated worker with its
        // own apartment and is dropped there after all media resources.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                CoUninitialize();
                return None;
            }
        }
        Some(Self)
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: matches successful startup on this worker.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}
fn pair(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}
fn format(w: u32, h: u32, compressed: bool) -> Result<IMFMediaType> {
    // SAFETY: all attributes have the documented scalar type.
    unsafe {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        mt.SetGUID(
            &MF_MT_SUBTYPE,
            if compressed {
                &MFVideoFormat_H264
            } else {
                &MFVideoFormat_RGB32
            },
        )?;
        mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mt.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h))?;
        mt.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1))?;
        mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        if compressed {
            mt.SetUINT32(&MF_MT_AVG_BITRATE, (w * h * 5).clamp(2_000_000, 36_000_000))?
        } else {
            mt.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?
        }
        Ok(mt)
    }
}
fn sound(compressed: bool) -> Result<IMFMediaType> {
    // SAFETY: PCM and AAC use the same stereo layout and rate. The AAC
    // encoder requires a supported average byte rate, not a bit count.
    unsafe {
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        mt.SetGUID(
            &MF_MT_SUBTYPE,
            if compressed {
                &MFAudioFormat_AAC
            } else {
                &MFAudioFormat_PCM
            },
        )?;
        mt.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        mt.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        if compressed {
            mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 20_000)?;
            mt.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            mt.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
        } else {
            mt.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            mt.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 4 * RATE)?;
            mt.SetUINT32(&MF_MT_ALL_SAMPLES_INDEPENDENT, 1)?;
        }
        Ok(mt)
    }
}
pub struct Sink {
    writer: IMFSinkWriter,
    stream: IMFByteStream,
    index: u32,
    audio: Option<u32>,
    size: (u32, u32),
    witness: Witness,
    clock: std::cell::Cell<PacketClock>,
}
impl Sink {
    pub fn open(dir: &Folder, path: &Path, p: &Pixels, audible: bool) -> Option<Self> {
        if &Folder::inspect(dir.path().to_owned()).ok()? != dir || path.parent()? != dir.path() {
            return None;
        }
        let url = wide(path);
        let (w, h) = andthen_core::recording::output_pixels(p.width.into(), p.height.into(), false);
        // SAFETY: the sink borrows only COM references and a terminated path.
        // FAIL_IF_EXIST must be used even after adding a random suffix.
        unsafe {
            let file = MFCreateFile(
                MF_ACCESSMODE_WRITE,
                MF_OPENMODE_FAIL_IF_EXIST,
                MF_FILEFLAGS_NONE,
                PCWSTR(url.as_ptr()),
            )
            .ok()?;
            let witness = Witness::open(path.to_owned(), dir)?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).ok()?;
            let attrs = attrs?;
            attrs
                .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
                .ok()?;
            let writer = MFCreateSinkWriterFromURL(PCWSTR::null(), &file, &attrs).ok()?;
            let index = writer.AddStream(&format(w, h, true).ok()?).ok()?;
            let audio = if audible {
                Some(writer.AddStream(&sound(true).ok()?).ok()?)
            } else {
                None
            };
            if let Some(audio) = audio {
                writer
                    .SetInputMediaType(audio, &sound(false).ok()?, None)
                    .ok()?;
            }
            writer
                .SetInputMediaType(index, &format(w, h, false).ok()?, None)
                .ok()?;
            writer.BeginWriting().ok()?;
            Some(Self {
                writer,
                stream: file,
                index,
                audio,
                size: (w, h),
                witness,
                clock: Default::default(),
            })
        }
    }
    pub fn append(&self, p: &Pixels, time: i64, duration: i64) -> Result<()> {
        let (w, h) = self.size;
        let resized;
        let image = if (w, h) == (p.width, p.height) {
            &p.bgra
        } else {
            // Scale oversized captures down to the shared H.264 limit. For
            // odd extents only the right or bottom edge needs cropping.
            let src = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                p.width,
                p.height,
                p.bgra.as_slice(),
            )
            .expect("staging dimensions");
            resized = if w.abs_diff(p.width) <= 1 && h.abs_diff(p.height) <= 1 {
                image::RgbaImage::from_fn(w, h, |x, y| *src.get_pixel(x, y))
            } else {
                image::imageops::resize(&src, w, h, image::imageops::FilterType::Triangle)
            };
            resized.as_raw()
        };
        self.write(self.index, image, time, duration)
    }
    pub fn audio(&self, packet: &Packet) -> Result<()> {
        let index = self.audio.ok_or_else(windows::core::Error::empty)?;
        self.write(index, &packet.pcm, packet.timestamp, packet.duration)
    }
    fn write(&self, index: u32, data_bytes: &[u8], time: i64, duration: i64) -> Result<()> {
        let len = u32::try_from(data_bytes.len()).map_err(|_| windows::core::Error::empty())?;
        // SAFETY: Media Foundation allocates a contiguous buffer of at least
        // len bytes. No pointers escape the balanced Lock/Unlock interval.
        unsafe {
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut data = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(data_bytes.as_ptr(), data, len as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration.max(1))?;
            self.writer.WriteSample(index, &sample)?;
        }
        let mut clock = self.clock.get();
        if index == self.index {
            clock.video(time, duration);
        } else {
            clock.audio(time, duration);
        }
        self.clock.set(clock);
        Ok(())
    }
    pub fn finish(self) -> Option<(Witness, PacketClock)> {
        // SAFETY: finalize before closing the stream or admitting a reader.
        unsafe {
            self.writer.Finalize().ok()?;
            drop(self.writer);
            self.stream.Close().ok()?;
        }
        Some((self.witness, self.clock.get()))
    }
}
pub fn review(
    path: &Path,
    (witness, clock): (Witness, PacketClock),
    interrupted: bool,
) -> Option<(Verified, Audio)> {
    let url = wide(path);
    let mut retry = Finalization::default();
    let mut audio = AudioTrack::Unknown;
    let movie = witness.verify(|| {
        // Use the first decodable frame of the finalized file. A live preview
        // can predate authorization or never reach the muxer.
        let frame = loop {
            if let Ok(frame) = playable(&url, true, 0).or_else(|_| {
                let seek = (clock.video_duration() as f64 * POSTER.fallback) as i64;
                playable(&url, true, seek)
            }) {
                break frame;
            }
            // An unsupported RGB conversion must not strand a playable movie.
            if let Ok(frame) = playable(&url, false, 0) {
                break frame;
            }
            std::thread::sleep(std::time::Duration::from_millis(
                retry.retry_after()?.into(),
            ));
        };
        audio = audio_track(&url, clock.tail_probe()).unwrap_or(AudioTrack::Unknown);
        Some(frame.cover)
    })?;
    Some((movie, clock.assess(audio, interrupted)))
}

fn audio_track(url: &[u16], tail: i64) -> Result<AudioTrack> {
    // SAFETY: this reader and all its samples live on the initialized worker.
    // The adapter writes at most one (mixed) audio stream. Probe even muted
    // takes so an unexpected track is reported by the shared classifier.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None)?;
        let index = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        match reader.GetNativeMediaType(index, 0) {
            Err(e) if e.code() == MF_E_INVALIDSTREAMNUMBER => return Ok(AudioTrack::Missing),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        let inspect = || -> Result<AudioTrack> {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            let raw = MFCreateMediaType()?;
            raw.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            raw.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            reader.SetCurrentMediaType(index, None, &raw)?;
            let (mut start, mut end) = (None, None);
            let mut gap = false;
            let mut sought = false;
            // Verify one decoded packet at the beginning and a bounded tail.
            // Never scan all PCM in a long recording to confirm its duration.
            for _ in 0..128 {
                let mut sample = None;
                let mut flags = 0;
                reader.ReadSample(index, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                    return Ok(AudioTrack::Unreadable);
                }
                if let Some(sample) = sample
                    && sample.GetTotalLength()? > 0
                {
                    let t = sample.GetSampleTime()?;
                    let dt = sample.GetSampleDuration()?;
                    if dt <= 0 {
                        return Ok(AudioTrack::Unreadable);
                    }
                    start.get_or_insert(t);
                    end = t.checked_add(dt);
                    if !sought && tail > 0 {
                        reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &tail.into())?;
                        sought = true;
                        end = None;
                        continue;
                    }
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    if let (Some(start), Some(end)) = (start, end) {
                        return Ok(AudioTrack::Decoded { start, end, gap });
                    }
                    break;
                }
                gap |= end.is_some() && flags & MF_SOURCE_READERF_STREAMTICK.0 as u32 != 0;
            }
            Ok(AudioTrack::Unreadable)
        };
        Ok(inspect().unwrap_or(AudioTrack::Unreadable))
    }
}
use andthen_application::recording::media::playback::Decode;
fn playable(url: &[u16], cover: bool, seek: i64) -> Result<Decode> {
    decode(url, cover, seek, None).map(|(image, _)| image)
}

pub(crate) fn frame(
    path: &str,
    seconds: f64,
    remaining: std::time::Duration,
) -> Option<(Decode, f64)> {
    use std::os::windows::fs::OpenOptionsExt;
    let deadline = std::time::Instant::now().checked_add(remaining)?;
    let _guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(path)
        .ok()?;
    if !_guard.metadata().ok()?.is_file() {
        return None;
    }
    let _runtime = Runtime::start()?;
    let seek = (seconds * 10_000_000.).round() as i64;
    decode(&wide(Path::new(path)), true, seek, Some(deadline)).ok()
}

fn decode(
    url: &[u16],
    cover: bool,
    seek: i64,
    full: Option<std::time::Instant>,
) -> Result<(Decode, f64)> {
    // SAFETY: URL is a terminated UTF-16 buffer live until the reader is
    // released. Requiring an actual decoded sample rejects header-only MP4s.
    unsafe {
        let mut attrs = None;
        if cover {
            MFCreateAttributes(&mut attrs, 1)?;
            attrs
                .as_ref()
                .ok_or_else(windows::core::Error::empty)?
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        }
        let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), attrs.as_ref())?;
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let raw = MFCreateMediaType()?;
        raw.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        raw.SetGUID(
            &MF_MT_SUBTYPE,
            if cover {
                &MFVideoFormat_RGB32
            } else {
                &MFVideoFormat_NV12
            },
        )?;
        reader.SetCurrentMediaType(video, None, &raw)?;
        if seek > 0 {
            reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &seek.into())?;
        }
        // Media Foundation seeks to an earlier keyframe. Advance through
        // preroll until the requested sample, bounded by the review deadline.
        for _ in 0..if full.is_some() { 4096 } else { 16 } {
            if full.is_some_and(|end| std::time::Instant::now() >= end) {
                break;
            }
            let mut sample = None;
            let mut flags = 0;
            reader.ReadSample(video, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            if let Some(sample) = sample
                && sample.GetTotalLength()? > 0
            {
                let time = if full.is_some() {
                    let time = sample.GetSampleTime()?;
                    if time < seek
                        && time.saturating_add(sample.GetSampleDuration().unwrap_or(0)) <= seek
                    {
                        continue;
                    }
                    time as f64 / 10_000_000.
                } else {
                    0.
                };
                let mt = reader.GetCurrentMediaType(video)?;
                let size = mt.GetUINT64(&MF_MT_FRAME_SIZE)?;
                let (w, h) = ((size >> 32) as u32, size as u32);
                if w == 0 || h == 0 || w > 16384 || h > 16384 || w * h > 40_000_000 {
                    return Err(windows::core::Error::empty());
                }
                let cover = if cover {
                    let stride = mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w * 4) as i32;
                    let pitch = stride.unsigned_abs() as usize;
                    let row = w as usize * 4;
                    let buffer = sample.ConvertToContiguousBuffer()?;
                    let (mut ptr, mut len) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut ptr, None, Some(&mut len))?;
                    if ptr.is_null() || pitch < row || pitch * h as usize > len as usize {
                        buffer.Unlock()?;
                        return Err(windows::core::Error::empty());
                    }
                    let mut bgra = vec![0; row * h as usize];
                    for (y, pixels) in bgra.chunks_exact_mut(row).enumerate() {
                        let i = if stride < 0 { h as usize - 1 - y } else { y };
                        std::ptr::copy_nonoverlapping(ptr.add(i * pitch), pixels.as_mut_ptr(), row)
                    }
                    buffer.Unlock()?;
                    let pixels = Pixels {
                        width: w,
                        height: h,
                        bgra,
                    };
                    if full.is_some() {
                        pixels.png()
                    } else {
                        pixels.thumbnail(POSTER.width, POSTER.height)
                    }
                    .ok_or_else(windows::core::Error::empty)?
                } else {
                    Vec::new()
                };
                return Ok((
                    Decode {
                        width: w.into(),
                        height: h.into(),
                        cover,
                    },
                    time,
                ));
            }
            if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
                break;
            }
        }
    }
    Err(windows::core::Error::empty())
}
impl Pixels {
    fn to_image(&self) -> Option<image::DynamicImage> {
        let mut rgb = self.bgra.clone();
        for p in rgb.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255
        }
        Some(image::RgbaImage::from_raw(self.width, self.height, rgb)?.into())
    }
    fn thumbnail(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        let mut png = Cursor::new(vec![]);
        self.to_image()?
            .thumbnail(width.min(self.width), height.min(self.height))
            .write_to(&mut png, image::ImageFormat::Png)
            .ok()?;
        Some(png.into_inner())
    }
    fn png(&self) -> Option<Vec<u8>> {
        let mut png = Cursor::new(vec![]);
        self.to_image()?
            .write_to(&mut png, image::ImageFormat::Png)
            .ok()?;
        Some(png.into_inner())
    }
    pub fn still(&self) -> Option<Still> {
        Some(Still {
            width: self.width,
            height: self.height,
            png: self.png()?,
            thumbnail: self.thumbnail(480, 320)?,
        })
    }
}

pub fn probe(path: &str, cover: bool) -> Option<Decode> {
    let _runtime = Runtime::start()?;
    playable(&wide(Path::new(path)), cover, 0).ok()
}

#[cfg(test)]
#[test]
#[ignore = "Requires Windows Media Foundation H.264 and AAC codecs. No device access."]
fn synthetic_pcm_decodes_and_muted_movie_has_no_audio_stream() {
    let root = std::env::temp_dir().join(format!("AndThen-Audio-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let folder = Folder::inspect(root.clone()).unwrap();
    let _com = Runtime::start().unwrap();
    let pixels = Pixels {
        width: 320,
        height: 240,
        bgra: [80, 140, 230, 255].repeat(320 * 240),
    };
    for enabled in [false, true] {
        let path = root.join(format!("sound-{enabled}.mp4"));
        let sink = Sink::open(&folder, &path, &pixels, enabled).unwrap();
        for frame in 0..30 {
            let timestamp = frame * 10_000_000 / 30;
            let duration = (frame + 1) * 10_000_000 / 30 - timestamp;
            sink.append(&pixels, timestamp, duration).unwrap();
            if enabled {
                let pcm = (0..1600)
                    .flat_map(|i| {
                        let tone = if i % 100 < 50 { 2000_i16 } else { -2000 };
                        tone.to_le_bytes().repeat(2)
                    })
                    .collect();
                sink.audio(&Packet {
                    timestamp,
                    duration,
                    pcm,
                })
                .unwrap();
            }
        }
        let witness = sink.finish().unwrap();
        let (_, audio) = review(&path, witness, false).unwrap();
        let (sample, timestamp) = frame(
            path.to_str().unwrap(),
            0.5,
            std::time::Duration::from_secs(8),
        )
        .unwrap();
        let image = image::load_from_memory(&sample.cover).unwrap();
        assert_eq!(
            (image.width(), image.height()),
            (pixels.width, pixels.height)
        );
        assert!((timestamp - 0.5).abs() < 0.04);
        assert!(audio.warning(enabled, true).is_empty());
        assert!(!audio.warning(!enabled, true).is_empty());
        assert!(
            !probe(path.to_str().unwrap(), true)
                .unwrap()
                .cover
                .is_empty()
        );
    }
    std::fs::remove_dir_all(&root).unwrap();
}
