use super::payload;
use andthen_application::markup;
use image::{ImageDecoder, ImageFormat, ImageReader};
use std::io::Cursor;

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
