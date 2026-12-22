use andthen_core::graphics::{layout, markup, note, selection::*};
use andthen_core::{Point, Rect};

#[test]
fn note_marker_is_a_utf8_offset_and_fenced_tasks_stay_literal() {
    let input = "中文🌐\r\n~~~\r\n- [ ] literal\r\n~~~\u{2028}  + [X] 完成";
    let mut lines = Vec::new();
    note::parse(input, |line| lines.push(line));
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1].kind, note::Kind::Code);
    assert_eq!(lines[2].kind, note::Kind::Done);
    let task = lines[2];
    assert_eq!(&input[task.start..task.start + task.length], "完成");
    assert_eq!(task.marker, input.find('X').unwrap());
}

#[test]
fn recording_preview_roundtrips_vertical_displays_across_negative_origins() {
    let left = Rect::new(-900., -120., 900., 1600.);
    let right = Rect::new(0., 0., 1600., 900.);
    let window = Rect::new(-333., 132., 258., 517.);
    assert_eq!(layout::best_display(window, &[right, left]), Some(1));
    let map = andthen_preview_map(left, Point::new(314., 311.));
    let projected = andthen_preview_box(map, window);
    let end = Point::new(projected.right(), projected.top());
    assert_eq!(andthen_preview_region(map, end, projected.origin()), window);
    assert!(andthen_preview_hit(map, window, projected.origin()));
    assert!(!andthen_preview_hit(map, window, end));
}

#[test]
fn adjacent_front_windows_occlude_the_background_together() {
    let screen = Rect::new(0., 0., 1600., 900.);
    let windows = [
        Rect::new(-16., 0., 816., 900.),
        Rect::new(800., 0., 800., 900.),
        screen,
    ];
    // The first window straddles the next screen. It blocks but cannot be chosen.
    assert_eq!(visible_windows(screen, &windows), [1]);
}

#[test]
fn crop_drag_on_scaled_canvas_clamps_the_selection_without_resizing() {
    let full = Rect::new(0., 0., 1200., 800.);
    let selection = Rect::new(180., 80., 220., 200.);
    let frame = Rect::new(20., 8., 600., 400.);
    let drag = andthen_crop_begin(full, selection, frame, Point::new(160., 97.));
    let moved = andthen_crop_update(drag, full, frame, Point::new(930., -4.));
    assert_eq!(moved, Rect::new(980., 0., 220., 200.));
}

#[test]
fn paths_validate_all_samples_and_transform_endpoints_with_line_width() {
    let mut path = [
        Point::new(0., 0.),
        Point::new(10., 1.),
        Point::new(20., 1.),
        Point::new(30., 0.),
    ];
    let stroke = markup::Stroke {
        start: path[0],
        end: path[3],
        width: 2.,
        font_size: 12.,
        strength: 4.,
        magnification: 2.,
        tool: markup::PEN,
    };
    assert_eq!(stroke.correction(&path), Some(markup::LINE));
    let scaled = stroke.transformed(&mut path, 2., Point::new(-10., 16.));
    assert_eq!(scaled.start, path[0]);
    assert_eq!(scaled.end, path[3]);
    assert_eq!(scaled.width, 4.);
    assert_eq!(scaled.bounds(&path), Rect::new(-10., 16., 60., 2.));
    assert!(scaled.valid(&path, 0.5, false));
    path[1].x = f64::NAN;
    assert!(!scaled.valid(&path, 0.5, false));
}
