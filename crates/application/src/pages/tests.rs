use super::*;
use crate::{images::publication::Render, library::Mutation};
use andthen_core::browse::query::{Decision, Row};
use frame::Step;
use std::sync::atomic::Ordering;

fn catalog() -> (a7_regression::Library, Adapter) {
    let (root, store) = a7_regression::Library::fresh();
    let port = Adapter {
        store,
        cancelled: Default::default(),
        source: String::new(),
        tag: String::new(),
        localize: Some(catalog::LocalizeDate {
            format: |_| Default::default(),
            movie: |_| false,
        }),
    };
    (root, port)
}

fn read(limit: usize) -> Read {
    Read {
        query: Query::default(),
        anchor: None,
        target: None,
        needle: String::new(),
        retained: false,
        status: String::new(),
        limit,
        newer: false,
        preview: false,
        backwards: false,
        conversations: false,
    }
}

fn notes(port: &Adapter, count: usize, favorites: &[usize]) -> Vec<Id> {
    (0..count)
        .map(|i| {
            let key = Uuid::from_u128(i as u128 + 1);
            let id = key.to_string().to_ascii_uppercase();
            port.store
                .publish::<_, i32>(|db| {
                    crate::notes::create_note(&db.catalog(), &id, (count - i) as f64, "note")
                })
                .unwrap();
            if favorites.contains(&i) {
                Mutation::ToggleFavorite { id }
                    .publish(&port.store)
                    .unwrap();
            }
            key.into_bytes()
        })
        .collect()
}

fn image(port: &Adapter, favorite: bool) -> Id {
    let id = crate::library::new_record_id();
    let key = Uuid::parse_str(&id).unwrap().into_bytes();
    Render::import(
        id.clone(),
        "image".into(),
        "10 × 20 px".into(),
        b"pixels",
        b"thumb",
    )
    .publish(&port.store)
    .unwrap();
    if favorite {
        Mutation::ToggleFavorite { id }
            .publish(&port.store)
            .unwrap();
    }
    key
}

fn keys(frame: &Frame) -> Vec<Id> {
    frame.cards.iter().map(|c| c.key).collect()
}

#[test]
fn sparse_filtered_pages_resume_on_the_first_unconsumed_match() {
    let (_root, port) = catalog();
    let ids = notes(&port, 310, &[1, 106, 201, 305]);
    let favorites = || {
        let mut r = read(2);
        r.query.favorites_only = true;
        r
    };
    let first = favorites().run(&port, None).unwrap().frame;
    assert_eq!(keys(&first), [ids[1], ids[106]]);
    assert!(first.more && !first.newer);
    let more = favorites().run(&port, Some(&first)).unwrap().frame;
    assert_eq!(keys(&more), [ids[201], ids[305]]);
    assert!(more.newer && !more.more);
    let mut back = favorites();
    back.newer = true;
    assert_eq!(
        keys(&back.run(&port, Some(&more)).unwrap().frame),
        keys(&first)
    );

    // Missing positions between key lookup and hydration must not shift hits.
    let missing = Uuid::new_v4().into_bytes();
    let (batch, consumed) = port
        .cards(
            &favorites(),
            &[missing, ids[1], missing, ids[201]],
            &Default::default(),
            &mut Default::default(),
        )
        .unwrap();
    assert_eq!(consumed, 4);
    assert_eq!(
        batch.iter().map(|c| c.key).collect::<Vec<_>>(),
        [ids[1], ids[201]]
    );
}

#[test]
fn filtered_anchor_at_the_tail_keeps_the_newer_lookahead() {
    let (_root, port) = catalog();
    let ids = notes(&port, 240, &[7, 32, 102, 207, 234, 236, 239]);
    let mut r = read(5);
    r.query.favorites_only = true;
    r.anchor = Some(ids[236]);
    let tail = r.run(&port, None).unwrap().frame;
    assert_eq!(keys(&tail), [ids[236], ids[239]]);
    assert!(tail.newer && !tail.more);
    let mut newer = read(3);
    newer.query.favorites_only = true;
    newer.newer = true;
    let middle = newer.run(&port, Some(&tail)).unwrap().frame;
    assert_eq!(keys(&middle), [ids[102], ids[207], ids[234]]);
    assert!(middle.newer && middle.more);
    let mut newer = read(3);
    newer.query.favorites_only = true;
    newer.newer = true;
    let first = newer.run(&port, Some(&middle)).unwrap().frame;
    assert_eq!(keys(&first), [ids[7], ids[32]]);
    assert!(!first.newer && first.more);
}

#[test]
fn deleted_or_filtered_out_anchor_restarts_at_the_first_page() {
    let (_root, port) = catalog();
    let ids = notes(&port, 30, &[0, 1, 2, 3, 4]);
    for anchor in [ids[17], Uuid::new_v4().into_bytes()] {
        let mut r = read(3);
        r.anchor = Some(anchor);
        r.query.favorites_only = true;
        assert_eq!(keys(&r.run(&port, None).unwrap().frame), ids[..3]);
    }
}

#[test]
fn forward_preview_wraps_through_the_filter_without_reloading_visible_rows() {
    let (_root, port) = catalog();
    let note = notes(&port, 1, &[0])[0];
    let last = image(&port, true);
    let first = image(&port, true);
    image(&port, false);
    let mut r = read(3);
    r.query.favorites_only = true;
    let visible = r.run(&port, None).unwrap().frame;
    assert_eq!(keys(&visible), [first, last, note]);
    assert_eq!(visible.step(&last, false), Step::Show(first));
    assert_eq!(visible.step(&first, true), Step::Show(last));
}

#[test]
fn cross_page_preview_wraps_in_both_directions_and_replaces_the_old_anchor() {
    let (_root, port) = catalog();
    let last = image(&port, true);
    image(&port, false);
    let first = image(&port, true);
    for (target, destination, backwards) in [(first, last, true), (last, first, false)] {
        let mut r = read(1);
        r.query.favorites_only = true;
        r.preview = true;
        r.backwards = backwards;
        r.target = Some(target);
        r.anchor = Some(target);
        let page = r.run(&port, None).unwrap();
        assert_eq!(page.destination, Some(destination));
        assert_eq!(keys(&page.frame), [destination]);
        assert_eq!(page.frame.step(&destination, backwards), Step::Seek);
    }
}

#[test]
fn lone_image_stays_selected_after_one_bounded_pass() {
    let (_root, port) = catalog();
    notes(&port, 210, &[]);
    let only = image(&port, false);
    for backwards in [true, false] {
        let mut r = read(5);
        r.preview = true;
        r.backwards = backwards;
        r.target = Some(only);
        let page = r.run(&port, None).unwrap();
        assert_eq!(page.destination, Some(only));
        assert_eq!(page.frame.cards[0].key, only);
        assert!(page.frame.more);
    }
}

#[test]
fn clipboard_image_hydrates_only_after_cheap_filters_and_in_dependency_order() {
    let (_root, port) = catalog();
    let query = Query {
        favorites_only: true,
        source: true,
        tag: true,
        online: 1,
        ..Query::default()
    };
    let mut row = Row {
        kind: 2,
        image: true,
        ..Row::default()
    };
    assert_eq!(
        port.matches(query, row, |_, _| panic!("rejected before lookup")),
        Some(false)
    );
    row.favorite = true;
    let mut details = vec![];
    let matched = port.matches(query, row, |need, row| {
        match need {
            Decision::Details => {
                row.details_loaded = true;
                row.tag_match = true;
            }
            Decision::Matching => {
                row.timeline = 2;
                row.stamp.copy = true;
                row.stamp.source_match = true;
            }
            Decision::Volumes => row.set_missing(false),
            _ => panic!("unexpected hydration request"),
        }
        details.push(need);
        true
    });
    assert_eq!(matched, Some(true));
    assert_eq!(
        details,
        [Decision::Details, Decision::Matching, Decision::Volumes]
    );
}

#[test]
fn cancellation_and_failed_or_stalled_callbacks_abort_the_read() {
    let (_root, mut port) = catalog();
    let row = Row {
        kind: 2,
        ..Row::default()
    };
    let query = Query::default();
    let mut details = 0;
    assert!(
        port.matches(query, row, |need, _| {
            assert_eq!(need, Decision::Latest);
            details += 1;
            true
        })
        .is_none()
    );
    assert!((1..=4).contains(&details));
    assert!(port.matches(query, row, |_, _| false).is_none());
    assert!(
        port.matches(query, row, |_, row| {
            port.cancelled.store(true, Ordering::Release);
            row.set_copy(None, false);
            true
        })
        .is_none()
    );
    let mut r = read(1);
    r.anchor = Some(Uuid::new_v4().into_bytes());
    assert!(r.run(&port, None).is_none());
    port.cancelled.store(false, Ordering::Release);
    notes(&port, 2, &[]);
    port.localize = None;
    assert!(read(1).run(&port, None).is_none());
}
