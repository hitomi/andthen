//! AppKit and WindowServer facts are sampled on the GPUI thread. The worker
//! owns the retained SCK frames until the final sRGB texture buffers are ready.
use super::{Image, stage};
use crate::capture::freeze::{FrozenDesktop, Plane, texture};
use andthen_application::capture::{
    region::Display,
    scene::freeze::bitmap::{self, Layer},
};
use andthen_core::{Rect, graphics::desktop::Raster};
use core_foundation::{
    base::TCFType,
    uuid::{CFUUID, CFUUIDGetUUIDBytes, CFUUIDRef},
};

use image::RgbaImage;
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSApplication, NSScreen};
use objc2_foundation::ns_string;

type Window = (u32, i32, Rect, String, bool);

#[repr(C)]
pub(super) struct Target {
    id: u32,
    width: u32,
    height: u32,
}

fn monitor(screen: &NSScreen) -> Option<(u32, Display)> {
    unsafe extern "C" {
        fn CGDisplayCreateUUIDFromDisplayID(id: u32) -> CFUUIDRef;
        fn CGDisplayRotation(id: u32) -> f64;
    }
    let r = screen.frame();
    // SAFETY: NSScreenNumber is an NSNumber holding a CGDirectDisplayID.
    // CFUUID is copied before releasing the +1 CoreGraphics object.
    unsafe {
        let description: Retained<AnyObject> = msg_send![screen, deviceDescription];
        let number: Option<Retained<AnyObject>> =
            msg_send![&description,objectForKey:ns_string!("NSScreenNumber")];
        let number = number?;
        let id: u32 = msg_send![&number, unsignedIntValue];
        let uuid = CGDisplayCreateUUIDFromDisplayID(id);
        let identity = if uuid.is_null() {
            // A missing stable identity prevents repeat, not manual selection.
            [0; 16]
        } else {
            let uuid = CFUUID::wrap_under_create_rule(uuid);
            let b = CFUUIDGetUUIDBytes(uuid.as_concrete_TypeRef());
            [
                b.byte0, b.byte1, b.byte2, b.byte3, b.byte4, b.byte5, b.byte6, b.byte7, b.byte8,
                b.byte9, b.byte10, b.byte11, b.byte12, b.byte13, b.byte14, b.byte15,
            ]
        };
        Some((
            id,
            Display {
                frame: [r.origin.x, r.origin.y, r.size.width, r.size.height],
                rotation: CGDisplayRotation(id),
                scale: screen.backingScaleFactor(),
                identity,
            },
        ))
    }
}

pub(crate) fn screens() -> Vec<(u32, Display)> {
    MainThreadMarker::new()
        .and_then(|main| {
            NSScreen::screens(main)
                .iter()
                .map(|s| monitor(&s))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default()
}

struct Pin {
    id: u32,
    frame: Rect,
    alpha: f64,
}
pub(super) struct Snapshot {
    displays: Vec<(u32, Display)>,
    windows: Vec<Window>,
    layers: Vec<Pin>,
    pub(super) excluded: Vec<u32>,
}

impl Snapshot {
    pub(super) fn request(pins: &[u32]) -> Option<Self> {
        let displays = screens();
        let [_, y, _, h] = displays.first()?.1.frame;
        let mut windows = stage::live_windows(y + h);
        let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
        let mut layers = Vec::new();
        for (id, _, frame, _, pin) in &mut windows {
            if !*pin {
                continue;
            }
            let window = app.windowWithWindowNumber(*id as isize)?;
            let view = window.contentView()?;
            let content = window.convertRectToScreen(view.convertRect_toView(view.bounds(), None));
            *frame = Rect::new(
                content.origin.x,
                content.origin.y,
                content.size.width,
                content.size.height,
            );
            layers.push(Pin {
                id: *id,
                frame: *frame,
                alpha: window.alphaValue(),
            });
        }
        // Never return an apparently clean desktop when we couldn't identify
        // an on-screen pin's stacking order or exclude one of its controls.
        if pins.len() != layers.len() || layers.iter().any(|l| !pins.contains(&l.id)) {
            return None;
        }
        let excluded = crate::pin::managed::window_ids(true);
        Some(Self {
            displays,
            windows,
            layers,
            excluded,
        })
    }
    pub(super) fn targets(&self) -> Vec<Target> {
        self.displays
            .iter()
            .map(|(id, s)| Target {
                id: *id,
                width: (s.frame[2] * s.scale).round() as u32,
                height: (s.frame[3] * s.scale).round() as u32,
            })
            .collect()
    }
    pub(super) fn isolated(&self) -> Vec<u32> {
        self.layers.iter().map(|l| l.id).collect()
    }
    pub(super) fn count(&self) -> usize {
        self.displays.len() + self.layers.len()
    }

    pub(super) fn render(self, mut images: Vec<Image>) -> Option<FrozenDesktop> {
        let mut layers = Vec::with_capacity(self.layers.len());
        for (pin, image) in self
            .layers
            .into_iter()
            .zip(images.split_off(self.displays.len()))
        {
            layers.push(Layer {
                frame: pin.frame,
                alpha: pin.alpha,
                bgra: decode(image)?,
            });
        }
        let mut planes = Vec::new();
        let mut rasters = Vec::new();
        for ((_, screen), frame) in self.displays.iter().zip(images) {
            let bgra = decode(frame)?;
            let [x, y, w, h] = screen.frame;
            let raster = Raster {
                frame: Rect::new(x, y, w, h),
                width: bgra.width().into(),
                height: bgra.height().into(),
                scale: screen.scale,
            };
            let composite = bitmap::overlay(raster, &bgra, &layers)?;
            let plain = texture(bgra);
            let pinned = composite.bgra.map(texture).unwrap_or_else(|| plain.clone());
            let coverage = composite.coverage;
            planes.push(Plane {
                plain,
                pinned,
                coverage,
            });
            rasters.push(raster);
        }
        Some(FrozenDesktop {
            displays: self.displays,
            windows: self.windows,
            rasters,
            planes,
            excluded: self.excluded,
        })
    }
}

fn decode(image: Image) -> Option<RgbaImage> {
    let frame = super::super::library::screen_pixels(&image)?;
    RgbaImage::from_raw(frame.width, frame.height, frame.bgra)
}

impl FrozenDesktop {
    pub(super) fn current(&self, pins: &[u32]) -> bool {
        self.displays == screens()
            && crate::pin::managed::window_ids(true)
                .iter()
                .all(|id| self.excluded.contains(id))
            && pins.len() == self.windows.iter().filter(|w| w.4).count()
            && self.windows.iter().all(|w| !w.4 || pins.contains(&w.0))
    }
}
