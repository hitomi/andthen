//! One live screen, independent of the frozen desktop and its exclusions.
use super::{Image, screens};
use crate::platform::DisplayCopy;
use andthen_application::capture::region::Display;
use andthen_core::Point;
use block2::RcBlock;
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_core_graphics::{CGDisplayBounds, CGImage};

#[link(name = "ScreenCaptureKit", kind = "framework")]
unsafe extern "C" {}

fn target(point: Point, displays: &[(u32, Display)]) -> Option<(u32, isize, isize)> {
    displays.iter().find_map(|(id, display)| {
        let [x, y, width, height] = display.frame;
        // AppKit's global y increases upwards. The top pixel belongs to this
        // display and the bottom edge belongs to the one immediately below.
        if !(0.0..width).contains(&(point.x - x))
            || !(0.0..height).contains(&(y + height - point.y))
        {
            return None;
        }
        // NSScreen already reports the rotated frame in logical points.
        let width = (width * display.scale).round() as isize;
        let height = (height * display.scale).round() as isize;
        (width > 0 && height > 0).then_some((*id, width, height))
    })
}

pub(crate) async fn snapshot_ui(point: Point, cx: &gpui::AsyncApp) -> Option<DisplayCopy> {
    let displays = screens();
    let (id, width, height) = target(point, &displays)?;
    // ScreenCaptureKit takes a global, top-left Quartz rect in points.
    let rect = CGDisplayBounds(id);
    if rect.size.width <= 0. || rect.size.height <= 0. {
        return None;
    }
    let (tx, rx) = async_channel::bounded(1);
    {
        let done = RcBlock::new(move |output: *const AnyObject, error: *const AnyObject| {
            let image = if output.is_null() || !error.is_null() {
                None
            } else {
                // SAFETY: SCK lends SCScreenshotOutput and its nullable
                // CGImageRef to this callback. Retain before crossing queues.
                let image: *const CGImage = unsafe { msg_send![output, sdrImage] };
                if image.is_null() {
                    None
                } else {
                    unsafe { Image::retain(image.cast()) }
                }
            };
            // A cancelled request drops its receiver and releases any late image.
            let _ = tx.try_send(image);
        });
        // SAFETY: macOS 26 copies this completion block. Both dimensions
        // and the SDR enum are NSInteger. No GPUI state enters the callback.
        unsafe {
            let config: Retained<AnyObject> = msg_send![class!(SCScreenshotConfiguration), new];
            let _: () = msg_send![&*config, setWidth: width];
            let _: () = msg_send![&*config, setHeight: height];
            let _: () = msg_send![&*config, setShowsCursor: true];
            let _: () = msg_send![&*config, setIgnoreShadows: false];
            let _: () = msg_send![&*config, setDynamicRange: 0isize];
            let _: () = msg_send![
                class!(SCScreenshotManager),
                captureScreenshotWithRect: rect,
                configuration: &*config,
                completionHandler: &*done
            ];
        }
    }
    let image = rx.recv().await.ok()??;
    if screens() != displays {
        return None;
    }
    let png = cx
        .background_executor()
        .spawn(async move { image.png() })
        .await?;
    Some(DisplayCopy { png, bitmap: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_full_rotated_screen_at_negative_origins_and_monitor_seams() {
        let primary = Display {
            frame: [0., 0., 1440., 900.],
            scale: 2.,
            rotation: 0.,
            identity: [1; 16],
        };
        let portrait = Display {
            frame: [-1080., -320., 1080., 1920.],
            scale: 1.,
            rotation: 90.,
            identity: [2; 16],
        };
        let above = Display {
            frame: [0., 900., 1440., 900.],
            identity: [3; 16],
            ..primary
        };
        let displays = [(1, primary), (2, portrait), (3, above)];
        let at = |x, y| target(Point::new(x, y), &displays);
        assert_eq!(at(-1080., 1600.), Some((2, 1080, 1920)));
        assert_eq!(at(-0.5, -319.), Some((2, 1080, 1920)));
        assert_eq!(at(0., 900.), Some((1, 2880, 1800)));
        assert_eq!(at(0., 900.5), Some((3, 2880, 1800)));
        assert_eq!(at(0., -100.), None);
    }
}
