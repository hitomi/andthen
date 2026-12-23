use super::*;

fn raster() -> Raster {
    Raster::rgba(
        &[
            237, 2, 1, 255, 0, 128, 3, 255, 34, 133, 203, 0, 0, 128, 3, 255, 237, 2, 1, 255, 237,
            2, 1, 255,
        ],
        3,
        2,
        None,
    )
    .unwrap()
}
#[test]
fn original_and_preview_share_safe_coordinates_and_clip_the_palette() {
    let image = raster();
    assert_eq!(image.at(Pixel { x: 0, y: 0 }), Some(Rgb([237, 2, 1])));
    assert_eq!(image.at(Pixel { x: 2, y: 0 }), None);
    assert_eq!(image.at(Pixel { x: -1, y: 1 }), None);
    assert_eq!(
        image.palette(Rect::new(1., 0., 2., 1.), || false),
        vec![Rgb([0, 128, 3])]
    );
    assert_eq!(
        image.palette(Rect::new(1., 1., 3., 1.), || false),
        vec![Rgb([237, 2, 1])]
    );
    assert!(
        image
            .palette(Rect::new(4., 0., 1., 1.), || false)
            .is_empty()
    );
    assert!(Raster::rgba(&[255; 4], 1, 1, Some(b"unreadable exclusions")).is_none());
    assert!(Raster::rgba(&[255; 4], 2, 1, None).is_none());
    let colors = [Rgb([20, 40, 130]), Rgb([237, 2, 1])];
    let mut strip = strip(&colors, true).unwrap();
    let png = crate::markup::portable::visible_png(&mut strip).unwrap();
    let decoded = Raster::decode(&png, None, false).unwrap();
    assert_eq!(decoded.size(), (320, 192));
    assert_eq!(decoded.at(Pixel { x: 159, y: 0 }), Some(colors[0]));
    assert_eq!(decoded.at(Pixel { x: 160, y: 0 }), Some(colors[1]));
    assert_eq!(decoded.at(Pixel { x: 160, y: 166 }), Some(Rgb([255; 3])));
    assert!((0..160).any(|x| decoded.at(Pixel { x, y: 174 }) == Some(Rgb([21, 21, 22]))));
    let gray = Raster::decode(&png, None, true).unwrap();
    let Rgb([r, g, b]) = gray.at(Pixel::default()).unwrap();
    assert_eq!((r, g), (g, b));
    assert_eq!(colors[1].hex(), "#ED0201");
    assert_eq!(colors[0].label(true), "rgb(20, 40, 130)");
}
#[test]
fn picks_and_regions_roundtrip_without_replacing_icc_or_reviving_a_drag() {
    let mut existing = plist::Dictionary::new();
    existing.insert("effect".into(), "proof".into());
    existing.insert("profile".into(), "Output.icc".into());
    let mut inspector = Inspector::restore(&existing);
    let mut encoded = existing.clone();
    let image = raster();
    let run = |i: &mut Inspector, op: &str, id: &str, value: &str| {
        i.apply(op, id, value, Some(&image)).unwrap()
    };
    run(&mut inspector, "beginSample", "", "");
    assert_eq!(
        run(&mut inspector, "pick", "", "[2,0]").effect,
        Effect::Blocked
    );
    assert!(inspector.points().is_empty());
    assert!(run(&mut inspector, "pick", "", "[0,0]").save);
    inspector.update(&mut encoded).unwrap();
    assert!(run(&mut inspector, "move", "", "[1,0]").save);
    inspector.update(&mut encoded).unwrap();
    assert_eq!(
        Inspector::restore(&encoded).points(),
        &[Pixel { x: 1, y: 0 }]
    );
    assert_eq!(
        run(&mut inspector, "release", "", "[1,0]").effect,
        Effect::Brief
    );
    run(&mut inspector, "nudge", "down", "");
    assert!(inspector.checked("0", "1,0").is_none());
    assert_eq!(inspector.checked("0", "1,1"), Some(Pixel { x: 1, y: 1 }));
    run(&mut inspector, "source", "original", "");
    run(&mut inspector, "format", "RGB", "");
    run(&mut inspector, "automatic", "1", "");
    run(&mut inspector, "labels", "", "");
    run(&mut inspector, "visible", "", "");
    run(&mut inspector, "chooseRange", "", "");
    run(&mut inspector, "rangeEnd", "", "[2,1,1,1]");
    inspector.update(&mut encoded).unwrap();
    let mut bytes = Vec::new();
    plist::to_writer_binary(&mut bytes, &encoded).unwrap();
    let mut encoded: plist::Dictionary = plist::from_bytes(&bytes).unwrap();
    assert_eq!(encoded.get("profile"), existing.get("profile"));
    assert_eq!(encoded.get("effect"), existing.get("effect"));
    let mut restored = Inspector::restore(&encoded);
    assert!(restored.rgb && restored.original);
    assert!(!restored.change.settings.visible);
    assert!(restored.change.settings.labels && restored.change.settings.automatic);
    assert_eq!(restored.change.settings.region, Rect::new(1., 1., 2., 1.));
    assert_eq!(restored.points(), inspector.points());
    run(&mut restored, "beginSample", "", "");
    assert!(!run(&mut restored, "release", "", "[0,1]").save);
    run(&mut restored, "full", "", "");
    restored.update(&mut encoded).unwrap();
    assert!(!encoded.contains_key("region"));
    run(&mut restored, "endSample", "", "");
    assert!(restored.apply("delete", "", "", Some(&image)).is_none());
}
