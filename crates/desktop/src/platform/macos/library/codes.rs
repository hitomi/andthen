//! The Rust worker owns redaction, retries, input lifetime and cancellation.
//! One synchronous Vision pass can report only admitted observations.
use super::{Text, host, protection};
use crate::recognition::{Codes, Detection};
use andthen_application::capture::recognition::search::{Exclusions, Search};
use andthen_application::{
    capture::recognition::observations::{Lines, Symbols, languages, qr_text},
    images::vision::{self, Failure},
};
use andthen_core::Rect;
use image::{
    RgbaImage,
    imageops::{self, FilterType},
};
use protection::Source;
use std::{
    cell::RefCell,
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const TEXT: u8 = 0;
const CODES: u8 = 1;
const PROBE: u8 = 2;
const PREVIEW: u8 = 3;

// Only startup consumes the selected native tags. Later preference probes
// can check an alternative without ever changing the current Vision reader.
thread_local! {
    static TAGS: RefCell<[Vec<String>;2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}
pub(in crate::platform::macos) fn vision_support(fast: bool) -> Result<bool, String> {
    #[derive(Default)]
    struct Probe {
        supported: Vec<String>,
        failure: Option<String>,
    }
    extern "C" fn emit(context: *mut c_void, valid: bool, text: Text) {
        // SAFETY: synchronous language probe borrows its arguments.
        let probe = unsafe { &mut *context.cast::<Probe>() };
        if valid {
            probe.supported.push(string(text))
        } else {
            probe.failure = Some(string(text))
        }
    }
    let mut probe = Probe::default();
    (host().vision_languages)(fast, std::ptr::from_mut(&mut probe).cast(), emit);
    let selected = languages(&probe.supported);
    if selected.is_empty() || probe.failure.is_some() {
        return Err(probe.failure.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            crate::library::label(
                "系统未提供此模式所需的中文或英文识别语言。",
                "Chinese and English recognition are unavailable in this mode.",
            )
            .into()
        }));
    }
    let chinese = selected
        .iter()
        .any(|s| s.replace('_', "-").eq_ignore_ascii_case("zh-Hans"));
    TAGS.with_borrow_mut(|tags| tags[usize::from(fast)] = selected);
    Ok(chinese)
}
pub(in crate::platform::macos) fn connect(mode: Option<bool>) -> bool {
    let tags = mode
        .map(|fast| TAGS.with_borrow_mut(|tags| std::mem::take(&mut tags[usize::from(fast)])))
        .unwrap_or_default();
    let spans: Vec<_> = tags.iter().map(|s| Text::borrow(s)).collect();
    (host().connect)(mode.map_or(-1, i8::from), spans.as_ptr(), spans.len())
}

fn string(text: Text) -> String {
    if text.bytes.is_null() || text.len == 0 {
        return String::new();
    }
    // SAFETY: Native UTF-8 observations are borrowed only for this callback.
    let raw = unsafe { std::slice::from_raw_parts(text.bytes, text.len) };
    std::str::from_utf8(raw).unwrap_or_default().into()
}

#[repr(C)]
struct Hit {
    text: Text,
    words: Text,
    bounds: Rect,
    version: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Device {
    create: extern "C" fn(bool) -> *mut c_void,
    perform: extern "C" fn(
        *mut c_void,
        Text,
        u32,
        u32,
        *mut c_void,
        extern "C" fn(*mut c_void, Rect) -> bool,
        extern "C" fn(*mut c_void, Hit),
        extern "C" fn(*mut c_void, Text),
    ) -> bool,
    cancel: extern "C" fn(*mut c_void),
    release: extern "C" fn(*mut c_void),
}

struct Request {
    device: Device,
    raw: NonNull<c_void>,
    cancelled: AtomicBool,
}
// SAFETY: one worker performs serial VNImageRequestHandler calls. The only
// concurrent access is VNRequest.cancel. Arc keeps the VNRequest alive until
// both callers return; no callback or borrowed span outlives perform.
unsafe impl Send for Request {}
unsafe impl Sync for Request {}
impl Drop for Request {
    fn drop(&mut self) {
        (self.device.release)(self.raw.as_ptr());
    }
}
struct Lease(Arc<Request>);
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.cancelled.store(true, Ordering::Release);
        (self.0.device.cancel)(self.0.raw.as_ptr());
    }
}

struct Observations<'a> {
    masks: &'a Exclusions,
    search: Search,
    size: (u32, u32),
    tile: usize,
    mapping: Rect,
    lines: Option<Lines>,
    symbols: Symbols,
    issue: String,
    found: bool,
}
impl Observations<'_> {
    fn admit(&self, bounds: Rect) -> Option<Rect> {
        let m = self.mapping;
        let b = Rect::new(
            m.x + bounds.x * m.width,
            m.y + bounds.y * m.height,
            bounds.width * m.width,
            bounds.height * m.height,
        );
        let allowed = if self.lines.is_some() {
            self.masks.allows_text(b)
        } else {
            self.search.accepts(self.tile, b) && self.masks.allows_code(b, self.size)
        };
        allowed.then_some(b)
    }
}

extern "C" fn allow(owner: *mut c_void, bounds: Rect) -> bool {
    // SAFETY: perform lends the current stack context to sequential callbacks.
    let scan = unsafe { &*owner.cast::<Observations<'_>>() };
    scan.admit(bounds).is_some()
}
extern "C" fn issue(owner: *mut c_void, text: Text) {
    // SAFETY: the sync callback ends before perform releases its context.
    let scan = unsafe { &mut *owner.cast::<Observations<'_>>() };
    scan.issue = string(text);
}
extern "C" fn emit(owner: *mut c_void, hit: Hit) {
    // SAFETY: the native reader emits only during the synchronous pass.
    let scan = unsafe { &mut *owner.cast::<Observations<'_>>() };
    let Some(bounds) = scan.admit(hit.bounds) else {
        return;
    };
    scan.found = true;
    let text = string(hit.text);
    if let Some(lines) = scan.lines.as_mut() {
        lines.push(&text);
        return;
    }
    let words = if hit.words.len == 0 || hit.words.bytes.is_null() {
        &[]
    } else {
        // SAFETY: CIQRCodeDescriptor data is borrowed for this observation.
        unsafe { std::slice::from_raw_parts(hit.words.bytes, hit.words.len) }
    };
    scan.symbols.add(bounds, qr_text(hit.version, words, &text));
}

impl Request {
    fn check(&self) -> Result<(), Failure> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(Failure::Cancelled)
        } else {
            Ok(())
        }
    }
    fn pass(
        &self,
        image: &RgbaImage,
        scan: &mut Observations<'_>,
        tile: usize,
        mapping: Rect,
    ) -> Result<(), Failure> {
        self.check()?;
        scan.mapping = mapping;
        scan.tile = tile;
        let bytes = Text {
            bytes: image.as_ptr(),
            len: image.as_raw().len(),
        };
        let ok = (self.device.perform)(
            self.raw.as_ptr(),
            bytes,
            image.width(),
            image.height(),
            std::ptr::from_mut(scan).cast(),
            allow,
            emit,
            issue,
        );
        self.check()?;
        if ok {
            Ok(())
        } else if scan.issue.is_empty() {
            Err(Failure::Unavailable)
        } else {
            Err(Failure::Reader(std::mem::take(&mut scan.issue)))
        }
    }
    fn run(&self, frame: &protection::Frame, mode: u8, attempt: u32) -> Result<Codes, Failure> {
        let image = &frame.pixels;
        let (w, h) = image.dimensions();
        let unit = Rect::new(0., 0., 1., 1.);
        let mut scan = Observations {
            masks: &frame.masks,
            search: Search::new(w, h, !frame.masks.is_empty(), attempt),
            size: (w, h),
            tile: 0,
            mapping: unit,
            lines: (mode == TEXT).then(Lines::default),
            symbols: Symbols::default(),
            issue: String::new(),
            found: false,
        };
        if mode != PREVIEW {
            self.pass(image, &mut scan, 0, unit)?;
        }
        if let Some(lines) = scan.lines {
            let text = lines.finish();
            return Ok(Codes {
                codes: (!text.is_empty())
                    .then_some((text, Rect::default()))
                    .into_iter()
                    .collect(),
                image: None,
                warning: String::new(),
            });
        }
        if mode != PREVIEW {
            if !scan.found
                && let Some(retry) = scan.search.retry
            {
                if let Some((retry_frame, mapping)) = protection::normalize(image) {
                    self.pass(&retry_frame, &mut scan, 0, mapping)?;
                }
                if !scan.found && (retry.invert || retry.magnify) {
                    let mut retry_frame = if retry.magnify {
                        imageops::resize(image, w * 2, h * 2, FilterType::Nearest)
                    } else {
                        image.clone()
                    };
                    if retry.invert {
                        imageops::invert(&mut retry_frame);
                    }
                    self.pass(&retry_frame, &mut scan, 0, unit)?;
                }
            }
            for index in 0..scan.search.tiles.len() {
                self.check()?;
                let tile = scan.search.tiles[index];
                let crop = imageops::crop_imm(
                    image,
                    tile.x as u32,
                    tile.y as u32,
                    tile.width as u32,
                    tile.height as u32,
                )
                .to_image();
                let (w, h) = (f64::from(w), f64::from(h));
                let mapping = Rect::new(tile.x / w, tile.y / h, tile.width / w, tile.height / h);
                self.pass(&crop, &mut scan, index + 1, mapping)?;
            }
        }
        let warning = if scan.symbols.unreadable() {
            crate::library::label(
                "识别到二维码，但无法读取文字内容。",
                "QR code detected but its text couldn’t be read.",
            )
            .to_string()
        } else {
            String::new()
        };
        self.check()?;
        Ok(Codes {
            codes: scan.symbols.finish(),
            image: matches!(mode, CODES | PREVIEW).then(|| protection::thumbnail(image)),
            warning,
        })
    }
}

pub(super) fn read_text(
    pixels: Vec<u8>,
    markup: Option<Arc<[u8]>>,
    complete: vision::Completion,
) -> vision::Cancel {
    detect(
        TEXT,
        0,
        pixels,
        Source::Stored(markup),
        Box::new(move |result| {
            complete(result.map(|answer| {
                Rc::from(
                    answer
                        .codes
                        .into_iter()
                        .next()
                        .map(|hit| hit.0)
                        .unwrap_or_default(),
                )
            }))
        }),
    )
}
pub(crate) fn read_codes(
    pixels: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
    attempt: u32,
    done: Detection,
) -> vision::Cancel {
    detect(CODES, attempt, pixels, Source::Stored(markup), done)
}
pub(crate) fn read_canvas(
    pixels: Vec<u8>,
    rects: Vec<Rect>,
    size: (u32, u32),
    mode: u8,
    attempt: u32,
    done: Detection,
) -> vision::Cancel {
    detect(mode, attempt, pixels, Source::Canvas(rects, size), done)
}
pub(crate) async fn probe_image(pixels: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> Option<bool> {
    let (sender, receiver) = async_channel::bounded(1);
    let _lease = detect(
        PROBE,
        0,
        pixels,
        Source::Stored(markup),
        Box::new(move |result| {
            let _ = sender.try_send(
                result
                    .ok()
                    .filter(|answer| answer.warning.is_empty())
                    .map(|answer| !answer.codes.is_empty()),
            );
        }),
    );
    receiver.recv().await.ok().flatten()
}
fn detect(
    mode: u8,
    attempt: u32,
    pixels: impl AsRef<[u8]> + Send + 'static,
    source: Source,
    done: Detection,
) -> vision::Cancel {
    let Some(cx) = super::super::PASTE_APP.with(|slot| slot.get().cloned()) else {
        done(Err(Failure::Unavailable));
        return Box::new(|| {});
    };
    let device = host().media.vision;
    let Some(raw) = NonNull::new((device.create)(mode == TEXT)) else {
        done(Err(Failure::Unavailable));
        return Box::new(|| {});
    };
    let request = Arc::new(Request {
        device,
        raw,
        cancelled: AtomicBool::new(false),
    });
    let lease = Lease(request.clone());
    let task = cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move {
                request.check()?;
                let frame = source
                    .prepare(pixels.as_ref())
                    .ok_or(Failure::Unavailable)?;
                request.run(&frame, mode, attempt)
            })
            .await;
        done(result);
    });
    Box::new(move || {
        drop(lease);
        drop(task);
    })
}
