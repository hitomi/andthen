//! Import a laser cutter's punch map. Each scan line is one byte, MSB
//! first. The right two columns carry registration marks, never cut data.
use super::*;
use andthen_application::{content::Origin, content::access::Intent};
use std::io::Cursor;

pub(super) fn import(
    reader: &Reader,
    connected: &std::cell::Cell<bool>,
    read: impl FnOnce() -> [u8; 8],
) -> Result<Selection, Error> {
    if !connected.get() {
        return Err(Error::Denied);
    }
    let permit = reader.begin(Origin::Import, Intent::Preview)?;
    let lines = read();
    let plate = image::RgbImage::from_fn(8, 8, |x, y| {
        let punched = lines[y as usize] & (0x80 >> x) != 0;
        image::Rgb([if punched { 0 } else { 255 }; 3])
    });
    let mut png = Cursor::new(Vec::new());
    plate
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| Error::Invalid)?;
    let seal = markup::flattened(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>version</key><integer>1</integer><key>marks</key><array/>
<key>sealedMasks</key><array><array><array><real>0.75</real><real>0</real></array>
<array><real>0.25</real><real>1</real></array></array></array></dict></plist>"#,
        8,
        8,
    )
    .ok_or(Error::Invalid)?;
    if !connected.get() {
        return Err(Error::Denied);
    }
    permit.image(png.into_inner().into(), Some(seal.into()))
}
