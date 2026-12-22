use super::*;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
fn png_fixture(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    let mut out = vec![];
    PngEncoder::new(&mut out)
        .write_image(
            &rgba.repeat((width * height) as usize),
            width,
            height,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    out
}
#[test]
fn mapped_input_is_released_and_preview_is_straight_bgra_including_transparency() {
    let frame = preview_pixels(&png_fixture(5, 3, [255, 0, 0, 127]), 10, true).unwrap();
    assert_eq!((frame.width, frame.height), (5, 3));
    assert!(
        frame
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| *p == [0, 0, 255, 127])
    );
    let src = png_fixture(1024, 512, [0, 255, 0, 90]);
    let import = inspect(&src).unwrap();
    assert_eq!((import.width, import.height), (1024, 512));
    assert!(import.thumbnail.starts_with(b"\x89PNG"));
    let preview = preview_pixels(&import.thumbnail, 440, true).unwrap();
    assert_eq!((preview.width, preview.height), (440, 220));
    assert_eq!(preview.bgra[3], 90);
}
#[test]
fn originals_must_be_complete_before_preview_or_admission() {
    let mut src = png_fixture(17, 19, [11, 43, 61, 255]);
    assert!(readable_image(&src));
    assert!(preview_pixels(&src, 0, true).is_none());
    src.truncate(src.len() - 12);
    assert!(!readable_image(&src));
    assert!(preview_pixels(&src, 10, true).is_none());
    assert!(inspect(&src).is_none());
    assert!(raster(&[], false).is_none());
    assert!(png(b"not an image").is_none());
}
#[test]
fn portrait_orientation_is_shared_by_metadata_preview_and_export() {
    let src = png_fixture(64, 96, [37, 92, 143, 255]);
    let raw = Source::new(&src).unwrap().scaled(96).unwrap();
    let orientation = Options::from_CFType_pairs(&[(
        key(unsafe { kCGImagePropertyOrientation }),
        CFNumber::from(6).as_CFType(),
    )]);
    let jpg = encode(&raw, "public.jpeg", Some(orientation)).unwrap();
    let metadata = raster(&jpg, false).unwrap();
    assert_eq!((metadata.width, metadata.height), (96, 64));
    let frame = preview_pixels(&jpg, 48, true).unwrap();
    assert_eq!((frame.width, frame.height), (48, 32));
    let exported = png(&jpg).unwrap();
    let image = image::load_from_memory(&exported).unwrap();
    assert_eq!((image.width(), image.height()), (96, 64));
}

#[test]
fn editors_reject_unreadable_originals_or_layers_without_falling_back_to_flat_pixels() {
    use super::super::restore_artwork;
    let original = png_fixture(37, 23, [12, 55, 101, 255]);
    let doc = restore_artwork(&original, None).unwrap();
    let shared = doc.clone();
    assert!(doc.same(&shared));
    assert_eq!(doc.edit_state(), (0, false));
    assert!(restore_artwork(&original, Some(b"broken layer data")).is_none());
    assert!(restore_artwork(&original, Some(&[])).is_none());
    assert!(restore_artwork(&original[..original.len() - 12], None).is_none());
}

#[test]
fn editing_decodes_native_size_straight_rgba_and_rejects_partial_frames() {
    let mut png = png_fixture(4097, 2, [255, 0, 0, 127]);
    let image = decode_full(&png).unwrap();
    assert_eq!(image.dimensions(), (4097, 2));
    assert_eq!(image[(4096, 1)].0, [255, 0, 0, 127]);
    png.truncate(png.len() - 12);
    assert!(decode_full(&png).is_none());
    assert!(!valid_size(16385, 1, 16384));
    assert!(!valid_size(16384, 8193, 16384));
}
