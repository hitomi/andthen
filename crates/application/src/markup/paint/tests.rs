use super::*;
use gestures::Input;

pub(super) fn mark(tool: u8, a: (f64, f64), b: (f64, f64)) -> Arc<Mark> {
    let ink = Ink {
        width: 2.,
        font: 16.,
        strength: 5.,
        magnification: 2.,
        opacity: 0.7,
        color: Color {
            blue: 1.,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut m = Mark::new(tool, Point::new(a.0, a.1), ink);
    m.shape.id = [21; 16];
    m.shape.end = Point::new(b.0, b.1);
    Arc::new(m)
}
pub(super) fn doc(marks: Vec<Arc<Mark>>) -> Page {
    Page {
        sheet: Sheet {
            original: Point::new(100., 60.),
            ..Default::default()
        },
        marks,
        ..Default::default()
    }
}
fn draw(plan: &Frozen, area: Rect, pixels: Vec<u8>) -> Vec<u8> {
    let mut image = RgbaImage::from_raw(area.width as u32, area.height as u32, pixels).unwrap();
    let mut surface = Surface::new(&mut image, area.origin(), |_, _| false);
    plan.paint(&mut surface).unwrap();
    image.into_raw()
}

#[test]
fn opaque_exclusion_survives_filters_loupe_and_fractional_edges() {
    let page = doc(vec![
        mark(MASK, (11.2, 12.1), (30.8, 29.2)),
        mark(MOSAIC, (2., 3.), (39., 49.)),
        mark(LENS, (20., 22.), (71., 31.)),
        mark(BLUR, (4., 7.), (43., 54.)),
    ]);
    let frame = page.full();
    let plan = Frozen::new(&page, &[], frame).unwrap();
    let area = Clip {
        x: 11,
        y: 30,
        w: 20,
        h: 18,
    };
    let mut white = vec![255; 100 * 60 * 4];
    let expected = draw(&plan, frame, white.clone());
    area.fill(&mut white, 400, [255, 0, 0, 255]);
    let actual = draw(&plan, frame, white);
    assert_eq!(actual, expected);
    for y in 30..48 {
        for x in 11..31 {
            let i = (y * 100 + x) * 4;
            assert_eq!(&actual[i..i + 4], &[0, 0, 255, 255]);
        }
    }
    let center = (29 * 100 + 71) * 4;
    assert_eq!(&actual[center..center + 4], &[41, 41, 41, 255]);
}

#[test]
fn immutable_revision_replays_same_noise_after_undo_or_close() {
    fn worker_safe<T: Send + Sync>() {}
    worker_safe::<Frozen>();
    let source: Vec<u8> = (0..6000)
        .flat_map(|i| [i as u8, (i / 100) as u8, 0, 255])
        .collect();
    for t in [MOSAIC, BLUR] {
        let mut page = doc(vec![mark(t, (10., 8.), (86., 55.))]);
        let f = page.full();
        let first = Frozen::new(&page, &[], f).unwrap();
        let expected = draw(&first, f, source.clone());
        Arc::make_mut(&mut page.marks[0]).shape.id[15] += 1;
        let later = Frozen::new(&page, &[], f).unwrap();
        drop(page);
        assert_ne!(draw(&later, f, source.clone()), expected);
        assert_eq!(draw(&first, f, source.clone()), expected);
    }
}

#[test]
fn gesture_uses_dirty_tile_over_solids_and_replays_under_filters() {
    for tool in [MASK, BLUR] {
        let layer = mark(tool, (11., 11.), (22., 22.));
        let metric = Metrics {
            content: layer.stroke().bounds(&[]),
            ..Default::default()
        };
        let mut canvas = Canvas::new(doc(vec![layer.clone()]));
        let mut event = Input {
            tool: PEN,
            point: Point::new(8., 8.),
            style: layer.shape.style,
            scale: 1.,
            clicks: 1,
            ..Default::default()
        };
        assert_eq!(canvas.press(event, &[metric]), gestures::Effect::Preview);
        event.point = Point::new(30., 30.);
        canvas.drag(event, false);
        let f = canvas.page().full();
        let (plan, tile) = preview(&canvas, &[metric], Metrics::default(), f).unwrap();
        assert_eq!(tile == Rect::default(), tool == BLUR);
        canvas.drag(event, true);
        let complete = Frozen::new(canvas.page(), &[], f).unwrap();
        let reference = draw(&complete, f, vec![0; 24000]);
        if tile == Rect::default() {
            assert_eq!(draw(&plan, f, vec![0; 24000]), reference);
        } else {
            assert!(tile.width < f.width);
            let stride = tile.width as usize * 4;
            let overlay = draw(&plan, tile, vec![0; stride * tile.height as usize]);
            for (j, row) in overlay.chunks_exact(stride).enumerate() {
                let i = (j + (f.height - tile.top()) as usize) * 400 + tile.x as usize * 4;
                assert_eq!(row, &reference[i..i + stride]);
            }
        }
    }
}

#[test]
fn editor_preview_hides_the_active_label_but_export_waits_for_resolution() {
    let mut original = mark(TEXT, (18., 48.), (18., 48.));
    Arc::make_mut(&mut original).text = "原文".into();
    let mut page = Canvas::new(doc(vec![original.clone()]));
    page.edit = Some((Some(0), (*original).clone()));
    let art = Artwork::new(page, |_, p, _, _| Rect::new(p.x, p.y - 14., 40., 16.));
    let (lease, _) = crate::markup::label::Label::open(&art).unwrap();
    let mut pixels = RgbaImage::new(100, 60);
    assert!(art.snapshot(false, false).is_none());
    assert!(
        art.snapshot(true, false)
            .unwrap()
            .paint(&mut pixels, |_, _| false)
    );
    assert_eq!(
        lease.resolve(Some(("新段落", Point::default()))),
        crate::markup::label::Resolution::Closed
    );
    let plan = art.snapshot(false, false).unwrap();
    // Once an edit has been frozen it remains independent of its window.
    drop(art);
    let picture = std::thread::spawn(move || {
        plan.export(pixels, |_, label| label.bytes == "新段落".as_bytes())
    })
    .join()
    .unwrap()
    .unwrap();
    let rendered = picture.rendered();
    assert!(rendered.markup.is_some());
    let size = Point::new(100., 60.);
    assert_eq!(
        catalog_labels(rendered.markup, size, size).unwrap(),
        ["新段落"]
    );
}

#[test]
fn artwork_watermarks_draw_once_in_rust_and_masks_follow_the_export() {
    use image::{ImageFormat, Rgba};
    let mut png = std::io::Cursor::new(Vec::new());
    RgbaImage::from_pixel(3, 3, Rgba([255, 0, 0, 128]))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let mut logo = mark(WATERMARK, (9., 10.), (31., 40.));
    Arc::make_mut(&mut logo).watermark = Some(png.into_inner().into());
    let mask = mark(MASK, (12., 12.), (16., 16.));
    let art = Artwork::testing(Canvas::new(doc(vec![logo, mask])));
    assert!(!art.watermark(b"not an image"));
    let frame = art.snapshot(false, false).unwrap();
    let source = RgbaImage::new(100, 60);
    let (png, archive) = frame.composite(source.clone(), |_, _| false).unwrap();
    let bitmap = image::load_from_memory(&png).unwrap().to_rgba8();
    let painted = bitmap.get_pixel(23, 32);
    assert_eq!(&painted.0[..3], &[255, 0, 0]);
    assert!((85..=95).contains(&painted[3]));
    assert_eq!(bitmap.get_pixel(14, 46), &Rgba([0, 0, 255, 255]));
    assert_eq!(bitmap.get_pixel(23, 12), &Rgba([0; 4]));
    assert_eq!(frame.masks(), &[Rect::new(12., 12., 4., 4.)]);
    assert_eq!(
        recognition_masks(archive.as_deref(), 100, 60).unwrap(),
        frame.masks()
    );
    let restored = portable::Restored::decode(100, 60, archive.as_deref())
        .unwrap()
        .artwork(|_, _, _, _| Rect::default());
    let replay = restored
        .snapshot(false, false)
        .unwrap()
        .export(source, |_, _| false)
        .unwrap();
    assert_eq!(png, replay.png);
}

#[test]
fn number_wheel_preview_is_tile_local_and_expires_without_mutating_history() {
    let mut canvas = Canvas::new(doc(vec![]));
    canvas.tools.tool = NUMBER;
    canvas.tools.ink.font = 11.;
    canvas.tools.ink.width = 1.;
    let art = Artwork::testing(canvas);
    assert!(art.wheel(Point::new(71., 20.), 1., 1, 0.).is_some());
    let (plan, tile) = art.preview_tile().unwrap();
    assert!(tile.x > 0. && tile.y > 0.);
    assert_eq!(
        plan.paint_tile(|image, label| {
            label.centered
                && label.bytes == b"1"
                && label.frame.x >= 0.
                && label.frame.x < f64::from(image.width())
                && label.frame.y >= 0.
                && label.frame.y < f64::from(image.height())
        })
        .unwrap()
        .dimensions(),
        (tile.width as u32, tile.height as u32)
    );
    assert!(art.end_wheel());
    assert!(!art.previewing());
    assert_eq!(art.edit_state(), (0, false));
    assert!(
        art.snapshot(false, false)
            .unwrap()
            .export(RgbaImage::new(100, 60), |_, _| false)
            .unwrap()
            .markup
            .is_none()
    );
}
