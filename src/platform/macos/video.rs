use anyhow::{Context, Result, bail, ensure};
use block2::RcBlock;
use gpui::{Corners, Pixels, Size, WindowCompositionSurface, px, size};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_av_foundation::{AVAssetImageGenerator, AVPlayer, AVPlayerItemStatus, AVPlayerLayer};
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMTime, kCMTimeZero};
use objc2_foundation::{MainThreadMarker, NSError, NSSize, NSURL};
use objc2_quartz_core::{CACornerMask, CATransaction};

use std::path::Path;

pub struct Player {
    player: Retained<AVPlayer>,
    layer: Retained<AVPlayerLayer>,
}

impl Player {
    pub fn open(path: &Path, muted: bool, autoplay: bool) -> Result<Self> {
        let mtm = MainThreadMarker::new().context("AVPlayer requires the main thread")?;
        let url = NSURL::from_file_path(path).context("Invalid video path")?;
        unsafe {
            let player = AVPlayer::playerWithURL(&url, mtm);
            let layer = AVPlayerLayer::playerLayerWithPlayer(Some(&player));
            layer.setMasksToBounds(true);
            player.setMuted(muted);
            if autoplay {
                player.play();
            }
            Ok(Self { player, layer })
        }
    }

    pub fn update(&self) -> Result<Option<Size<Pixels>>> {
        unsafe {
            let item = self.player.currentItem().context("Missing player item")?;
            if let Some(error) = item.error().or_else(|| self.player.error()) {
                bail!("{}", error.localizedDescription());
            }
            if item.status() != AVPlayerItemStatus::ReadyToPlay {
                return Ok(None);
            }
            let display = item.presentationSize();
            ensure!(display.width > 0. && display.height > 0., "No video track");
            Ok(Some(size(
                px(display.width as f32),
                px(display.height as f32),
            )))
        }
    }

    pub fn attach(&mut self, surface: &WindowCompositionSurface) -> Result<()> {
        let handle = surface.platform_surface()?.platform_handle()?;
        let ptr = *handle
            .downcast_ref::<usize>()
            .context("Missing native video view")?;
        // GPUI Fast owns this NSView while the surface is mounted on the main thread.
        let view =
            unsafe { (ptr as *const NSView).as_ref() }.context("Missing native video view")?;
        let parent = view.layer().context("Missing native video layer")?;
        parent.addSublayer(&self.layer);
        Ok(())
    }

    pub fn layout(
        &self,
        _: Size<gpui::DevicePixels>,
        corners: Corners<f32>,
        opacity: f32,
    ) -> Result<()> {
        let parent = self.layer.superlayer().context("Video view detached")?;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setFrame(parent.bounds());
        let mask = if corners.bottom_left == corners.top_left {
            CACornerMask::all()
        } else if self.layer.contentsAreFlipped() {
            CACornerMask::LayerMinXMinYCorner | CACornerMask::LayerMaxXMinYCorner
        } else {
            CACornerMask::LayerMinXMaxYCorner | CACornerMask::LayerMaxXMaxYCorner
        };
        self.layer.setMaskedCorners(mask);
        self.layer
            .setCornerRadius(corners.top_left as f64 / parent.contentsScale().max(1.));
        self.layer.setOpacity(opacity);
        CATransaction::commit();
        Ok(())
    }

    pub fn snapshot(
        &self,
        exact: bool,
    ) -> Option<impl Future<Output = Option<image::RgbaImage>> + use<>> {
        let (tx, rx) = async_channel::bounded(1);
        let done = RcBlock::new(move |image: *mut CGImage, _: CMTime, _: *mut NSError| {
            // The callback owns the image only for the duration of this call.
            let frame = unsafe { image.as_ref() }.and_then(super::bitmap);
            let _ = tx.try_send(frame);
        });
        let generator = unsafe {
            let item = self.player.currentItem()?;
            let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(&item.asset());
            generator.setAppliesPreferredTrackTransform(true);
            generator.setMaximumSize(NSSize::new(512., 512.));
            // Retry with AVFoundation's default tolerance if there is no exact sample.
            if exact {
                generator.setRequestedTimeToleranceBefore(kCMTimeZero);
                generator.setRequestedTimeToleranceAfter(kCMTimeZero);
            }
            let duration = self.duration();
            let mut position = self.position();
            if duration > 0. && position >= duration {
                position = (duration - 0.001).max(0.);
            }
            let time = CMTime::with_seconds(position, 60000);
            generator.generateCGImageAsynchronouslyForTime_completionHandler(time, &done);
            generator
        };
        Some(async move {
            let frame = rx.recv().await.ok().flatten();
            drop(generator);
            frame
        })
    }

    pub fn position(&self) -> f64 {
        unsafe { self.player.currentTime().seconds().max(0.) }
    }

    pub fn duration(&self) -> f64 {
        unsafe {
            self.player
                .currentItem()
                .map_or(0., |i| i.duration().seconds().max(0.))
        }
    }

    pub fn set_playing(&self, playing: bool) {
        unsafe {
            if playing {
                self.player.play()
            } else {
                self.player.pause()
            }
        }
    }

    pub fn seek(&self, seconds: f64) {
        unsafe {
            self.player.seekToTime_toleranceBefore_toleranceAfter(
                CMTime::with_seconds(seconds.max(0.), 600),
                kCMTimeZero,
                kCMTimeZero,
            );
        }
    }

    pub fn set_muted(&self, muted: bool) {
        unsafe { self.player.setMuted(muted) }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { self.player.pause() }
        self.layer.removeFromSuperlayer();
    }
}
