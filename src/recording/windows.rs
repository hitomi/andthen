use super::{CreateFile, Event, Options, Region};
use anyhow::{Context as _, Result, bail, ensure};
use async_channel::Sender;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{Media::MediaFoundation::*, System::Com::*},
    core::{HSTRING, Interface},
};
use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl},
    monitor::Monitor,
    settings::*,
};
use windows_capture_d3d::Win32::Graphics::{Direct3D11::*, Dxgi::Common::*};

const TICKS_PER_SECOND: u64 = 10_000_000;

pub(super) struct Recorder {
    stop: mpsc::Sender<()>,
}

impl Recorder {
    pub(super) async fn start(
        display: u64,
        region: Region,
        path: PathBuf,
        options: Options,
        notify: Sender<Event>,
    ) -> Result<Self> {
        let monitor = Monitor::from_raw_hmonitor(display as _);
        region.check_bounds(monitor.width()?, monitor.height()?)?;
        let interval = Duration::from_secs(1) / options.fps;
        let settings = Settings::new(
            monitor,
            if options.show_cursor {
                CursorCaptureSettings::WithCursor
            } else {
                CursorCaptureSettings::WithoutCursor
            },
            DrawBorderSettings::Default,
            SecondaryWindowSettings::Default,
            if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
                MinimumUpdateIntervalSettings::Custom(interval)
            } else {
                MinimumUpdateIntervalSettings::Default
            },
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            region,
        );
        let (stop, stopped) = mpsc::channel();
        std::thread::Builder::new().spawn(move || {
            let mut created = false;
            let mut first = None;
            let result = with_media_foundation(|| {
                ensure!(!notify.is_closed(), "Recording cancelled");
                let file = unsafe {
                    MFCreateFile(
                        MF_ACCESSMODE_READWRITE,
                        MF_OPENMODE_FAIL_IF_EXIST,
                        MF_FILEFLAGS_NONE,
                        &HSTRING::from(path.as_path()),
                    )
                    .context(CreateFile)?
                };
                created = true;
                with_writer(&file, region, options.fps, |writer| {
                    ensure!(!notify.is_closed(), "Recording cancelled");
                    let capture = Capture::start_free_threaded(settings)?;
                    let encoded = encode(&capture, writer, interval, &notify, stopped, &mut first);
                    if let Err(error) = &encoded {
                        let _ = notify.try_send(Event::Stopping(Some(error.to_string())));
                    }
                    if let Err(error) = capture.stop() {
                        let _ = notify.try_send(Event::Stopping(Some(error.to_string())));
                    }
                    if first.is_none() {
                        encoded?;
                        bail!("Recording cancelled");
                    }
                    Ok(())
                })
            });
            if created && first.is_none() {
                let _ = std::fs::remove_file(path);
            }
            let _ = notify.try_send(Event::Finished(result));
        })?;
        Ok(Self { stop })
    }

    pub(super) fn stop(&self) {
        let _ = self.stop.send(());
    }
}

// Windows may stop delivering frames when the desktop is static. Sample the
// latest crop independently, without queuing stale frames behind the encoder.
fn encode(
    capture: &CaptureControl<Capture, anyhow::Error>,
    writer: &IMFSinkWriter,
    interval: Duration,
    notify: &Sender<Event>,
    stopped: mpsc::Receiver<()>,
    first: &mut Option<Instant>,
) -> Result<()> {
    let frames = capture.callback();
    loop {
        ensure!(!notify.is_closed(), "Recording cancelled");
        ensure!(!capture.is_finished(), "Display capture ended");
        let now = Instant::now();
        let elapsed = now.duration_since(first.unwrap_or(now));
        let sample = frames.lock().sample(elapsed, interval)?;
        if let Some(sample) = sample {
            unsafe { writer.WriteSample(0, &sample)? };
            if first.is_none() {
                *first = Some(now);
                ensure!(
                    notify.try_send(Event::Started).is_ok(),
                    "Recording cancelled"
                );
            }
        }
        let wait = interval.saturating_sub(now.elapsed());
        if !matches!(
            stopped.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            return Ok(());
        }
    }
}

struct Capture {
    region: Region,
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    pixels: Vec<u8>,
    pending: bool,
}

impl GraphicsCaptureApiHandler for Capture {
    type Flags = Region;
    type Error = anyhow::Error;

    fn new(ctx: Context<Region>) -> Result<Self> {
        let region = ctx.flags;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: region.width,
            Height: region.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        // The session supplies both the device and the BGRA8 source textures.
        unsafe { ctx.device.CreateTexture2D(&desc, None, Some(&mut staging)) }?;
        Ok(Self {
            region,
            context: ctx.device_context,
            staging: staging.context("Missing capture staging texture")?,
            pixels: Vec::new(),
            pending: false,
        })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<()> {
        let r = self.region;
        r.check_bounds(frame.width(), frame.height())?;
        // Older Windows versions cannot throttle the capture session itself.
        if self.pending {
            return Ok(());
        }
        let area = D3D11_BOX {
            left: r.x,
            top: r.y,
            front: 0,
            right: r.x + r.width,
            bottom: r.y + r.height,
            back: 1,
        };
        let stride = r.width * 4;
        // Keep a failed first copy from making an empty frame look ready.
        let mut pixels = std::mem::take(&mut self.pixels);
        pixels.resize(stride as usize * r.height as usize, 0);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // Only this serialized callback uses the context. The checked crop fits
        // the staging texture, which stays mapped until the row copy finishes.
        unsafe {
            self.context.CopySubresourceRegion(
                &self.staging,
                0,
                0,
                0,
                0,
                frame.as_raw_texture(),
                0,
                Some(&area),
            );
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            if mapped.pData.is_null() || !(stride..=i32::MAX as u32).contains(&mapped.RowPitch) {
                self.context.Unmap(&self.staging, 0);
                bail!("Invalid capture texture mapping");
            }
            let copied = MFCopyImage(
                pixels.as_mut_ptr(),
                stride as i32,
                mapped.pData.cast(),
                mapped.RowPitch as i32,
                stride,
                r.height,
            );
            self.context.Unmap(&self.staging, 0);
            copied?;
        }
        self.pixels = pixels;
        self.pending = true;
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        bail!("Recorded display was disconnected")
    }
}

fn with_media_foundation<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let result = MFStartup(MF_VERSION, MFSTARTUP_LITE).map(|_| {
            let result = run();
            let _ = MFShutdown();
            result
        });
        CoUninitialize();
        result?
    }
}

fn with_writer<T>(
    file: &IMFByteStream,
    region: Region,
    fps: u32,
    run: impl FnOnce(&IMFSinkWriter) -> Result<T>,
) -> Result<T> {
    unsafe {
        let output = MFCreateMediaType()?;
        let input = MFCreateMediaType()?;
        for format in [&output, &input] {
            format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            format.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            format.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(region.width) << 32) | u64::from(region.height),
            )?;
            format.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
            format.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        }
        output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, 12_000_000)?;
        input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, region.width * 4)?;

        // Request a keyframe every second so the sink can publish short fragments.
        let mut settings = None;
        MFCreateAttributes(&mut settings, 1)?;
        let settings = settings.context("Missing encoder settings")?;
        settings.SetUINT32(&CODECAPI_AVEncMPVGOPSize, fps)?;
        let sink = MFCreateFMPEG4MediaSink(file, &output, None)?;
        let result = (|| {
            if let Ok(attributes) = sink.cast::<IMFAttributes>() {
                let _ = attributes.SetUINT64(&MF_MPEG4SINK_MIN_FRAGMENT_DURATION, TICKS_PER_SECOND);
            }
            let writer = MFCreateSinkWriterFromMediaSink(&sink, None)?;
            writer.SetInputMediaType(0, &input, &settings)?;
            writer.BeginWriting()?;
            let value = run(&writer)?;
            writer.Finalize()?;
            Ok(value)
        })();
        // The writer must be released before shutting down a caller-provided sink.
        let _ = sink.Shutdown();
        result
    }
}

impl Capture {
    fn sample(&mut self, elapsed: Duration, interval: Duration) -> Result<Option<IMFSample>> {
        if self.pixels.is_empty() {
            return Ok(None);
        }
        let len = u32::try_from(self.pixels.len())?;
        self.pending = false;
        unsafe {
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut bytes = std::ptr::null_mut();
            buffer.Lock(&mut bytes, None, None)?;
            // Lock provides at least len writable bytes until Unlock.
            std::ptr::copy_nonoverlapping(self.pixels.as_ptr(), bytes, self.pixels.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime((elapsed.as_nanos() / 100) as i64)?;
            sample.SetSampleDuration((interval.as_nanos() / 100) as i64)?;
            Ok(Some(sample))
        }
    }
}
