use super::{
    commands::commit_crop,
    gestures::{Effect, Input},
    *,
};

fn editor() -> Canvas {
    Canvas::new(Page {
        sheet: Sheet {
            original: Point::new(480., 320.),
            ..Default::default()
        },
        ..Default::default()
    })
}
fn event(tool: u8, x: f64, y: f64) -> Input {
    Input {
        tool,
        point: Point::new(x, y),
        clicks: 1,
        scale: 1.,
        style: Ink {
            font: 30.,
            width: 4.,
            next: 2,
            magnification: 2.,
            strength: 12.,
            ..Default::default()
        },
        ..Default::default()
    }
}
fn metrics(content: Rect) -> Metrics {
    Metrics {
        content,
        ..Default::default()
    }
}
#[test]
fn clearing_the_tool_preserves_crop_and_history() {
    let art = Artwork::testing(editor());
    assert!(commit_crop(
        &mut art.change(),
        Rect::new(10., 10., 80., 60.),
        &[]
    ));
    art.change().tools.tool = OVAL;
    assert!(art.nondefault_tool());
    art.clear_tool();
    assert!(!art.nondefault_tool());
    assert_eq!(art.read().page().crop(), Rect::new(10., 10., 80., 60.));
    assert_eq!(art.edit_state(), (1, false));
}

#[test]
fn a_long_freehand_path_is_a_single_edit_even_after_correction() {
    let mut c = editor();
    assert_eq!(
        c.apply(Action::Press, event(PEN, 0., 80.), &[], &[]).0,
        Effect::Preview
    );
    for x in 1..=10000 {
        assert_eq!(
            c.apply(Action::Move, event(PEN, x as f64 / 30., 80.), &[], &[])
                .0,
            Effect::Append
        );
    }
    assert_eq!(c.pages.revision(), 0);
    c.apply(Action::End, event(PEN, 10000. / 30., 80.), &[], &[]);
    let mark = &c.page().marks[0];
    assert_eq!(mark.path.len(), 10001);
    let original = mark.shape.id;
    c.apply(Action::Correct, event(PEN, 0., 0.), &[], &[]);
    assert_eq!(c.page().marks[0].shape.tool, LINE);
    assert_eq!(c.page().marks[0].shape.id, original);
    c.apply(Action::Undo, event(SELECT, 0., 0.), &[], &[]);
    assert_eq!(c.page().marks[0].path.len(), 10001);
    c.apply(Action::Undo, event(SELECT, 0., 0.), &[], &[]);
    assert!(c.page().marks.is_empty());
}

#[test]
fn new_labels_use_the_fitted_anchor_but_reediting_preserves_the_original_location() {
    let mut c = editor();
    let point = Point::new(379., 116.);
    let mut commit = event(TEXT, point.x, point.y);
    commit.style.font = 44.;
    c.apply(Action::Press, event(TEXT, 476., 3.), &[], &[]);
    c.apply(Action::CommitText, commit, &[], "备注\nNote".as_bytes());
    let mark = &c.page().marks[0].shape;
    assert_eq!((mark.start, mark.end, mark.style.font), (point, point, 44.));
    let label = metrics(Rect::new(378., 3., 99., 114.));
    c.apply(Action::Press, event(TEXT, 389., 54.), &[label], &[]);
    commit.point = Point::new(350., 164.);
    c.apply(Action::CommitText, commit, &[], "更新".as_bytes());
    assert_eq!(c.page().marks[0].shape.start, point);
}

#[test]
fn hidden_labels_cannot_be_edited_through_a_redaction() {
    let mut c = editor();
    let label = event(TEXT, 12., 12.);
    let hit = metrics(Rect::new(9., 9., 90., 30.));
    c.apply(Action::Press, label, &[], &[]);
    c.apply(
        Action::CommitText,
        event(TEXT, 12., 12.),
        &[],
        "中文\nsecond line".as_bytes(),
    );
    c.apply(Action::Press, event(MASK, 4., 4.), &[hit], &[]);
    c.apply(Action::End, event(MASK, 30., 30.), &[], &[]);
    let mut edit = event(SELECT, 12., 12.);
    edit.clicks = 2;
    assert_eq!(
        c.apply(Action::Press, edit, &[hit, hit], &[]).0,
        Effect::Pass
    );
    edit.clicks = 1;
    assert_eq!(
        c.apply(Action::Press, edit, &[hit, hit], &[]).0,
        Effect::Preview
    );
    assert_eq!(c.draft.as_ref().unwrap().index, Some(1));
    c.apply(Action::Delete, event(SELECT, 0., 0.), &[], &[]);
    c.apply(Action::End, event(SELECT, 50., 40.), &[], &[]);
    assert_eq!(c.page().marks.len(), 1);
    assert_eq!(c.apply(Action::Press, label, &[hit], &[]).0, Effect::Text);
    assert_eq!(c.edit.as_ref().unwrap().0, Some(0));
    c.apply(
        Action::CommitText,
        event(TEXT, 0., 0.),
        &[],
        "新的内容".as_bytes(),
    );
    assert_eq!(c.page().marks[0].text.as_ref(), "新的内容");
    assert!(c.edit.is_none());
}

#[test]
fn cropping_retains_offscreen_marks_and_wheel_coalesces_after_reopen() {
    let mut c = editor();
    let mut wheel = event(NUMBER, 22., 42.);
    wheel.steps = 1;
    assert_eq!(
        c.apply(Action::Wheel, wheel, &[], &[]).0,
        Effect::NumberPreview
    );
    assert!(!c.unfinished());
    assert!(c.page().marks.is_empty());
    assert_eq!(c.pages.revision(), 0);
    c.apply(Action::Press, event(NUMBER, 22., 42.), &[], &[]);
    assert!(c.number_hint.is_none());
    let metrics = [metrics(Rect::new(2., 22., 40., 40.))];
    let crop = Rect::new(80., 80., 240., 120.);
    assert!(commit_crop(&mut c, crop, &metrics));
    assert_eq!(c.page().marks[0].shape.start, Point::new(-58., -38.));
    let full = c.page().full();
    let preview = c.page().crop_to(full, &metrics);
    assert_eq!(preview.marks[0].shape.start, Point::new(22., 42.));
    assert_eq!(c.page().crop(), crop);
    c.apply(Action::Undo, event(SELECT, 0., 0.), &[], &[]);
    let mut wheel = event(NUMBER, 22., 42.);
    wheel.steps = 1;
    for i in 1..=4 {
        wheel.time = i as f64 * 0.1;
        c.apply(Action::Wheel, wheel, &metrics, &[]);
    }
    assert!(c.page().marks[0].shape.style.font > 30.);
    c.apply(Action::Undo, event(SELECT, 0., 0.), &[], &[]);
    assert_eq!(c.page().marks[0].shape.style.font, 30.);
    assert_eq!(c.next, 3);
}
