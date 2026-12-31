use anyhow::{Context, Result, bail, ensure};
use gpui::{Corners, DevicePixels, Pixels, Size, WindowCompositionSurface, px, size};
use std::{cell::Cell, rc::Rc};
use std::{
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::DirectX::Direct3D11::IDirect3DSurface,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlaybackSession, MediaPlayer, MediaPlayerFailedEventArgs},
    },
    Storage::StorageFile,
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::*,
            DirectComposition::IDCompositionVisual,
            Dxgi::{Common::*, *},
        },
        System::WinRT::Direct3D11::CreateDirect3D11SurfaceFromDXGISurface,
    },
    core::{HSTRING, IUnknown, Interface, Ref},
};

const TICKS_PER_SECOND: f64 = 10_000_000.;

// WinRT raises events on worker threads. Only the GPUI thread presents,
// so multiple decoded frames between refreshes need just one notification.
#[derive(Default)]
struct Events {
    opened: AtomicBool,
    ready: AtomicBool,
    ended: AtomicBool,
    error: OnceLock<String>,
}

pub struct Player {
    media: MediaPlayer,
    session: MediaPlaybackSession,
    events: Arc<Events>,
    host: Option<WindowCompositionSurface>,
    surface: Option<FrameSurface>,
}

impl Player {
    pub fn open(path: &Path, muted: bool, autoplay: bool) -> Result<Self> {
        let media = MediaPlayer::new()?;
        let player = Self {
            session: media.PlaybackSession()?,
            media: media.clone(),
            events: Arc::default(),
            host: None,
            surface: None,
        };
        if let Ok(commands) = media.CommandManager() {
            let _ = commands.SetIsEnabled(false);
        }
        media.SetIsVideoFrameServerEnabled(true)?;
        media.SetIsMuted(muted)?;
        media.SetAutoPlay(autoplay)?;

        let events = player.events.clone();
        media.MediaOpened(&TypedEventHandler::new(
            move |sender: Ref<MediaPlayer>, _| {
                events.opened.store(true, Relaxed);
                let media = sender.ok()?;
                // Request the first frame without starting audio or advancing playback.
                if !media.AutoPlay()? {
                    media
                        .PlaybackSession()?
                        .SetPosition(TimeSpan { Duration: 0 })?;
                }
                Ok(())
            },
        ))?;
        let events = player.events.clone();
        media.VideoFrameAvailable(&TypedEventHandler::new(move |_, _| {
            events.ready.store(true, Relaxed);
            Ok(())
        }))?;
        let events = player.events.clone();
        media.MediaEnded(&TypedEventHandler::new(move |_, _| {
            events.ended.store(true, Relaxed);
            Ok(())
        }))?;
        let events = player.events.clone();
        media.MediaFailed(&TypedEventHandler::new(
            move |_, args: Ref<MediaPlayerFailedEventArgs>| {
                let message = args
                    .ok()
                    .and_then(|args| args.ErrorMessage())
                    .unwrap_or_default();
                let _ = events.error.set(format!("MediaPlayer failed: {message}"));
                Ok(())
            },
        ))?;

        let events = player.events.clone();
        let path = std::path::absolute(path)?;
        StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_path()))?.when(move |file| {
            let result = file
                .and_then(|file| MediaSource::CreateFromStorageFile(&file))
                .and_then(|source| media.SetSource(&source));
            if let Err(error) = result {
                let _ = events.error.set(error.to_string());
            }
        })?;
        Ok(player)
    }

    pub fn attach(&mut self, host: &WindowCompositionSurface) -> Result<()> {
        self.host = Some(host.clone());
        Ok(())
    }

    pub fn update(&mut self) -> Result<Option<Size<Pixels>>> {
        if let Some(message) = self.events.error.get() {
            bail!("{message}");
        }
        if !self.events.opened.load(Relaxed) {
            return Ok(None);
        }
        // A seek can update Position before the paused frame reaches the GPU.
        if !self.events.ready.swap(false, Relaxed) {
            return Ok(None);
        }
        let surface = match &self.surface {
            Some(surface) => surface,
            None => self.surface.insert(FrameSurface::new(
                self.session.NaturalVideoWidth()?,
                self.session.NaturalVideoHeight()?,
                self.host.as_ref().context("Missing video host")?,
            )?),
        };
        self.media.CopyFrameToVideoSurface(&surface.surface)?;
        surface.last.set(None);
        Ok(Some(size(
            px(surface.width as f32),
            px(surface.height as f32),
        )))
    }

    pub fn layout(
        &self,
        bounds: Size<DevicePixels>,
        corners: Corners<f32>,
        opacity: f32,
    ) -> Result<()> {
        if let Some(surface) = &self.surface {
            surface.present(bounds, corners, opacity)?;
        }
        Ok(())
    }

    pub fn position(&self) -> f64 {
        if self.events.ended.load(Relaxed) {
            return self.duration();
        }
        self.session.Position().unwrap_or_default().Duration as f64 / TICKS_PER_SECOND
    }

    pub fn duration(&self) -> f64 {
        self.session.NaturalDuration().unwrap_or_default().Duration as f64 / TICKS_PER_SECOND
    }

    pub fn set_playing(&self, playing: bool) {
        if !self.events.opened.load(Relaxed) {
            let _ = self.media.SetAutoPlay(playing);
        }
        if playing {
            let _ = self.media.Play();
        } else {
            let _ = self.media.Pause();
        }
    }

    pub fn seek(&self, seconds: f64) {
        // A pending frame from before a paused seek would end the UI's poll early.
        self.events.ready.store(false, Relaxed);
        self.events.ended.store(false, Relaxed);
        let _ = self.session.SetPosition(TimeSpan {
            Duration: (seconds.max(0.) * TICKS_PER_SECOND) as i64,
        });
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.media.SetIsMuted(muted);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.media.Close();
    }
}

type FrameLayout = (Size<DevicePixels>, Corners<f32>, f32);

// MediaPlayer and Direct2D share a GPU texture. The swap chain is composed below GPUI.
struct FrameSurface {
    surface: IDirect3DSurface,
    brush: ID2D1BitmapBrush1,
    context: ID2D1DeviceContext,
    chain: IDXGISwapChain2,
    width: u32,
    height: u32,
    last: Cell<Option<FrameLayout>>,
}

impl FrameSurface {
    fn new(width: u32, height: u32, host: &WindowCompositionSurface) -> Result<Self> {
        ensure!(width > 0 && height > 0, "No video track");
        let mut device = None;
        let mut create = |driver| unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        };
        create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create(D3D_DRIVER_TYPE_WARP))?;
        let device = device.context("Missing D3D11 device")?;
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
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        // All render targets, source textures and the context use the same BGRA device.
        unsafe {
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let source = texture
                .context("Missing video texture")?
                .cast::<IDXGISurface>()?;
            let surface = CreateDirect3D11SurfaceFromDXGISurface(&source)?.cast()?;
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let chain: IDXGISwapChain2 = factory
                .CreateSwapChainForComposition(
                    &device,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: width,
                        Height: height,
                        Format: desc.Format,
                        SampleDesc: desc.SampleDesc,
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        Scaling: DXGI_SCALING_STRETCH,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                        ..Default::default()
                    },
                    None,
                )?
                .cast()?;
            let context = D2D1CreateDevice(&dxgi, None)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let bitmap = |surface: &IDXGISurface, alpha, options| {
                context.CreateBitmapFromDxgiSurface(
                    surface,
                    Some(&D2D1_BITMAP_PROPERTIES1 {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: desc.Format,
                            alphaMode: alpha,
                        },
                        dpiX: 96.,
                        dpiY: 96.,
                        bitmapOptions: options,
                        ..Default::default()
                    }),
                )
            };
            let input = bitmap(&source, D2D1_ALPHA_MODE_IGNORE, D2D1_BITMAP_OPTIONS_NONE)?;
            let brush = context.CreateBitmapBrush(&input, None, None)?;
            let target = bitmap(
                &chain.GetBuffer(0)?,
                D2D1_ALPHA_MODE_PREMULTIPLIED,
                D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            )?;
            context.SetTarget(&target);
            let swap = chain.clone();
            let attach = move |handle: Box<dyn std::any::Any>| -> Result<()> {
                let visual = handle
                    .downcast_ref::<IUnknown>()
                    .context("Missing composition visual")?
                    .cast::<IDCompositionVisual>()?;
                visual.SetContent(&swap)?;
                Ok(())
            };
            let host = host.platform_surface()?;
            attach(host.platform_handle()?)?;
            host.set_compositor_recreated_callback(Rc::new(attach))?;
            Ok(Self {
                surface,
                brush,
                context,
                chain,
                width,
                height,
                last: Cell::new(None),
            })
        }
    }

    fn present(
        &self,
        bounds: Size<DevicePixels>,
        corners: Corners<f32>,
        opacity: f32,
    ) -> Result<()> {
        let state = Some((bounds, corners, opacity));
        if self.last.get() == state || bounds.width.0 <= 0 || bounds.height.0 <= 0 {
            return Ok(());
        }
        // The viewer already fits expanded videos. Crop the texture symmetrically
        // when the host changes aspect ratio during folding.
        let (w, h) = (bounds.width.0 as f32, bounds.height.0 as f32);
        let scale = (w / self.width as f32).max(h / self.height as f32);
        let left = (self.width as f32 - w / scale) * 0.5;
        let top = (self.height as f32 - h / scale) * 0.5;
        let radius = corners.top_left / scale;
        // Direct2D rounds all corners. Extend the mask past the viewport for a square bottom.
        let extra = if corners.bottom_left == 0. {
            radius
        } else {
            0.
        };
        unsafe {
            self.chain.SetMatrixTransform(&DXGI_MATRIX_3X2_F {
                _11: scale,
                _22: scale,
                _31: -left * scale,
                _32: -top * scale,
                ..Default::default()
            })?;
            self.brush.SetOpacity(opacity);
            self.context.BeginDraw();
            self.context.Clear(None);
            self.context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left,
                        top,
                        right: self.width as f32 - left,
                        bottom: self.height as f32 - top + extra,
                    },
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
            self.context.EndDraw(None, None)?;
            self.chain.Present(0, DXGI_PRESENT(0)).ok()?;
        }
        self.last.set(state);
        Ok(())
    }
}
