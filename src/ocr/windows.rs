use super::{Line, Span};
use anyhow::{Context as _, Result, ensure};
use image::RgbaImage;
use windows::{
    Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::S_OK,
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
};

pub(super) fn recognize(image: &RgbaImage) -> Result<Vec<Line>> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // Balance initialization on this worker after releasing the WinRT objects.
            unsafe { RoUninitialize() };
        }
    }
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let _apartment = Apartment;

    let (width, height) = image.dimensions();
    let limit = OcrEngine::MaxImageDimension()?;
    ensure!(
        width.max(height) <= limit,
        "Windows OCR supports images up to {limit} pixels per side"
    );
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .context("Windows OCR is unavailable for the current user languages")?;
    let writer = DataWriter::new()?;
    writer.WriteBytes(&image::imageops::grayscale(image))?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        width.try_into()?,
        height.try_into()?,
        BitmapAlphaMode::Ignore,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;

    // Windows reports upright word boxes and a clockwise rotation about the image center.
    let angle = match result.TextAngle() {
        Ok(angle) => angle.Value()? as f32,
        Err(error) if error.code() == S_OK => 0.0, // A null IReference means no angle.
        Err(error) => return Err(error.into()),
    };
    let (sin, cos) = angle.to_radians().sin_cos();
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    let corners = |left, top, right, bottom| {
        [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]| {
            let (x, y) = (x - cx, y - cy);
            [cx + x * cos - y * sin, cy + x * sin + y * cos]
        })
    };

    let lines = result.Lines()?;
    let mut output = Vec::new();
    for i in 0..lines.Size()? {
        let line = lines.GetAt(i)?;
        let words = line.Words()?;
        let mut spans = Vec::new();
        let (mut left, mut top) = (f32::INFINITY, f32::INFINITY);
        let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
        for j in 0..words.Size()? {
            let word = words.GetAt(j)?;
            let rect = word.BoundingRect()?;
            let (x, y) = (rect.X + rect.Width, rect.Y + rect.Height);
            left = left.min(rect.X);
            top = top.min(rect.Y);
            right = right.max(x);
            bottom = bottom.max(y);
            spans.push(Span {
                text: word.Text()?.to_string(),
                corners: corners(rect.X, rect.Y, x, y),
            });
        }
        ensure!(
            !spans.is_empty(),
            "Windows OCR returned a line without words"
        );
        output.push(Line {
            text: line.Text()?.to_string(),
            corners: corners(left, top, right, bottom),
            confidence: None,
            spans,
        });
    }
    Ok(output)
}
