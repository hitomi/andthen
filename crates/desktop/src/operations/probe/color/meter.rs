//! A colorimeter supplies two RGB readings and a black reference strip.
//! Import the swatch temporarily, with the reference excluded from sampling.
use super::*;
use andthen_application::markup;
use andthen_application::{content::Origin, content::Reader, content::access::Intent};
use std::io::Cursor;

pub(super) fn read(
    reader: &Reader,
    connected: &std::cell::Cell<bool>,
    sample: impl FnOnce() -> [[u8; 3]; 2],
) -> Result<Selection, Error> {
    if !connected.get() {
        return Err(Error::Denied);
    }
    let permit = reader.begin(Origin::Import, Intent::Preview)?;
    let pair = sample();
    let swatch = image::RgbImage::from_fn(64, 64, |x, y| {
        image::Rgb(if y < 32 {
            [0; 3]
        } else {
            pair[usize::from(x >= 32)]
        })
    });
    let mut bytes = Cursor::new(Vec::new());
    swatch
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|_| Error::Invalid)?;
    let seal = markup::flattened(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>version</key><integer>1</integer><key>marks</key><array/>
<key>sealedMasks</key><array><array><array><real>0</real><real>0</real></array>
<array><real>1</real><real>0.5</real></array></array></array></dict></plist>"#,
        64,
        64,
    )
    .ok_or(Error::Invalid)?;
    if !connected.get() {
        return Err(Error::Denied);
    }
    permit.image(bytes.into_inner().into(), Some(seal.into()))
}
