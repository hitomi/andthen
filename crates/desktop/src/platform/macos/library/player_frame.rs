//! Worker-only AVFoundation frame extraction. The image generator is local
//! to one request. On timeout its callback can only release its own image.
use super::super::super::recording::frame::Frame;
use andthen_application::recording::media::playback::Decode;
use block2::RcBlock;
use objc2::{
    class,
    encode::{Encode, Encoding},
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_foundation::{NSString, NSURL};
use std::{ffi::c_void, sync::mpsc, time::Duration};

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
// SAFETY: CoreMedia's CMTime is a by-value {int64_t,int32_t,uint32_t,int64_t}.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "CMTime",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVURLAssetReferenceRestrictionsKey: &'static NSString;
}
#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMTimeMakeWithSeconds(seconds: f64, timescale: i32) -> CMTime;
    fn CMTimeGetSeconds(time: CMTime) -> f64;
}

pub(crate) fn frame(path: &str, seconds: f64, remaining: Duration) -> Option<(Decode, f64)> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let (sender, receiver) = mpsc::sync_channel(1);
    let completion = RcBlock::new(
        move |image: *const c_void, time: CMTime, error: *const AnyObject| {
            // SAFETY: AVFoundation lends the immutable CGImage until block return.
            let answer = if image.is_null() || !error.is_null() {
                None
            } else {
                unsafe { Frame::retain(image).map(|frame| (frame, CMTimeGetSeconds(time))) }
            };
            let _ = sender.try_send(answer);
        },
    );
    // SAFETY: use only AVURLAsset's local file initializer with external
    // references forbidden (AVAssetReferenceRestrictionForbidAll, 0xFFFF).
    // The generator copies the completion block. Its sender outlives no
    // borrowed data, and the generator stays retained through cancellation.
    let generator = autoreleasepool(|_| unsafe {
        let restrict: Retained<AnyObject> =
            msg_send![class!(NSNumber), numberWithUnsignedInteger: 0xffffusize];
        let opts: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionaryWithObject: &*restrict, forKey: AVURLAssetReferenceRestrictionsKey];
        let asset: Retained<AnyObject> =
            msg_send![class!(AVURLAsset), URLAssetWithURL: &*url, options: &*opts];
        let generator: Retained<AnyObject> =
            msg_send![class!(AVAssetImageGenerator), assetImageGeneratorWithAsset: &*asset];
        let _: () = msg_send![&*generator, setAppliesPreferredTrackTransform: true];
        let zero = CMTimeMakeWithSeconds(0., 600);
        let _: () = msg_send![&*generator, setRequestedTimeToleranceBefore: zero];
        let _: () = msg_send![&*generator, setRequestedTimeToleranceAfter: zero];
        let time = CMTimeMakeWithSeconds(seconds, 1_000_000);
        let _: () = msg_send![&*generator, generateCGImageAsynchronouslyForTime: time, completionHandler: &*completion];
        generator
    });
    let Ok(result) = receiver.recv_timeout(remaining) else {
        // SAFETY: this request owns the generator and its only outstanding job.
        unsafe {
            let _: () = msg_send![&*generator, cancelAllCGImageGeneration];
        }
        return None;
    };
    let (image, actual) = result?;
    let (width, height, cover) = image.pixels()?;
    Some((
        Decode {
            width: width.into(),
            height: height.into(),
            cover,
        },
        actual,
    ))
}
