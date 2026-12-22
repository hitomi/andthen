//! One WASAPI apartment per explicitly audible take. Studio and loopback
//! streams are acquired independently. No preview, still image, permission
//! probe or muted take can initialize or start a recording endpoint.
use super::{movie::Sink, worker::Control};
use andthen_application::recording::audio::{Contributions, Mixer, Packet, RATE, Source};
use andthen_core::recording::draft::Options;
use std::{
    sync::{
        Arc,
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceClass},
    Win32::{
        Foundation::E_ACCESSDENIED,
        Media::Audio::*,
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    Denied,
    Microphone,
    Output,
    Busy,
    Interrupted,
    Encoder,
    Cancelled,
}
type Result<T> = std::result::Result<T, Issue>;
impl Issue {
    pub fn message(self) -> &'static str {
        use crate::library::label;
        match self {
            Self::Denied => label(
                "无法使用麦克风。请在 Windows 的麦克风隐私设置中允许桌面应用访问。",
                "Enable desktop app access in Windows microphone privacy settings.",
            ),
            Self::Microphone => label(
                "未能打开默认麦克风。请检查设备或关闭麦克风录制。",
                "Check the default microphone or turn off microphone recording.",
            ),
            Self::Output => label(
                "未能捕获默认播放设备。请检查输出设备或关闭系统声音录制。",
                "Check the default playback device or turn off system audio.",
            ),
            Self::Busy => label(
                "音频设备正被其他应用独占。",
                "Another app has exclusive access to an audio device.",
            ),
            Self::Interrupted => label(
                "录音中断，已停止录制。请检查音频设备。",
                "Audio capture was interrupted. Recording stopped. Check the audio device.",
            ),
            Self::Encoder => label(
                "未能编码音轨。请检查 Windows Media Foundation 的 AAC 支持。",
                "Could not encode audio. Check Windows Media Foundation AAC support.",
            ),
            Self::Cancelled => "",
        }
    }
}
struct Apartment;
impl Apartment {
    fn new() -> Result<Self> {
        // SAFETY: each capture runs on a fresh thread. A non-recording probe
        // can run on a GPUI MTA worker and balances its own initialization.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| Issue::Interrupted)?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: construction succeeded on this thread.
        unsafe { RoUninitialize() }
    }
}
fn permitted() -> Result<()> {
    // Windows desktop apps may report Unspecified. No implicit consent here:
    // the user's explicit switch is still required and Activate/Initialize
    // can reject the request again before the first sample is captured.
    match DeviceAccessInformation::CreateFromDeviceClass(DeviceClass::AudioCapture)
        .and_then(|info| info.CurrentStatus())
    {
        Ok(DeviceAccessStatus::DeniedBySystem | DeviceAccessStatus::DeniedByUser) => {
            Err(Issue::Denied)
        }
        Err(e) if e.code() == E_ACCESSDENIED => Err(Issue::Denied),
        Ok(_) => Ok(()),
        Err(_) => Err(Issue::Microphone),
    }
}
pub fn probe() -> Result<()> {
    let _com = Apartment::new()?;
    permitted()?;
    endpoint(Source::Microphone).map(drop)
}
fn issue(source: Source, error: windows::core::Error) -> Issue {
    if error.code() == AUDCLNT_E_DEVICE_IN_USE {
        return Issue::Busy;
    }
    match source {
        Source::System => Issue::Output,
        Source::Microphone if error.code() == E_ACCESSDENIED => Issue::Denied,
        _ => Issue::Microphone,
    }
}
fn endpoint(source: Source) -> Result<IMMDevice> {
    let flow = if source == Source::System {
        eRender
    } else {
        eCapture
    };
    // SAFETY: initialized apartment, no aggregation, no borrowed interface.
    unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .and_then(|devices| devices.GetDefaultAudioEndpoint(flow, eConsole))
    }
    .map_err(|e| issue(source, e))
}
struct Device {
    input: IAudioCaptureClient,
    client: IAudioClient,
    source: Source,
    running: bool,
}
impl Device {
    fn open(source: Source) -> Result<Self> {
        if source == Source::Microphone {
            permitted()?;
        }
        let device = endpoint(source)?;
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 2,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        // Shared-mode conversion handles endpoint changes in native rate
        // or layout. Never fall back from an output to a microphone device.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            | if source == Source::System {
                AUDCLNT_STREAMFLAGS_LOOPBACK
            } else {
                0
            };
        let fail = |error| issue(source, error);
        // SAFETY: PCM is an ordinary 16-byte fmt payload and cbSize is 0.
        // Release the capture client before its parent on this apartment.
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(fail)?;
            client
                .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)
                .map_err(fail)?;
            let input = client.GetService().map_err(fail)?;
            Ok(Self {
                input,
                client,
                source,
                running: false,
            })
        }
    }
    fn start(&mut self) -> Result<()> {
        // SAFETY: initialized client, called on the owner thread only once.
        unsafe { self.client.Start() }.map_err(|e| issue(self.source, e))?;
        self.running = true;
        Ok(())
    }
    fn stop(&mut self) {
        if std::mem::take(&mut self.running) {
            // SAFETY: this thread started the client and holds its interface.
            let _ = unsafe { self.client.Stop() };
        }
    }
    fn pump(&self, mix: &mut Mixer, origin: i64, now: i64) -> Result<()> {
        // SAFETY: GetBuffer and ReleaseBuffer are always paired on the same
        // thread. Bytes are borrowed only for this call. WASAPI permits a
        // null pointer for silence. Successful initialization fixes stride.
        unsafe {
            for _ in 0..128 {
                if self
                    .input
                    .GetNextPacketSize()
                    .map_err(|_| Issue::Interrupted)?
                    == 0
                {
                    return Ok(());
                }
                let (mut data, mut count, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
                self.input
                    .GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut qpc))
                    .map_err(|_| Issue::Interrupted)?;
                if count == 0 {
                    return Ok(());
                }
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let stamp = if qpc == 0 || flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0
                {
                    now - (i64::from(count) * 10_000_000 / i64::from(RATE))
                } else {
                    (qpc as i64).saturating_sub(origin)
                };
                let accepted = count <= RATE
                    && (silent || !data.is_null())
                    && mix.push(
                        self.source,
                        stamp,
                        count,
                        (!silent).then(|| std::slice::from_raw_parts(data, count as usize * 4)),
                    );
                self.input
                    .ReleaseBuffer(count)
                    .map_err(|_| Issue::Interrupted)?;
                if !accepted {
                    return Err(Issue::Interrupted);
                }
            }
        }
        Err(Issue::Interrupted)
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        self.stop()
    }
}

fn epoch() -> Result<(i64, Instant)> {
    let (mut count, mut hz) = (0i64, 0i64);
    // SAFETY: both counters are valid stack outputs. Conversion matches the
    // WASAPI first-frame QPC value, which is already in 100 ns units.
    unsafe {
        QueryPerformanceFrequency(&mut hz).map_err(|_| Issue::Interrupted)?;
        QueryPerformanceCounter(&mut count).map_err(|_| Issue::Interrupted)?;
    }
    let start = Instant::now();
    if hz <= 0 {
        return Err(Issue::Interrupted);
    }
    Ok((((count as i128) * 10_000_000 / hz as i128) as i64, start))
}
fn capture(
    mut mix: Mixer,
    control: &Control,
    ready: &SyncSender<Ready>,
    begin: Receiver<()>,
    packets: SyncSender<Packet>,
) -> Result<Contributions> {
    let _com = Apartment::new()?;
    let mut devices = Vec::new();
    for source in mix.sources() {
        if control.stopped() {
            return Err(Issue::Cancelled);
        }
        devices.push(Device::open(source)?);
    }
    ready.send(Ok(None)).map_err(|_| Issue::Cancelled)?;
    // Encoder setup has the take's startup deadline. Poll for cancellation
    // here so a stalled encoder never holds the selected devices past it.
    loop {
        match begin.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => break,
            Err(RecvTimeoutError::Timeout) if !control.stopped() => {}
            Err(_) => return Err(Issue::Cancelled),
        }
    }
    let (origin, start) = epoch()?;
    for d in &mut devices {
        if control.stopped() {
            return Err(Issue::Cancelled);
        }
        d.start()?;
    }
    ready.send(Ok(Some(start))).map_err(|_| Issue::Cancelled)?;
    loop {
        let stopped = control.stopped();
        if stopped {
            for d in &mut devices {
                d.stop()
            }
        }
        let elapsed = control.elapsed(start);
        for d in &devices {
            d.pump(&mut mix, origin, elapsed)?;
        }
        while let Some(p) = mix.take(elapsed, stopped) {
            packets.try_send(p).map_err(|_| Issue::Interrupted)?;
        }
        if stopped {
            return Ok(mix.contributions());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

type Ready = Result<Option<Instant>>;
pub struct Inputs {
    ready: Receiver<Ready>,
    begin: Option<SyncSender<()>>,
    packets: Receiver<Packet>,
    job: Option<JoinHandle<Result<Contributions>>>,
    control: Arc<Control>,
}
impl Inputs {
    pub fn prepare(options: Options, control: Arc<Control>) -> Result<Option<Self>> {
        let Some(mix) = Mixer::new(options) else {
            return Ok(None);
        };
        if control.stopped() {
            return Err(Issue::Cancelled);
        }
        let (tx, ready) = mpsc::sync_channel(2);
        let (begin, rx) = mpsc::sync_channel(1);
        let (sender, packets) = mpsc::sync_channel(100);
        let active = control.clone();
        let job = thread::Builder::new()
            .name("AndThen WASAPI".into())
            .spawn(move || {
                let result = capture(mix, &active, &tx, rx, sender);
                if let Err(issue) = result {
                    let _ = tx.try_send(Err(issue));
                    active.stop();
                }
                result
            })
            .map_err(|_| Issue::Interrupted)?;
        let stream = Self {
            ready,
            begin: Some(begin),
            packets,
            job: Some(job),
            control,
        };
        stream.wait()?;
        Ok(Some(stream))
    }
    fn wait(&self) -> Ready {
        self.ready
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| Issue::Interrupted)?
    }
    pub fn start(&mut self) -> Result<Instant> {
        self.begin
            .take()
            .ok_or(Issue::Cancelled)?
            .send(())
            .map_err(|_| Issue::Interrupted)?;
        self.wait()?.ok_or(Issue::Interrupted)
    }
    pub fn drain(&self, sink: &Sink) -> Result<()> {
        loop {
            match self.packets.try_recv() {
                Ok(packet) => sink.audio(&packet).map_err(|_| Issue::Encoder)?,
                Err(TryRecvError::Disconnected) if !self.control.stopped() => {
                    return Err(Issue::Interrupted);
                }
                Err(_) => return Ok(()),
            }
        }
    }
    pub fn finish(mut self, sink: &Sink) -> Result<Contributions> {
        self.control.stop();
        let result = self
            .job
            .take()
            .ok_or(Issue::Interrupted)?
            .join()
            .map_err(|_| Issue::Interrupted)?;
        self.drain(sink)?;
        result
    }
}
impl Drop for Inputs {
    fn drop(&mut self) {
        self.control.stop();
        self.begin.take();
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}
