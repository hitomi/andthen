use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// Files stay references until an operation needs their contents.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Content {
    Text(Arc<str>),
    Path(PathBuf),
    // History saves image bytes in the library and records the resulting path.
    #[serde(skip)]
    Image {
        bytes: Arc<Vec<u8>>,
        #[serde(skip)]
        mime: &'static str,
    },
}

impl Content {
    /// Read an explicitly selected file on a worker. A plain path stays a path until then.
    pub fn read(self) -> anyhow::Result<Self> {
        let mime = self.mime();
        let Self::Path(path) = self else {
            return Ok(self);
        };
        anyhow::ensure!(path.is_file(), "Expected a regular file");
        if mime.starts_with("image/") {
            Ok(Self::Image {
                bytes: std::fs::read(path)?.into(),
                mime,
            })
        } else if mime.starts_with("text/") {
            Ok(std::fs::read_to_string(path)?.into())
        } else {
            anyhow::bail!("Unsupported file type")
        }
    }

    pub fn png(pixels: &image::RgbaImage) -> anyhow::Result<Self> {
        Ok(Self::Image {
            mime: "image/png",
            bytes: Arc::new(image_processing::encode_png(pixels)?),
        })
    }

    pub fn path_mime(path: &Path) -> &'static str {
        mime_guess::from_path(path)
            .first_raw()
            .unwrap_or("application/octet-stream")
    }

    pub const PLAIN_TEXT_MIME: &str = "text/plain";

    pub fn is_markdown(mime: &str) -> bool {
        matches!(mime, "text/markdown" | "text/x-markdown")
    }

    pub fn is_plain_or_markdown(mime: &str) -> bool {
        mime == Self::PLAIN_TEXT_MIME || Self::is_markdown(mime)
    }

    pub fn mime(&self) -> &'static str {
        match self {
            Self::Text(_) => Self::PLAIN_TEXT_MIME,
            Self::Image { mime, .. } => mime,
            Self::Path(path) => Self::path_mime(path),
        }
    }
}

impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Self::Text(text.into())
    }
}
