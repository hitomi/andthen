//! Windows supplies local OCR. Detection, protected pixels, publication,
//! menu identity, retries and result delivery belong to the shared layers.
use crate::{overlay, recognition};
use andthen_application::{
    capture::recognition::{composite::Composite, observations::Lines},
    images::vision::{self, Failure},
    pins::registry::managed::Monitor,
};
use andthen_core::Rect;
use gpui::AsyncApp;
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

thread_local! {
    static APP: OnceCell<AsyncApp>=const{OnceCell::new()};
    static MENU:Cell<Option<u64>>=const{Cell::new(None)};
}
pub(super) fn install(cx: &AsyncApp) {
    APP.with(|s| {
        let _ = s.set(cx.clone());
    });
}
pub(super) fn context() -> Option<AsyncApp> {
    APP.with(|s| s.get().cloned())
}
pub(crate) fn area(anchor: Rect) -> Option<Rect> {
    Monitor::best(anchor, &super::pin_panel::screens()).map(Monitor::area)
}
pub(crate) fn open_menu(token: u64, _: &str, key: &str) {
    MENU.set(Some(token));
    overlay::update(
        token,
        overlay::Frame::Readout(crate::recognition::Update::Menu(Some(key.into()))),
    )
}
pub(crate) fn close_for(token: u64) -> bool {
    if MENU.get() != Some(token) {
        return false;
    }
    MENU.set(None);
    overlay::update(
        token,
        overlay::Frame::Readout(crate::recognition::Update::Menu(None)),
    );
    true
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: one matching successful initialization on this thread.
        unsafe { RoUninitialize() }
    }
}
// The native engine uses the system language profile. Do not advertise
// Vision speed presets or startup-only switches on this platform.
pub(crate) async fn language() -> Option<String> {
    let (send, reply) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("andthen-ocr-language".into())
        .spawn(move || {
            // SAFETY: new MTA thread; the apartment guard balances initialization.
            if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                return;
            }
            let _apartment = Apartment;
            let tag = OcrEngine::TryCreateFromUserProfileLanguages()
                .and_then(|engine| engine.RecognizerLanguage())
                .and_then(|language| language.LanguageTag());
            if let Ok(tag) = tag {
                let _ = send.try_send(tag.to_string());
            }
        })
        .ok()?;
    reply.recv().await.ok()
}

fn recognize(bytes: &[u8], markup: Option<&[u8]>, cancel: &AtomicBool) -> Result<String, Failure> {
    recognize_input(|side| Composite::load(bytes, markup, side), cancel)
}
fn recognize_input(
    load: impl FnOnce(u32) -> Option<Composite>,
    cancel: &AtomicBool,
) -> Result<String, Failure> {
    // SAFETY: the reader owns a new dedicated MTA thread.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| Failure::Unavailable)?;
    let _apartment = Apartment;
    let engine =
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| Failure::Unavailable)?;
    let side = OcrEngine::MaxImageDimension().map_err(|_| Failure::Unavailable)?;
    let input = load(side.min(4096)).ok_or(Failure::Unavailable)?;
    if cancel.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
    fn run(
        input: &Composite,
        engine: OcrEngine,
        cancel: &AtomicBool,
    ) -> windows::core::Result<String> {
        let (w, h) = input.pixels.dimensions();
        let writer = DataWriter::new()?;
        writer.WriteBytes(input.pixels.as_raw())?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &writer.DetachBuffer()?,
            BitmapPixelFormat::Gray8,
            w as i32,
            h as i32,
        )?;
        let task = engine.RecognizeAsync(&bitmap)?;
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        // AsyncStatus::Started is the only nonterminal status. Wait on this
        // MTA worker so a cancelled scan can release its slot promptly.
        while task.Status()?.0 == 0 {
            if cancel.load(Ordering::Acquire) || std::time::Instant::now() >= deadline {
                let _ = task.Cancel();
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::E_ABORT,
                ));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let answer = task.GetResults()?;
        let (w, h) = (f64::from(w), f64::from(h));
        let mut lines = Lines::default();
        for line in answer.Lines()? {
            let words = line.Words()?;
            let mut visible = words.Size()? > 0;
            for word in words {
                let r = word.BoundingRect()?;
                if !input.allowed(Rect::new(
                    f64::from(r.X) / w,
                    f64::from(r.Y) / h,
                    f64::from(r.Width) / w,
                    f64::from(r.Height) / h,
                )) {
                    visible = false;
                    break;
                }
            }
            if visible {
                lines.push(&line.Text()?.to_string());
            }
        }
        Ok(lines.finish())
    }
    run(&input, engine, cancel).map_err(|_| Failure::Unavailable)
}

pub(crate) fn read_canvas(
    pixels: Vec<u8>,
    rects: Vec<Rect>,
    size: (u32, u32),
    mode: u8,
    attempt: u32,
    done: recognition::Detection,
) -> vision::Cancel {
    let Some(cx) = context() else {
        done(Err(Failure::Unavailable));
        return Box::new(|| {});
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let task = cx.spawn(async move |cx| {
        let load = move |side| Composite::projected(&pixels, rects, size, side);
        let result = if mode == 0 {
            let (tx, rx) = async_channel::bounded(1);
            let _ = std::thread::Builder::new()
                .name("andthen-canvas-ocr".into())
                .spawn(move || {
                    let _ = tx.try_send(recognize_input(load, &stop));
                });
            rx.recv()
                .await
                .unwrap_or(Err(Failure::Unavailable))
                .map(|text| recognition::Codes {
                    codes: (!text.is_empty())
                        .then_some((text, Rect::default()))
                        .into_iter()
                        .collect(),
                    image: None,
                    warning: String::new(),
                })
        } else {
            cx.background_executor()
                .spawn(async move {
                    let input =
                        load(if mode == 2 { 1600 } else { 3200 }).ok_or(Failure::Unavailable)?;
                    if stop.load(Ordering::Acquire) {
                        return Err(Failure::Cancelled);
                    }
                    let codes = if mode == 3 {
                        Vec::new()
                    } else {
                        input.codes(attempt)
                    };
                    Ok(recognition::Codes {
                        codes,
                        image: (mode != 2).then(|| input.thumbnail()),
                        warning: String::new(),
                    })
                })
                .await
        };
        done(result)
    });
    Box::new(move || {
        cancelled.store(true, Ordering::Release);
        drop(task)
    })
}

pub(crate) fn read(
    bytes: Vec<u8>,
    markup: Option<Arc<[u8]>>,
    done: vision::Completion,
) -> vision::Cancel {
    let Some(cx) = context() else {
        done(Err(Failure::Unavailable));
        return Box::new(|| {});
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let worker = cancelled.clone();
    let (tx, rx) = async_channel::bounded(1);
    // Never block a GPUI worker on a COM apartment or a WinRT operation.
    let _ = std::thread::Builder::new()
        .name("andthen-ocr".into())
        .spawn(move || {
            let result = recognize(&bytes, markup.as_deref(), &worker);
            let _ = tx.try_send(result);
        });
    let valid = cancelled.clone();
    cx.spawn(async move |_| {
        let result = rx.recv().await.unwrap_or(Err(Failure::Unavailable));
        if !valid.load(Ordering::Acquire) {
            done(result.map(Rc::from));
        }
    })
    .detach();
    Box::new(move || cancelled.store(true, Ordering::Release))
}

pub(crate) async fn probe_image(bytes: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> Option<bool> {
    context()?
        .background_executor()
        .spawn(async move {
            let input = Composite::load(&bytes, markup.as_deref(), 1600)?;
            Some(!input.codes(0).is_empty())
        })
        .await
}
fn scan_image(bytes: &[u8], markup: Option<&[u8]>, n: u32) -> Result<recognition::Codes, Failure> {
    let input = Composite::load(bytes, markup, 3200).ok_or(Failure::Unavailable)?;
    Ok(recognition::Codes {
        codes: input.codes(n),
        image: Some(input.thumbnail()),
        warning: String::new(),
    })
}
pub(crate) fn read_codes(
    bytes: Arc<[u8]>,
    markup: Option<Arc<[u8]>>,
    n: u32,
    complete: recognition::Detection,
) -> vision::Cancel {
    let Some(cx) = context() else {
        complete(Err(Failure::Unavailable));
        return Box::new(|| {});
    };
    let task = cx.spawn(async move |cx| {
        let answer = cx
            .background_executor()
            .spawn(async move { scan_image(&bytes, markup.as_deref(), n) })
            .await;
        complete(answer);
    });
    Box::new(move || drop(task))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires Windows OCR and installed language resources"]
    fn winrt_accepts_opaque_grayscale_on_a_background_apartment() {
        let result = std::thread::spawn(|| {
            let image = image::GrayImage::from_pixel(180, 80, image::Luma([255]));
            let mut png = std::io::Cursor::new(Vec::new());
            image.write_to(&mut png, image::ImageFormat::Png).unwrap();
            recognize(&png.into_inner(), None, &AtomicBool::new(false))
        })
        .join()
        .unwrap();
        assert!(matches!(result,Ok(text) if text.is_empty()));
    }
}
