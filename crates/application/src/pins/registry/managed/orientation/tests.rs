use super::*;
use crate::{
    capture::recognition::Still,
    input::archive::encode_seal,
    pins::colors::{Pixel, Raster, Rgb},
};
use andthen_storage::live::Live;
use image::{Rgba, RgbaImage, imageops};
use std::io::Cursor;

thread_local! {static OPEN:RefCell<Vec<String>>=const {RefCell::new(Vec::new())};}

fn host() {
    attach(Host {
        screens: || {
            let area = Rect::new(-200., 0., 1600., 900.);
            vec![Monitor::new("main".into(), area, area)]
        },
        mouse: || Point::new(480., 320.),
        english: || true,
        open: |id| {
            OPEN.with_borrow_mut(|v| v.push(id.to_string()));
            true
        },
        checkpoint: |_| true,
        refresh: |_| {},
    });
    assert!(restore_workspace());
}

fn mount() -> Vec<String> {
    let windows = OPEN.take();
    for owner in &windows {
        mounted(owner);
    }
    windows
}

fn png(pixels: &RgbaImage) -> Arc<[u8]> {
    let mut png = Cursor::new(Vec::new());
    pixels.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner().into()
}

fn matches_frame(owner: &str, expected: &RgbaImage, excluded: &RgbaImage) {
    let source = original(owner).unwrap();
    let decoded = image::load_from_memory(&source.pixels())
        .unwrap()
        .into_rgba8();
    assert!(decoded == *expected);
    let raster = Raster::decode(&source.pixels(), source.markup().as_deref(), false).unwrap();
    let (w, h) = expected.dimensions();
    assert_eq!(
        view(owner).unwrap().image,
        Some(Point::new(w.into(), h.into()))
    );
    assert_eq!(raster.size(), (w, h));
    for (x, y, pixel) in expected.enumerate_pixels() {
        let [r, g, b, _] = pixel.0;
        let visible = excluded.get_pixel(x, y)[0] == 0;
        assert_eq!(
            raster.at(Pixel {
                x: x.into(),
                y: y.into()
            }),
            visible.then_some(Rgb([r, g, b])),
            "{w}x{h} at {x},{y}"
        );
    }
    let point = colors(owner).unwrap().points()[0];
    assert_eq!(raster.at(point), Some(Rgb([249, 9, 12])));
    let selection = SelectionRequest::new(owner).unwrap().selection().unwrap();
    let item = selection.single().unwrap();
    assert!(item.ocr().is_none());
    let selected = item.session_image().unwrap();
    assert!(selected.pixels == source.pixels());
    let new = Raster::decode(&selected.pixels, selected.markup.as_deref(), false).unwrap();
    for (x, y, excluded) in excluded.enumerate_pixels() {
        assert_eq!(
            new.at(Pixel {
                x: x.into(),
                y: y.into()
            })
            .is_none(),
            excluded[0] != 0
        );
    }
}

#[test]
fn every_combination_resets_sample_position_and_dimensions() {
    use Direction::*;
    let operations = [Left, Right, Horizontal, Vertical];
    for a in operations {
        for b in operations {
            for c in operations {
                let mut position = Position::default();
                let (mut x, mut y, mut w, mut h) = (37u32, 86u32, 301u32, 199u32);
                for action in [a, b, c, Reset] {
                    if let Some((op, next)) = position.change(action) {
                        position = next;
                        (x, y) = op.project(x, y, w - 1, h - 1);
                        (w, h) = op.dimensions(w, h);
                    }
                }
                assert_eq!(position, Position::default());
                assert_eq!((x, y, w, h), (37, 86, 301, 199), "{a:?} {b:?} {c:?}");
            }
        }
    }
}

fn label(backing: RgbaImage, seal: &[u8]) -> crate::markup::portable::Picture {
    use crate::markup::{
        Action, PointerLayout, Update,
        gestures::{Effect, Input},
        label::{Label, Resolution},
        portable::Restored,
    };
    let document = Restored::decode(301, 199, Some(seal))
        .unwrap()
        .artwork(|_, p, _, _| Rect::new(p.x, p.y - 30., 22., 30.));
    let pointer = PointerLayout::new(document.clone(), Default::default());
    assert_eq!(pointer.command("tool", "文字", "", 0.), Update::Redraw);
    let at = Point::new(161., 189.);
    assert_eq!(
        document.change().pointer_event(
            Action::Press,
            Input {
                point: at,
                scale: 1.,
                clicks: 1,
                ..Default::default()
            },
            &[]
        ),
        Effect::Text
    );
    let (lease, _) = Label::open(&document).unwrap();
    assert_eq!(lease.resolve(Some(("T", at))), Resolution::Closed);
    // Replace only the device glyph rasterizer. The pin's actual editable
    // archive, full composite, inherited seals and label bounds are retained.
    let picture = document
        .snapshot(false, false)
        .unwrap()
        .export(backing, |pixels, glyph| {
            assert_eq!(glyph.bytes, b"T");
            for (x, y, pixel) in pixels.enumerate_pixels_mut() {
                if ((161..183).contains(&x) && (10..13).contains(&y))
                    || ((170..173).contains(&x) && (10..40).contains(&y))
                {
                    *pixel = Rgba([255, 250, 18, 255]);
                }
            }
            true
        })
        .unwrap();
    assert_eq!(picture.metrics().unwrap().labels, ["T"]);
    picture
}

#[test]
fn pinned_composites_rotate_independently_remap_sampling_and_reopen_at_the_saved_orientation() {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let queue = jobs::bind();
    let drain = || {
        while let Ok(job) = queue.try_recv() {
            jobs::drive(job).unwrap();
        }
    };
    let mut marked = RgbaImage::from_fn(301, 199, |x, y| {
        Rgba([x as u8, y as u8, (x + 2 * y) as u8, 255])
    });
    marked.put_pixel(0, 0, Rgba([249, 9, 12, 255]));
    marked.put_pixel(300, 198, Rgba([23, 164, 87, 255]));
    let mut mask = RgbaImage::new(301, 199);
    for x in 13..70 {
        for y in 65..112 {
            mask.put_pixel(x, y, Rgba([1; 4]));
            marked.put_pixel(x, y, Rgba([0, 0, 0, 255]));
        }
    }
    let seal: Arc<[u8]> = encode_seal(&[crate::input::archive::normalized_mask(
        Rect::new(13., 65., 57., 47.),
        301.,
        199.,
    )])
    .unwrap()
    .into();
    let base = png(&marked);
    let layered = label(marked, &seal);
    let marked = image::load_from_memory(&layered.png).unwrap().into_rgba8();
    let composite: Arc<[u8]> = layered.png.into();
    let archive: Arc<[u8]> = layered.markup.unwrap().into();
    let (mut expected, mut excluded) = (marked.clone(), mask.clone());
    let (window, sibling, copy_digest) = {
        let live = Live::open(&path, false, 1 << 28).unwrap();
        let _desktop = DesktopWorkspace::isolated(live);
        host();
        assert!(fixture_image(base.clone(), Some(seal.clone())));
        assert!(fixture_image(base.clone(), Some(seal.clone())));
        let [owner, other]: [String; 2] = mount().try_into().unwrap();
        for id in [&owner, &other] {
            let editor = ImageSession::begin(id).unwrap();
            assert!(!orient(id, Direction::Left, |_| panic!()));
            assert!(editor.commit_shared(composite.clone(), Some(archive.clone())));
        }
        let app = DesktopWorkspace::application().unwrap();
        {
            let mut registry = app.pins.borrow_mut();
            let settings = &mut registry
                .managed
                .rows
                .get_mut(&Key::parse(&owner).unwrap())
                .unwrap()
                .sheet
                .sampling;
            settings.insert(
                "points".into(),
                plist::to_value(&[Pixel { x: 0, y: 0 }]).unwrap(),
            );
            settings.insert(
                "region".into(),
                plist::to_value(&[[10., 15.], [60., 40.]]).unwrap(),
            );
        }
        for (direction, transform) in [
            (
                Direction::Left,
                imageops::rotate270::<RgbaImage> as fn(&RgbaImage) -> RgbaImage,
            ),
            (Direction::Right, imageops::rotate90),
            (Direction::Horizontal, imageops::flip_horizontal),
            (Direction::Vertical, imageops::flip_vertical),
            (Direction::Right, imageops::rotate90),
            (Direction::Horizontal, imageops::flip_horizontal),
        ] {
            let old = SelectionRequest::new(&owner).unwrap();
            let ocr = Still::pin(&owner, original(&owner).unwrap());
            assert!(ocr.current() && old.current());
            assert!(orient(&owner, direction, |ok| assert!(ok)));
            assert!(!ocr.current() && !old.current());
            assert!(original(&owner).is_none() && ImageSession::begin(&owner).is_none());
            assert!(!orient(&owner, Direction::Left, |_| panic!()));
            drain();
            assert!(!ocr.current() && !old.current());
            expected = transform(&expected);
            excluded = transform(&excluded);
            matches_frame(&owner, &expected, &excluded);
            assert!(original(&other).unwrap().pixels() == composite);
            assert!(original(&other).unwrap().editable_layers().0 == base.as_ref());
            assert_eq!(original(&other).unwrap().markup(), Some(archive.clone()));
            assert!(!view(&other).unwrap().reoriented);
        }
        assert!(view(&owner).unwrap().reoriented);
        let source = original(&owner).unwrap();
        let copy = Rc::new(RefCell::new(None));
        let result = copy.clone();
        let pixels = source.pixels();
        let protection = source.markup();
        assert!(source.save_copy(
            move |composite, backing, masks| {
                assert!(composite == pixels.as_ref() && backing == composite);
                assert_eq!(masks, protection.as_deref());
                Some(RasterInfo {
                    size: Point::new(199., 301.),
                    labels: vec![],
                    thumbnail: vec![],
                })
            },
            move |id, version, digest, mask| {
                assert_eq!(version, 1);
                assert!(mask.is_some());
                result.replace(Some((id, digest.to_owned())));
            },
            || {}
        ));
        drain();
        assert!(checkpoint_workspace());
        (owner, other, copy.take().unwrap())
    };
    {
        let live = Live::open(&path, false, 1 << 28).unwrap();
        let _desktop = DesktopWorkspace::isolated(live.clone());
        host();
        assert_eq!(mount().len(), 2);
        matches_frame(&window, &expected, &excluded);
        assert!(view(&window).unwrap().reoriented);
        assert!(original(&sibling).unwrap().pixels() == composite);
        assert!(original(&sibling).unwrap().editable_layers().0 == base.as_ref());
        let (copy, digest) = copy_digest;
        let reader = DesktopWorkspace::application()
            .unwrap()
            .tasks
            .reader()
            .unwrap();
        let reference = andthen_core::content::ContentRef::new(copy, 1).unwrap();
        let selection = reader.select(reference, None, None).unwrap();
        let reopened = reader.rendered(&selection).unwrap();
        assert!(
            live.image(&digest).unwrap().unwrap() == original(&window).unwrap().pixels().as_ref()
        );
        assert!(reopened.pixels == original(&window).unwrap().pixels());
        let sampled = Raster::decode(&reopened.pixels, reopened.markup.as_deref(), false).unwrap();
        for (x, y, excluded) in excluded.enumerate_pixels() {
            assert_eq!(
                sampled
                    .at(Pixel {
                        x: x.into(),
                        y: y.into()
                    })
                    .is_none(),
                excluded[0] != 0
            );
        }
        assert!(orient(&window, Direction::Reset, |ok| assert!(ok)));
        drain();
        matches_frame(&window, &marked, &mask);
        assert_eq!(
            colors(&window).unwrap().change.settings.region,
            Rect::new(10., 15., 60., 40.)
        );
        assert!(!view(&window).unwrap().reoriented);
        assert!(orient(&window, Direction::Right, |ok| assert!(!ok)));
        assert!(remove(&window));
        drain();
        assert!(view(&window).is_none());
        assert!(checkpoint_workspace());
    }
    jobs::shutdown();
    std::fs::remove_dir_all(path).unwrap();
}
