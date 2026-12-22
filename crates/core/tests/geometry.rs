use andthen_core::{
    Point, Rect,
    pins::{Motion, MotionTick, Trajectory, alignment_guides},
    recording::{Issue, OwnWindow, Selection, Target, output_pixels},
};

fn tick(pointer: Point, area: Rect) -> MotionTick {
    MotionTick {
        pointer,
        area,
        bounds: area,
        speed: 1.0,
        seconds: 1.0 / 60.0,
        changed_display: false,
    }
}

#[test]
fn bounce_and_dodge_keep_ephemeral_motion_inside_the_display() {
    let area = Rect::new(-754.0, -314.0, 748.0, 1320.0);
    let start = Rect::new(-207.0, -313.0, 200.0, 100.0);
    let mut state = Trajectory::new(start, start.width, start.height);
    let mut step = tick(Point::default(), area);
    let first = state.advance(Motion::Bounce, step);
    assert!((first.right() - (area.right() - 1.6)).abs() < 1e-8);
    assert!((first.y - (area.y + 0.8)).abs() < 1e-8);
    for frame in 0..3600 {
        step.seconds = if frame == 320 { 600.0 } else { 1.0 / 60.0 };
        assert!(area.encloses(state.advance(Motion::Bounce, step)));
    }
    let p = Point::new(area.x, area.y);
    let mut state = Trajectory::new(Rect::new(p.x, p.y, 200.0, 100.0), 200.0, 100.0);
    for _ in 0..60 {
        assert!(area.encloses(state.advance(Motion::Dodge, tick(p, area))));
    }
    assert!(state.resting(Motion::Dodge, p));
    assert!(!state.frame.contains(p));
}

#[test]
fn follow_crosses_a_display_gap_and_recovers_its_size() {
    let start = Rect::new(42.0, 140.0, 960.0, 320.0);
    let mut state = Trajectory::new(start, start.width, start.height);
    for (area, pointer) in [
        (
            Rect::new(-754.0, -314.0, 748.0, 1320.0),
            Point::new(-430.0, 350.0),
        ),
        (
            Rect::new(6.0, 56.0, 1428.0, 810.0),
            Point::new(125.0, 866.0),
        ),
    ] {
        let frame = state.advance(
            Motion::Follow,
            MotionTick {
                changed_display: true,
                ..tick(pointer, area)
            },
        );
        assert!(area.encloses(frame));
        assert!(!frame.contains(pointer));
        assert!((frame.width / frame.height - 3.0).abs() < 1e-8);
    }
    assert_eq!(state.frame.width, start.width);
}

#[test]
fn clipped_edges_do_not_suppress_visible_guides() {
    let display = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    let moving = Rect::new(-60.0, 240.0, 400.0, 180.0);
    let adjacent = Rect::new(-60.0, 468.0, 403.0, 210.0);
    let [vertical, horizontal] = alignment_guides(moving, &[adjacent], display);
    assert_eq!(vertical.unwrap().x, 342.0);
    assert!(horizontal.is_none());
    assert_eq!(alignment_guides(moving, &[], display), [None, None]);
}

#[test]
fn recording_target_and_codec_limits_are_independent_of_orientation() {
    let display = Rect::new(-2160.0, -1680.0, 2160.0, 3840.0);
    let bounds = Rect::new(-2050.0, 160.0, 1200.0, 900.0);
    let mut selection = Selection {
        target: Target::Region,
        display,
        bounds,
        scale: 2.0,
    };
    assert_eq!(selection.validate(true, false), Ok(()));
    assert_eq!(selection.validate(false, false), Err(Issue::Missing));
    selection.target = Target::Display;
    assert_eq!(selection.validate(true, false), Err(Issue::Area));
    selection.target = Target::Window;
    assert_eq!(selection.validate(true, false), Err(Issue::Target));
    let moved = Rect::new(bounds.x + 1.0, bounds.y, bounds.width, bounds.height);
    assert!(selection.accepts_window(moved, false, false));
    assert!(!selection.accepts_window(moved, false, true));
    assert!(!selection.accepts_window(moved, true, false));
    assert_eq!(output_pixels(667.0, 382.0, true), (666, 382));
    assert_eq!(output_pixels(8640.0, 15360.0, true), (4320, 7680));
    assert_eq!(output_pixels(15360.0, 8640.0, false), (4096, 2304));
    let pin = OwnWindow {
        target_or_control: false,
        pinned: true,
        include_pins: true,
        window_capture: true,
        normal_layer: false,
    };
    assert!(pin.allowed());
    assert!(
        !OwnWindow {
            target_or_control: true,
            ..pin
        }
        .allowed()
    );
    assert!(
        !OwnWindow {
            include_pins: false,
            ..pin
        }
        .allowed()
    );
}
