//! Do the PNG/DIB conversion and mask projection off the UI thread.
//! Revalidate the source on return, before opening the system pasteboard.
use super::payload;
use andthen_application::pins::registry::managed as pins;
use andthen_application::{markup, pages::delivery::media::Output};
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::{io::Cursor, sync::Arc};

pub(super) enum Source {
    Generated(Vec<u8>),
    Pin(String, pins::ImageSource),
}

enum Document {
    Generated(Output),
    Pin(Output, String, pins::ImageSource),
}

pub(super) struct Prepared(Document, Vec<u8>);

impl Source {
    pub(super) fn prepare(self, en: bool) -> Result<Prepared, String> {
        let failed = || {
            if en {
                "Could not prepare the image for copying."
            } else {
                "无法准备要复制的图片。"
            }
            .to_owned()
        };
        let document = match self {
            Self::Generated(image) => Document::Generated(Output::generated(image)),
            Self::Pin(owner, image) => {
                let bytes = image.pixels();
                let png = if bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
                    bytes.to_vec()
                } else {
                    encode(&bytes).ok_or_else(failed)?
                };
                let (w, h) = ImageReader::with_format(Cursor::new(&png), ImageFormat::Png)
                    .into_dimensions()
                    .map_err(|_| failed())?;
                let output =
                    Output::flattened(png, image.markup().as_deref(), w, h).ok_or_else(failed)?;
                Document::Pin(output, owner, image)
            }
        };
        let pixels = match &document {
            Document::Generated(o) | Document::Pin(o, ..) => o.composite.as_slice(),
        };
        let bitmap = payload::dib(pixels).ok_or_else(failed)?;
        Ok(Prepared(document, bitmap))
    }
}
impl Prepared {
    pub(super) fn finish(self, en: bool) -> Result<(Output, Vec<u8>), String> {
        let output = match self.0 {
            Document::Generated(value) => value,
            Document::Pin(value, owner, image) => {
                // Pixel and mask identities are separate. Re-editing a flattened
                // image can keep the base allocation while changing its policy.
                if !pins::original(&owner).is_some_and(|current| {
                    Arc::ptr_eq(&image.pixels(), &current.pixels())
                        && match (image.markup(), current.markup()) {
                            (None, None) => true,
                            (Some(a), Some(b)) => Arc::ptr_eq(&a, &b),
                            _ => false,
                        }
                }) {
                    return Err(if en {
                        "The pinned image changed. Copy it again."
                    } else {
                        "贴图已更改，请重新复制。"
                    }
                    .into());
                }
                value
            }
        };
        Ok((output, self.1))
    }
}

pub(super) fn flatten(image: &[u8], archive: &[u8]) -> Option<Vec<u8>> {
    let (w, h) = ImageReader::new(Cursor::new(image))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    markup::flattened(archive, w, h)
}

pub(super) fn encode(image: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(image))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut raster = payload::decode_image(Ok(decoder)).ok()?;
    raster.apply_orientation(orientation);
    let mut png = Cursor::new(Vec::new());
    raster.write_to(&mut png, ImageFormat::Png).ok()?;
    Some(png.into_inner())
}
