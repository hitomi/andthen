use anyhow::{Result, ensure};
use image::{Rgba, RgbaImage, imageops};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
mod macos;
mod paddle;
#[cfg(windows)]
mod windows;

pub use paddle::PaddleModel;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", content = "model")]
pub enum Backend {
    #[default]
    System,
    Paddle(PaddleModel),
}

/// Top-left, top-right, bottom-right, bottom-left in source image pixels.
/// Each point is [x, y] measured from the image's top-left corner.
pub type Quad = [[f32; 2]; 4];

#[derive(Debug)]
pub struct Span {
    pub text: String,
    pub corners: Quad,
}

#[derive(Debug)]
pub struct Line {
    pub text: String,
    pub corners: Quad,
    /// Recognition confidence from 0 to 1 when reported by the backend.
    pub confidence: Option<f32>,
    /// Approximate character positions on Paddle, word positions on Windows.
    /// Empty when the backend only reports line positions.
    pub spans: Vec<Span>,
}

#[derive(Debug)]
pub struct Output {
    pub lines: Vec<Line>,
}

impl Output {
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Backend {
    /// Run synchronously on a worker thread. An image without text yields no lines.
    /// Recognition is local. Small and Medium download any model files missing
    /// from the cache. Use [`PaddleModel::prepare`] to download them in advance.
    pub fn recognize(self, image: &RgbaImage) -> Result<Output> {
        let (width, height) = image.dimensions();
        ensure!(width > 0 && height > 0, "Cannot recognize an empty image");
        image_processing::check_rgba(width, height)?;

        // All engines should see the same white background, even when the
        // transparent pixels contain hidden RGB data. Borrow opaque captures.
        let mut opaque;
        let image = if image.pixels().any(|pixel| pixel[3] != 255) {
            opaque = RgbaImage::from_pixel(width, height, Rgba([255; 4]));
            imageops::overlay(&mut opaque, image, 0, 0);
            &opaque
        } else {
            image
        };

        let mut lines = match self {
            #[cfg(target_os = "macos")]
            Self::System => macos::recognize(image)?,
            #[cfg(windows)]
            Self::System => windows::recognize(image)?,
            #[cfg(not(any(target_os = "macos", windows)))]
            Self::System => anyhow::bail!("System OCR is unavailable on this platform"),
            Self::Paddle(model) => model.recognize(image)?,
        };
        lines.retain(|line| !line.text.trim().is_empty());
        Ok(Output { lines })
    }
}
