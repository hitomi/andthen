use super::*;
use std::collections::VecDeque;

#[derive(Default)]
enum Fault {
    #[default]
    None,
    Cancelled,
    CancelAfterDetail,
    Load,
    Detail,
    NoProgress,
}

#[derive(Default)]
struct Catalog {
    records: Vec<Row>,
    batches: Vec<(Vec<usize>, bool)>,
    details: Vec<(usize, Decision)>,
    page: VecDeque<usize>,
    fault: Fault,
}

impl Source for Catalog {
    fn cancelled(&self) -> bool {
        matches!(self.fault, Fault::Cancelled)
            || matches!(self.fault, Fault::CancelAfterDetail) && !self.details.is_empty()
    }

    fn load(&mut self, indices: &[usize], images: bool, rows: &mut [Row]) -> bool {
        assert!((1..=BATCH).contains(&indices.len()));
        assert_eq!(rows.len(), indices.len());
        self.batches.push((indices.to_vec(), images));
        if matches!(self.fault, Fault::Load) {
            return false;
        }
        for (&index, slot) in indices.iter().zip(rows) {
            let record = self.records[index];
            // Like the storage adapter, leave deleted and excluded slots untouched.
            if record.kind != 0 && (!images || record.image) {
                *slot = record;
            }
        }
        true
    }

    fn detail(&mut self, slot: usize, need: Decision, row: &mut Row) -> bool {
        let index = self.batches.last().unwrap().0[slot];
        self.details.push((index, need));
        match self.fault {
            Fault::Detail => return false,
            Fault::NoProgress => {
                assert!(self.details.len() <= 4, "unbounded hydration");
                return true;
            }
            _ => {}
        }
        match self.details.last().unwrap().1 {
            Decision::Details => {
                row.details_loaded = true;
                row.tag_match = true;
            }
            Decision::Latest | Decision::Matching => {
                row.timeline = 2;
                row.stamp.copy = true;
                row.stamp.source_match = true;
            }
            Decision::Volumes => row.volumes = 1,
            _ => panic!("unexpected hydration request"),
        }
        true
    }

    fn accept(&mut self, slots: &[usize], prepend: bool) -> bool {
        let (indices, images) = self.batches.last().unwrap();
        assert!(!images, "preview probe leaked into the page");
        for &slot in slots {
            if prepend {
                self.page.push_front(indices[slot]);
            } else {
                self.page.push_back(indices[slot]);
            }
        }
        true
    }
}

fn ids(count: usize) -> Vec<Id> {
    (0..count as u128).map(u128::to_le_bytes).collect()
}

fn reader(candidates: &[Id], limit: usize) -> Reader<'_, Catalog> {
    Reader {
        source: Catalog {
            records: vec![
                Row {
                    kind: 3,
                    ..Row::default()
                };
                candidates.len()
            ],
            ..Catalog::default()
        },
        query: Query::default(),
        candidates,
        loaded: 0,
        visible: &[],
        anchors: &[],
        limit,
        filtered: false,
    }
}

#[test]
fn sparse_filtered_pages_resume_on_the_first_unconsumed_match() {
    let keys = ids(310);
    let mut r = reader(&keys, 2);
    r.filtered = true;
    r.query.favorites_only = true;
    for i in [1, 106, 201, 305] {
        r.source.records[i].favorite = true;
    }
    // Deleted rows occupy the same slots as hits in preceding batches.
    for i in [101, 206, 301] {
        r.source.records[i] = Row::default();
    }
    let first = r.read(0, 0, false, keys.len(), false).unwrap();
    assert!(!first.reset);
    assert_eq!((first.start, first.end), (0, 201));
    assert_eq!(r.source.page, [1, 106]);

    r.loaded = r.source.page.len();
    r.limit += 2;
    let more = r
        .read(first.start, first.end, false, keys.len(), false)
        .unwrap();
    assert_eq!((more.start, more.end), (0, keys.len()));
    assert_eq!(r.source.page, [1, 106, 201, 305]);
    assert!(r.source.details.is_empty());
}

#[test]
fn filtered_anchor_at_the_tail_backfills_and_keeps_the_newer_lookahead() {
    let keys = ids(240);
    let mut r = reader(&keys, 5);
    r.filtered = true;
    r.query.favorites_only = true;
    for i in [7, 32, 102, 207, 234, 236, 239] {
        r.source.records[i].favorite = true;
    }
    r.anchors = &keys[236..237];
    let first = r.read(0, 0, false, keys.len(), false).unwrap();
    assert_eq!(r.source.page, [102, 207, 234, 236, 239]);
    assert_eq!((first.start, first.end), (33, 240));

    r.loaded = r.source.page.len();
    r.limit += 2;
    let more = r
        .read(first.start, first.end, true, keys.len(), false)
        .unwrap();
    assert_eq!(r.source.page, [7, 32, 102, 207, 234, 236, 239]);
    assert_eq!((more.start, more.end), (0, 240));
}

#[test]
fn deleted_or_filtered_out_anchor_restarts_at_the_first_page() {
    let keys = ids(30);
    for deleted in [false, true] {
        let mut r = reader(&keys, 3);
        r.anchors = &keys[17..18];
        r.filtered = true;
        r.query.favorites_only = true;
        for row in &mut r.source.records[..5] {
            row.favorite = true;
        }
        if deleted {
            r.source.records[17] = Row::default();
        }
        let result = r.read(0, 0, false, keys.len(), false).unwrap();
        assert_eq!(r.source.batches[0], (vec![17], false));
        assert_eq!((result.start, result.end), (0, 3));
        assert_eq!(r.source.page, [0, 1, 2]);
    }
}

#[test]
fn forward_preview_wraps_through_the_filter_without_reloading_visible_rows() {
    let keys = ids(9);
    let mut r = reader(&keys, 3);
    r.filtered = true;
    r.query.favorites_only = true;
    for i in [0, 2, 8] {
        r.source.records[i].image = true;
    }
    for i in [1, 2, 8] {
        r.source.records[i].favorite = true;
    }
    let visible = [keys[1], keys[2], keys[8]];
    r.visible = &visible;
    r.loaded = visible.len();
    let result = r.read(1, 9, false, 8, false).unwrap();
    assert_eq!((result.preview, result.start, result.end), (2, 1, 9));
    assert!(!result.reset);
    assert!(r.source.page.is_empty());
    assert!(r.source.batches.iter().all(|(_, images)| *images));
    assert_eq!(r.source.details, [(2, Decision::Volumes)]);
}

#[test]
fn backward_preview_outside_the_page_replaces_anchors_and_loaded_count() {
    let keys = ids(25);
    let mut r = reader(&keys, 4);
    r.visible = &keys[..4];
    r.loaded = r.visible.len();
    r.anchors = &keys[8..9];
    r.source.records[0].image = true;
    r.source.records[20].image = true;
    let result = r.read(0, 4, false, 0, true).unwrap();
    assert!(result.reset);
    assert_eq!((result.preview, result.start, result.end), (20, 18, 22));
    assert_eq!(r.source.page, [18, 19, 20, 21]);
}

#[test]
fn lone_image_stays_selected_after_one_bounded_pass() {
    let keys = ids(210);
    let mut r = reader(&keys, 5);
    r.visible = &keys[3..8];
    r.loaded = r.visible.len();
    r.source.records[5].image = true;
    let result = r.read(3, 8, false, 5, false).unwrap();
    assert!(!result.reset);
    assert_eq!((result.preview, result.start, result.end), (5, 3, 8));
    let visited: Vec<_> = r
        .source
        .batches
        .iter()
        .flat_map(|(indices, _)| indices.iter().copied())
        .collect();
    assert_eq!(visited, (6..210).chain(0..5).collect::<Vec<_>>());
}

#[test]
fn clipboard_image_hydrates_only_after_cheap_filters_and_in_dependency_order() {
    let keys = ids(2);
    let mut r = reader(&keys, 2);
    r.filtered = true;
    r.query = Query {
        favorites_only: true,
        source: true,
        tag: true,
        online: 1,
        ..Query::default()
    };
    r.source.records.fill(Row {
        kind: 2,
        image: true,
        ..Row::default()
    });
    r.source.records[1].favorite = true;
    r.read(0, 0, false, keys.len(), false).unwrap();
    assert_eq!(r.source.page, [1]);
    assert_eq!(
        r.source.details,
        [
            (1, Decision::Details),
            (1, Decision::Matching),
            (1, Decision::Volumes)
        ]
    );
}

#[test]
fn cancellation_and_failed_or_stalled_callbacks_abort_the_read() {
    let keys = ids(2);
    for fault in [
        Fault::Cancelled,
        Fault::CancelAfterDetail,
        Fault::Load,
        Fault::Detail,
        Fault::NoProgress,
    ] {
        let mut r = reader(&keys, 2);
        r.source.fault = fault;
        r.source.records[1].kind = 2;
        assert!(r.read(0, 0, false, keys.len(), false).is_none());
        assert!(r.source.page.is_empty());
        match r.source.fault {
            Fault::Cancelled => assert!(r.source.batches.is_empty()),
            Fault::Load => assert!(r.source.details.is_empty()),
            Fault::Detail | Fault::CancelAfterDetail => {
                assert_eq!(r.source.details, [(1, Decision::Latest)])
            }
            Fault::NoProgress => assert!((1..=4).contains(&r.source.details.len())),
            Fault::None => unreachable!(),
        }
    }
}
