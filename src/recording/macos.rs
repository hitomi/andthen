use super::{CreateFile, Event, Options, Region};
use anyhow::{Context, Result, anyhow, bail, ensure};
use async_channel::{Receiver, Sender};
use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::{
    AnyThread, DefinedClass, available, class, define_class, extern_protocol, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeVideo,
    AVVideoAllowFrameReorderingKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalDurationKey, AVVideoMaxKeyFrameIntervalKey, AVVideoWidthKey,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMSampleTimingInfo, CMTime, kCMTimeInvalid};
use objc2_foundation::{
    NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
    NSURL,
};
use parking_lot::Mutex;
use std::{
    path::PathBuf,
    ptr::{self, NonNull},
    sync::mpsc,
    time::{Duration, Instant},
};

unsafe extern "C" {
    static SCStreamFrameInfoStatus: &'static NSString;
}

extern_protocol!(
    /// # Safety
    /// Stream callbacks must use the Objective-C signatures of SCStreamDelegate.
    unsafe trait SCStreamDelegate: NSObjectProtocol {}
);
extern_protocol!(
    /// # Safety
    /// Outputs must match the SCStreamOutput ABI and retain samples used after the callback.
    unsafe trait SCStreamOutput: NSObjectProtocol {}
);

// ScreenCaptureKit owns the IOSurface. Retain each complete, immutable sample
// until the writer thread has handed it to AVFoundation.
struct Frame(CFRetained<CMSampleBuffer>);
unsafe impl Send for Frame {}

struct Capture {
    frames: Mutex<Option<mpsc::SyncSender<Frame>>>,
    events: Sender<Event>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "AndThenRecordingDelegate"]
    #[ivars = Capture]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl SCStreamDelegate for Delegate {}
    unsafe impl SCStreamOutput for Delegate {}

    impl Delegate {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn sample(&self, _stream: &AnyObject, sample: &CMSampleBuffer, _kind: isize) {
            unsafe {
                if !sample.is_valid() || !sample.data_is_ready() || sample.image_buffer().is_none() {
                    return;
                }
                let Some(attachments) = sample.sample_attachments_array(false) else { return };
                let info: Option<Retained<NSDictionary<NSString, AnyObject>>> =
                    msg_send![&**attachments, firstObject];
                let Some(status) = info.and_then(|v| v.objectForKey(SCStreamFrameInfoStatus)) else { return };
                // Ignore idle, blank, suspended and lifecycle notifications.
                if status.downcast_ref::<NSNumber>().is_some_and(|v| v.as_i32() == 0)
                    && let Some(tx) = self.ivars().frames.lock().as_ref()
                {
                    let _ = tx.try_send(Frame(CFRetained::retain(NonNull::from(sample))));
                }
            }
        }

        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &AnyObject, error: &NSError) {
            let _ = self.ivars().events.try_send(Event::Stopping(Some(error.localizedDescription().to_string())));
        }
    }
);

// Static desktops produce no new images. Repeat the latest frame once per
// second to advance fragments, and once at stop to preserve the final duration.
fn repeat(
    sample: &CMSampleBuffer,
    elapsed: Duration,
    fps: i32,
) -> Result<CFRetained<CMSampleBuffer>> {
    unsafe {
        let timing = CMSampleTimingInfo {
            duration: CMTime::new(1, fps),
            presentationTimeStamp: sample
                .presentation_time_stamp()
                .add(CMTime::with_seconds(elapsed.as_secs_f64(), 60_000)),
            decodeTimeStamp: kCMTimeInvalid,
        };
        let mut copy = ptr::null_mut();
        let status = CMSampleBuffer::create_copy_with_new_timing(
            None,
            sample,
            1,
            &timing,
            NonNull::from(&mut copy),
        );
        ensure!(status == 0, "Could not repeat recording frame ({status})");
        Ok(CFRetained::from_raw(
            NonNull::new(copy).context("Missing repeated frame")?,
        ))
    }
}

fn video_input(region: Region, fps: i32) -> Retained<AVAssetWriterInput> {
    unsafe {
        let compression = NSDictionary::from_slices(
            &[
                AVVideoMaxKeyFrameIntervalKey.unwrap(),
                AVVideoMaxKeyFrameIntervalDurationKey.unwrap(),
                AVVideoAllowFrameReorderingKey.unwrap(),
                AVVideoExpectedSourceFrameRateKey.unwrap(),
            ],
            &[
                &*NSNumber::new_i32(fps),
                &*NSNumber::new_i32(1),
                &*NSNumber::new_bool(false),
                &*NSNumber::new_i32(fps),
            ],
        );
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                AVVideoCodecKey.unwrap(),
                AVVideoWidthKey.unwrap(),
                AVVideoHeightKey.unwrap(),
                AVVideoCompressionPropertiesKey.unwrap(),
            ],
            &[
                AVVideoCodecTypeH264.unwrap(),
                &NSNumber::new_u32(region.width),
                &NSNumber::new_u32(region.height),
                &compression,
            ],
        );
        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            AVMediaTypeVideo.unwrap(),
            Some(&settings),
        );
        input.setExpectsMediaDataInRealTime(true);
        input
    }
}

// AVAssetWriter may accept the URL and fail only when it opens the file.
fn writer_error(error: &NSError) -> anyhow::Error {
    use objc2_av_foundation::{AVError, AVFoundationErrorDomain};
    use objc2_foundation::{
        NSCocoaErrorDomain, NSFileWriteUnknownError, NSFileWriteVolumeReadOnlyError,
        NSURLErrorCannotCreateFile, NSURLErrorCannotWriteToFile, NSURLErrorDomain,
    };

    let domain = error.domain();
    let code = error.code();
    let file_error = unsafe {
        (&*domain == NSURLErrorDomain
            && [NSURLErrorCannotCreateFile, NSURLErrorCannotWriteToFile].contains(&code))
            || (&*domain == NSCocoaErrorDomain
                && (NSFileWriteUnknownError..=NSFileWriteVolumeReadOnlyError).contains(&code))
            || (Some(&*domain) == AVFoundationErrorDomain
                && matches!(
                    AVError(code),
                    AVError::DiskFull | AVError::FileAlreadyExists
                ))
    };
    let message = anyhow!("{}", error.localizedDescription());
    if file_error {
        message.context(CreateFile)
    } else {
        message
    }
}

fn write_video(
    path: PathBuf,
    region: Region,
    fps: i32,
    frames: mpsc::Receiver<Frame>,
    events: &Sender<Event>,
) -> Result<()> {
    // Wait for a real frame before creating the file, so cancellation during
    // native startup cannot leave an empty movie behind.
    let Frame(mut last) = frames.recv()?;
    ensure!(!events.is_closed(), "Recording cancelled");
    let url = NSURL::from_file_path(&path).context("Invalid recording path")?;
    unsafe {
        let writer =
            AVAssetWriter::assetWriterWithURL_fileType_error(&url, AVFileTypeMPEG4.unwrap())
                .map_err(|error| writer_error(&error))?;
        let input = video_input(region, fps);
        writer.setMovieFragmentInterval(CMTime::new(1, 1));
        ensure!(writer.canAddInput(&input), "Unsupported recording format");
        writer.addInput(&input);
        let error = || {
            writer
                .error()
                .map(|e| writer_error(&e))
                .unwrap_or_else(|| anyhow!("Could not write recording"))
        };
        if !writer.startWriting() {
            return Err(error());
        }
        if events.is_closed() {
            writer.cancelWriting();
            bail!("Recording cancelled");
        }
        writer.startSessionAtSourceTime(last.presentation_time_stamp());
        if !input.appendSampleBuffer(&last) {
            let err = error();
            writer.cancelWriting();
            return Err(err);
        }
        let _ = events.try_send(Event::Started);
        let mut received = Instant::now();
        loop {
            let next = frames.recv_timeout(Duration::from_secs(1));
            let stopping = matches!(next, Err(mpsc::RecvTimeoutError::Disconnected));
            if writer.status() != AVAssetWriterStatus::Writing {
                return Err(error());
            }
            if input.isReadyForMoreMediaData() {
                let frame = match next {
                    Ok(Frame(frame)) => frame,
                    Err(_) if received.elapsed() < Duration::from_secs_f64(1. / f64::from(fps)) => {
                        break;
                    }
                    Err(_) => repeat(&last, received.elapsed(), fps)?,
                };
                if frame
                    .presentation_time_stamp()
                    .compare(last.presentation_time_stamp())
                    > 0
                {
                    if !autoreleasepool(|_| input.appendSampleBuffer(&frame)) {
                        return Err(error());
                    }
                    last = frame;
                    received = Instant::now();
                }
            }
            if stopping {
                break;
            }
        }
        input.markAsFinished();
        let (done, result) = mpsc::channel();
        writer.finishWritingWithCompletionHandler(&RcBlock::new(move || {
            let _ = done.send(());
        }));
        result.recv()?;
        if writer.status() != AVAssetWriterStatus::Completed {
            return Err(error());
        }
    }
    Ok(())
}

fn stop_capture(stream: &AnyObject) {
    unsafe {
        let _: () = msg_send![stream, stopCaptureWithCompletionHandler: None::<&DynBlock<dyn Fn(*const NSError)>>];
    }
}

async fn display_filter(display: u64, excluded: &[u32]) -> Result<Retained<AnyObject>> {
    crate::platform::capture::display_filters(&[display], excluded, false)
        .await?
        .pop()
        .context("Recording display not found")
}

pub(super) struct Recorder {
    stream: Retained<AnyObject>,
    delegate: Retained<Delegate>,
    display: u64,
    excluded: Receiver<Vec<u32>>,
}

impl Recorder {
    pub(super) async fn start(
        display: u64,
        region: Region,
        path: PathBuf,
        options: Options,
        sender: Sender<Event>,
    ) -> Result<Self> {
        ensure!(
            available!(macos = 15.0),
            "Recording requires macOS 15 or later"
        );
        let fps = i32::try_from(options.fps)?;
        let excluded = crate::platform::capture::recording_exclusions();
        let filter = display_filter(display, &excluded.recv().await?).await?;
        let (tx, frames) = mpsc::sync_channel(1);
        let delegate = Delegate::alloc().set_ivars(Capture {
            frames: Mutex::new(Some(tx)),
            events: sender.clone(),
        });
        // ScreenCaptureKit crops in display points but encodes in physical pixels.
        let recorder = unsafe {
            let scale: f32 = msg_send![&*filter, pointPixelScale];
            let scale = f64::from(scale);
            let bounds: NSRect = msg_send![&*filter, contentRect];
            region.check_bounds(
                (bounds.size.width * scale).round() as u32,
                (bounds.size.height * scale).round() as u32,
            )?;
            let points = |px: u32| f64::from(px) / scale;
            let source = NSRect::new(
                NSPoint::new(points(region.x), points(region.y)),
                NSSize::new(points(region.width), points(region.height)),
            );
            let config: Retained<AnyObject> = msg_send![class!(SCStreamConfiguration), new];
            let _: () = msg_send![&*config, setSourceRect: source];
            let _: () = msg_send![&*config, setWidth: region.width as usize];
            let _: () = msg_send![&*config, setHeight: region.height as usize];
            let _: () = msg_send![&*config, setMinimumFrameInterval: CMTime::new(1, fps)];
            let _: () = msg_send![&*config, setShowsCursor: options.show_cursor];
            let _: () = msg_send![&*config, setPixelFormat: u32::from_be_bytes(*b"420v")];

            let delegate: Retained<Delegate> = msg_send![super(delegate), init];
            let alloc: Allocated<AnyObject> = msg_send![class!(SCStream), alloc];
            let stream: Retained<AnyObject> = msg_send![alloc,
                initWithFilter: &*filter, configuration: &*config, delegate: &*delegate
            ];

            let queue = DispatchQueue::new("AndThen.Recording", DispatchQueueAttr::SERIAL);
            let added: Result<(), Retained<NSError>> = msg_send![&*stream,
                addStreamOutput: &*delegate, type: 0isize, sampleHandlerQueue: &*queue, error: _
            ];
            added.map_err(|error| anyhow!("{}", error.localizedDescription()))?;
            let notify = sender.clone();
            std::thread::Builder::new().spawn(move || {
                let result = autoreleasepool(|_| write_video(path, region, fps, frames, &notify));
                let _ = notify.try_send(Event::Finished(result));
            })?;
            // A cancellation can race a pending native start. If it wins, stop
            // again after start completes in case the earlier stop was too soon.
            let starting = stream.clone();
            let completion = RcBlock::new(move |error: *const NSError| {
                if let Some(error) = error.as_ref() {
                    let _ = sender.try_send(Event::Stopping(Some(
                        error.localizedDescription().to_string(),
                    )));
                } else if sender.is_closed() {
                    stop_capture(&starting);
                }
            });
            let _: () = msg_send![&*stream, startCaptureWithCompletionHandler: &*completion];
            Self {
                stream,
                delegate,
                display,
                excluded,
            }
        };
        Ok(recorder)
    }

    async fn update_filter(&self, excluded: &[u32]) -> Result<()> {
        let filter = display_filter(self.display, excluded).await?;
        let (tx, rx) = async_channel::bounded(1);
        let updated = RcBlock::new(move |error: *const NSError| {
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(anyhow!("{}", error.localizedDescription())),
                None => Ok(()),
            };
            let _ = tx.try_send(result);
        });
        unsafe {
            let _: () = msg_send![&*self.stream, updateContentFilter: &*filter, completionHandler: &*updated];
        }
        rx.recv().await?
    }

    pub(super) async fn follow_exclusions(&self) {
        while let Ok(windows) = self.excluded.recv().await {
            if let Err(err) = self.update_filter(&windows).await {
                eprintln!("Could not update recording exclusions: {err}");
            }
        }
    }

    pub(super) fn stop(&self) {
        // Disconnect the encoder without waiting for a native stop callback.
        if self.delegate.ivars().frames.lock().take().is_some() {
            stop_capture(&self.stream);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.delegate.ivars().events.close();
        self.stop();
    }
}
