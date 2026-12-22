use super::*;
use andthen_core::recording::draft::Options;

fn setup(window: bool, pins: bool) -> Feed {
    let screen = Screen {
        frame: Rect::new(-900., -1600., 900., 1600.),
        scale: 2.,
        valid: true,
        width: 1800,
        height: 3200,
    };
    let plan = Plan {
        kind: if window { 1 } else { 2 },
        has_owner: window,
        has_window: window,
        owner: 99,
        window: 11,
        bounds: Rect::new(-850., -1350., 350.5, 601.5),
        options: Options {
            pins,
            microphone: true,
            cursor: true,
            system: false,
        },
    };
    Feed::new(screen, plan, false, 1, 5).unwrap()
}
fn observation(source: &Feed) -> Observation {
    Observation {
        bounds: source.plan.bounds,
        window: 11,
        owner: 99,
        visible: true,
        matches: true,
        microphone: true,
    }
}
fn layer(id: u32, owner: i32, normal: bool) -> Surface {
    Surface {
        id,
        owner,
        normal,
        visible: true,
    }
}
#[test]
fn frames_share_origin_but_stills_retain_odd_pixels() {
    let source = setup(false, false);
    let video = source.settings();
    assert_eq!(video.source, Rect::new(50., 748.5, 350.5, 601.5));
    assert!(video.crop && !video.compose && video.cursor && video.mic && !video.system);
    assert_eq!((video.width, video.height), (700, 1202));
    assert_eq!(source.still(source.plan.bounds), (701, 1203));
    let mut now = observation(&source);
    now.microphone = false;
    assert_eq!(
        source.inspect(now, Phase::Start, None),
        Err(Failure::Microphone)
    );
    assert_eq!(
        source.inspect(now, Phase::Snapshot, None),
        Ok(source.plan.bounds)
    );
    now.matches = false;
    assert_eq!(
        source.inspect(now, Phase::Live, None),
        Err(Failure::Missing)
    );
}

#[test]
fn capture_rechecks_owner_and_allows_only_isolated_motion() {
    let source = setup(true, false);
    let mut now = observation(&source);
    assert!(!source.settings().crop);
    now.bounds.x += 5.;
    assert_eq!(source.inspect(now, Phase::Start, None), Err(Failure::Moved));
    assert_eq!(source.inspect(now, Phase::Live, None), Ok(now.bounds));
    assert_eq!(
        setup(true, true).inspect(now, Phase::Live, None),
        Err(Failure::Moved)
    );
    let before = now.bounds;
    now.bounds.height -= 5.;
    assert_eq!(
        source.inspect(now, Phase::Delivered, Some(before)),
        Err(Failure::Moved)
    );
    now.owner = 100;
    assert_eq!(source.inspect(now, Phase::Live, None), Err(Failure::Target));
    now.owner = 99;
    now.visible = false;
    assert_eq!(source.inspect(now, Phase::Live, None), Err(Failure::Target));
}

#[test]
fn target_first_and_only_owned_references_with_delayed_publication() {
    let mut source = setup(true, true);
    let mut list = [
        layer(8, 2, false),
        layer(5, 1, true),
        layer(11, 99, true),
        layer(1, 1, true),
        layer(7, 1, false),
    ];
    assert!(source.settings().compose);
    assert_eq!(
        source.filter(&list, &[7, 8], &[], false),
        Ok(Some(vec![2, 4]))
    );
    // A recycled pin ID doesn't authorize a foreign window. Retry only
    // when its new owner is actually listed by the capture service.
    assert!(source.needs_refresh(&[7, 8], &[]));
    assert_eq!(source.filter(&list, &[7, 8], &[], false), Ok(None));
    list[0].owner = 1;
    assert_eq!(
        source.filter(&list, &[7, 8], &[], false),
        Ok(Some(vec![2, 0, 4]))
    );
    assert!(!source.needs_refresh(&[8, 7], &[3]));
    assert_eq!(
        source.filter(&list, &[11], &[], false),
        Err(Failure::Target)
    );
    list[2].owner = 1;
    assert_eq!(
        source.filter(&list, &[8, 7], &[], false),
        Err(Failure::Target)
    );
}
#[test]
fn application_exclusion_fails_closed_and_never_admits_controls() {
    let mut source = setup(false, false);
    let list = [
        layer(1, 1, true),
        layer(5, 1, true),
        layer(6, 1, false),
        layer(7, 1, true),
        layer(8, 3, true),
    ];
    assert_eq!(
        source.filter(&list, &[7], &[1], false),
        Err(Failure::Privacy)
    );
    assert_eq!(source.filter(&list, &[7], &[1, 5], true), Ok(Some(vec![0])));
    assert!(!source.needs_refresh(&[], &[1]));
    assert!(source.needs_refresh(&[], &[1, 2]));
}
