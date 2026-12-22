//! A MediaPlayer frame server runs on its own MTA. GPUI owns the chrome and
//! hit testing. We copy at most one presentation-sized image at a time; a
//! hidden/paused player never polls for frames.
use super::{Action, Head, Sample};
use andthen_application::recording::media::playback::Transport;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::DirectX::Direct3D11::IDirect3DSurface,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlaybackState, MediaPlayer},
    },
    Storage::StorageFile,
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::*,
            Dxgi::{Common::*, IDXGISurface},
        },
        System::WinRT::{
            Direct3D11::CreateDirect3D11SurfaceFromDXGISurface, RO_INIT_MULTITHREADED,
            RoInitialize, RoUninitialize,
        },
    },
    core::{Error, HSTRING, Interface, Result},
};

pub enum Update {
    State(Sample),
    Frame(image::RgbaImage),
    Failed,
}
pub enum Command {
    Close,
    Visible(bool),
    Control(Action),
    Opened,
    Failed,
    Frame,
    Changed,
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with this thread's RoInitialize.
        unsafe { RoUninitialize() }
    }
}
struct Media(MediaPlayer);
impl Drop for Media {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct Plane {
    render: IDirect3DSurface,
    gpu: ID3D11Texture2D,
    context: ID3D11DeviceContext,
    read: ID3D11Texture2D,
    width: u32,
    height: u32,
}
impl Plane {
    fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::empty());
        }
        let factor = (1440. / width.max(height) as f64).min(1.);
        let width = (width as f64 * factor).round().max(1.) as u32;
        let height = (height as f64 * factor).round().max(1.) as u32;
        let (mut device, mut context) = (None, None);
        let mut create = |kind| unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create(D3D_DRIVER_TYPE_WARP))?;
        let (device, context) = (
            device.ok_or_else(Error::empty)?,
            context.ok_or_else(Error::empty)?,
        );
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as _,
            ..Default::default()
        };
        let (mut gpu, mut read) = (None, None);
        // SAFETY: matching dimensions, sample counts and formats. Neither
        // texture is shared with another thread or retained by the UI.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut gpu))?;
            let gpu = gpu.ok_or_else(Error::empty)?;
            let render =
                CreateDirect3D11SurfaceFromDXGISurface(&gpu.cast::<IDXGISurface>()?)?.cast()?;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as _,
                    ..desc
                },
                None,
                Some(&mut read),
            )?;
            Ok(Self {
                gpu,
                render,
                read: read.ok_or_else(Error::empty)?,
                context,
                width,
                height,
            })
        }
    }
    fn read(&self, player: &MediaPlayer) -> Result<image::RgbaImage> {
        player.CopyFrameToVideoSurface(&self.render)?;
        let mut pixels = image::RgbaImage::new(self.width, self.height);
        let stride = self.width as usize * 4;
        // SAFETY: row pitch was checked against the BGRA row width. Mapped
        // memory is never published. Unmap before the next decoder operation.
        unsafe {
            self.context.CopyResource(&self.read, &self.gpu);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.read, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            if map.pData.is_null() || (map.RowPitch as usize) < stride {
                self.context.Unmap(&self.read, 0);
                return Err(Error::empty());
            }
            for (i, row) in pixels.chunks_exact_mut(stride).enumerate() {
                std::ptr::copy_nonoverlapping(
                    map.pData.cast::<u8>().add(i * map.RowPitch as usize),
                    row.as_mut_ptr(),
                    stride,
                );
                for c in row.as_chunks_mut::<4>().0 {
                    c[3] = 255
                }
            }
            self.context.Unmap(&self.read, 0);
        }
        Ok(pixels)
    }
}
pub struct Request {
    pub head: Head,
    pub autoplay: bool,
    pub source: super::Bound,
    pub commands: mpsc::Receiver<Command>,
    pub sender: mpsc::Sender<Command>,
    pub output: async_channel::Sender<Update>,
}
fn read(player: &MediaPlayer) -> Result<Sample> {
    let s = player.PlaybackSession()?;
    Ok(Sample {
        playing: s.PlaybackState()? == MediaPlaybackState::Playing,
        muted: player.IsMuted()?,
        looping: player.IsLoopingEnabled()?,
        duration: s.NaturalDuration()?.Duration as f64 / 1e7,
        seconds: s.Position()?.Duration as f64 / 1e7,
        interrupted: false,
    })
}
fn control(player: &MediaPlayer, action: Action) -> Result<()> {
    match action {
        Action::Pause => player.Pause()?,
        Action::Resume { rewind } => {
            if rewind {
                player
                    .PlaybackSession()?
                    .SetPosition(TimeSpan { Duration: 0 })?
            }
            player.Play()?
        }
        Action::Mute(on) => player.SetIsMuted(on)?,
        Action::Loop(on) => player.SetIsLoopingEnabled(on)?,
        Action::Seek(t) => player.PlaybackSession()?.SetPosition(TimeSpan {
            Duration: (t * 1e7) as i64,
        })?,
        _ => (),
    }
    Ok(())
}
pub fn play(r: Request) -> Result<()> {
    // SAFETY: this entry owns a new worker thread and balances RoInitialize.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? }
    let _apartment = Apartment;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(r.source.file.path()))?.get()?;
    let source = MediaSource::CreateFromStorageFile(&file)?;
    let media = Media(MediaPlayer::new()?);
    let player = &media.0;
    player.SetAutoPlay(false)?;
    player.SetIsVideoFrameServerEnabled(true)?;
    if let Ok(cmd) = player.CommandManager() {
        let _ = cmd.SetIsEnabled(false);
    }
    let mut transport = Transport::open(&r.head, r.autoplay);
    player.SetIsMuted(r.head.muted)?;
    player.SetIsLoopingEnabled(r.head.looping)?;
    let send = r.sender.clone();
    player.MediaOpened(&TypedEventHandler::new(move |_, _| {
        let _ = send.send(Command::Opened);
        Ok(())
    }))?;
    let send = r.sender.clone();
    player.MediaFailed(&TypedEventHandler::new(move |_, _| {
        let _ = send.send(Command::Failed);
        Ok(())
    }))?;
    let send = r.sender.clone();
    let session = player.PlaybackSession()?;
    session.PlaybackStateChanged(&TypedEventHandler::new(move |_, _| {
        let _ = send.send(Command::Changed);
        Ok(())
    }))?;
    let pending = Arc::new(AtomicBool::default());
    let queued = pending.clone();
    let send = r.sender;
    player.VideoFrameAvailable(&TypedEventHandler::new(move |_, _| {
        if !queued.swap(true, Ordering::AcqRel) {
            let _ = send.send(Command::Frame);
        }
        Ok(())
    }))?;
    player.SetSource(&source)?;
    let mut plane = None;
    let mut visible = true;
    let mut playing = false;
    let mut last = None::<Instant>;
    let mut opening = Instant::now();
    let mut state_at = Instant::now();
    while !r.output.is_closed() {
        let wait = if plane.is_none() || last.is_none() && visible {
            Duration::from_secs(8).saturating_sub(opening.elapsed())
        } else if playing {
            Duration::from_millis(220)
        } else {
            Duration::MAX
        };
        let event = if wait.is_zero() {
            return Err(Error::empty());
        } else if wait == Duration::MAX {
            r.commands.recv().unwrap_or(Command::Close)
        } else {
            r.commands.recv_timeout(wait).unwrap_or(Command::Changed)
        };
        let mut render = false;
        match event {
            Command::Close => break,
            Command::Failed => return Err(Error::empty()),
            Command::Opened => {
                plane = Some(Plane::new(
                    session.NaturalVideoWidth()?,
                    session.NaturalVideoHeight()?,
                )?);
                let (_, adjust) = transport
                    .update(read(player)?, false, false)
                    .ok_or_else(Error::empty)?;
                if let Some(seconds) = adjust.seek {
                    control(player, Action::Seek(seconds))?
                }
                if adjust.play {
                    player.Play()?
                }
                render = true;
            }
            Command::Visible(value) => {
                visible = value;
                if visible && last.is_none() {
                    opening = Instant::now();
                }
                render = value;
            }
            Command::Frame => {
                pending.store(false, Ordering::Release);
                render = visible
                    && !r.output.is_full()
                    && last.is_none_or(|t| t.elapsed() >= Duration::from_millis(30));
                if !render && state_at.elapsed() < Duration::from_millis(200) {
                    continue;
                }
            }
            Command::Control(action) => {
                transport.command(&action);
                control(player, action)?
            }
            Command::Changed => (),
        }
        let Some(plane) = plane.as_ref() else {
            continue;
        };
        if render
            && visible
            && let Ok(frame) = plane.read(player)
            && r.output.try_send(Update::Frame(frame)).is_ok()
        {
            last = Some(Instant::now());
        }
        if state_at.elapsed() >= Duration::from_millis(200) || !render || !playing {
            // MediaPlayer owns native looping. Both decoders validate duration
            // and clamp the sampled playhead using the same transport policy.
            let (info, _) = transport
                .update(read(player)?, false, false)
                .ok_or_else(Error::empty)?;
            playing = info.playing;
            if r.output.try_send(Update::State(info)).is_ok() {
                state_at = Instant::now()
            }
        }
    }
    Ok(())
}
