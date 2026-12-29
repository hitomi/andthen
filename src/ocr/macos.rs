use super::Line;
use anyhow::{Context, Result};
use image::RgbaImage;
use objc2::{AnyThread, rc::autoreleasepool};
use objc2_core_foundation::CFData;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSDictionary};
use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest};

pub(super) fn recognize(image: &RgbaImage) -> Result<Vec<Line>> {
    autoreleasepool(|_| {
        let (width, height) = (image.width() as usize, image.height() as usize);
        let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(image)))
            .context("Could not create OCR image provider")?;
        let space = CGColorSpace::new_device_rgb().context("Could not create RGB color space")?;
        // The provider owns packed, opaque RGBA pixels. No custom decode table.
        let cg_image = unsafe {
            CGImage::new(
                width,
                height,
                8,
                32,
                width * 4,
                Some(&space),
                CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0),
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .context("Could not create OCR image")?;
        // The CGImage is immutable and the options dictionary is empty.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg_image,
                &NSDictionary::new(),
            )
        };
        let request = VNRecognizeTextRequest::new();
        request.setAutomaticallyDetectsLanguage(true);
        handler.performRequests_error(&NSArray::<VNRequest>::from_slice(&[&request]))?;

        let observations = request.results().context("Missing Vision OCR results")?;
        let mut lines = Vec::with_capacity(observations.len());
        for observation in observations.iter() {
            let Some(candidate) = observation.topCandidates(1).firstObject() else {
                continue;
            };
            // Vision's rectangle corners use normalized, bottom-left coordinates.
            let corners = unsafe {
                [
                    observation.topLeft(),
                    observation.topRight(),
                    observation.bottomRight(),
                    observation.bottomLeft(),
                ]
            }
            .map(|p| {
                [
                    (p.x * width as f64) as f32,
                    ((1.0 - p.y) * height as f64) as f32,
                ]
            });
            lines.push(Line {
                text: candidate.string().to_string(),
                corners,
                confidence: Some(candidate.confidence()),
                spans: Vec::new(),
            });
        }
        Ok(lines)
    })
}
