//! A7 cross-page behavior against a real, isolated Live catalog.
use crate::{input::history::browser::Browser, workspace::CatalogSession};
use andthen_core::content::{
    Origin,
    access::{Access, History, Intent, Policy, ReadGrant},
};
use andthen_storage::{
    content::{Chapter, HistoryInfo, HistoryMember, Material, Query},
    live::Live,
};
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

struct Library(PathBuf);
impl Library {
    fn fresh() -> (Self, Arc<Live>) {
        let root = std::env::temp_dir().join(format!("AndThen-a7-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let live = Live::open(&root, false, 1 << 20).unwrap();
        (Self(root), live)
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn grant() -> ReadGrant {
    let policy = Policy {
        authorized: true,
        same_library: true,
        focused: true,
        current: true,
        history: History::Enabled,
        ..Policy::default()
    };
    Access::begin(Origin::Clipboard, Intent::Observe, policy)
        .unwrap()
        .grant(policy)
        .unwrap()
}

fn copy(live: &Live, event: u128, values: &[String]) -> Uuid {
    let members = values
        .iter()
        .map(|s| HistoryMember {
            material: Material::Text(s),
            rich: None,
            markup: None,
        })
        .collect::<Vec<_>>();
    live.save_history(
        Uuid::from_u128(event),
        1_780_000_000. + event as f64,
        HistoryInfo::default(),
        &members,
        grant(),
        || false,
    )
    .unwrap()
    .entry
}

#[test]
fn quick_paste_retains_the_event_when_an_unseen_record_is_copied_again() {
    let (_root, live) = Library::fresh();
    let session = CatalogSession::new(live.clone());
    for i in 1..=128 {
        copy(&live, i, &[format!("text {i}")]);
    }
    let mut menu = Browser::new(session.token());
    menu.menu(false).unwrap();
    let limit = menu.project().rows.len();
    let unseen = 128 - limit as u128;
    assert!(unseen > 0);
    let entry = copy(&live, 129, &[format!("text {unseen}")]);
    for _ in 0..limit {
        menu.step(1).unwrap();
    }
    let selected = menu.active().unwrap();
    assert_eq!(selected.id, entry.into_bytes());
    assert!(selected.has_event);
    assert_eq!(selected.event, Uuid::from_u128(unseen).into_bytes());
    menu.menu(false).unwrap();
    let refreshed = menu.active().unwrap();
    assert_eq!(refreshed.id, selected.id);
    assert_eq!(refreshed.event, Uuid::from_u128(129).into_bytes());
}

#[test]
fn grouped_hits_keep_each_event_member_and_literal_match() {
    let (_root, live) = Library::fresh();
    let texts = (0..53)
        .map(|n| format!("needle 第{n}项 needle"))
        .collect::<Vec<_>>();
    let entry = copy(&live, 1, &texts);
    assert_eq!(entry, copy(&live, 2, &texts));
    let mut expected = vec![];
    for event in [2, 1] {
        for (member, text) in texts.iter().enumerate() {
            for (start, literal) in text.match_indices("needle") {
                expected.push((Uuid::from_u128(event), member, start..start + literal.len()));
            }
        }
    }
    let actual = live
        .read(|db, _| {
            let counts = db.chapter_counts(
                &Query {
                    text: "needle",
                    ..Default::default()
                },
                Chapter {
                    category: "clipboard",
                    recent: true,
                    images: false,
                },
                || Ok(()),
            )?;
            assert_eq!((counts.records, counts.hits), (1, 212));
            let mut actual = vec![];
            loop {
                let page = db.group_hits(
                    &Query {
                        text: "needle",
                        ..Default::default()
                    },
                    Chapter {
                        category: "clipboard",
                        recent: true,
                        images: false,
                    },
                    entry,
                    actual.len(),
                    20,
                    || Ok(()),
                )?;
                assert!(page.hits.len() <= 20);
                for hit in page.hits {
                    assert_eq!(hit.owner, entry);
                    assert_eq!(hit.field.as_deref(), Some("text"));
                    actual.push((
                        hit.event().unwrap(),
                        hit.member.unwrap(),
                        hit.range.unwrap(),
                    ));
                }
                if !page.more {
                    break;
                }
            }
            Ok(actual)
        })
        .unwrap();
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

#[test]
fn frozen_menu_skips_a_whole_removed_page_and_goes_back_without_substitution() {
    let (_root, live) = Library::fresh();
    let session = CatalogSession::new(live.clone());
    for i in 1..=180 {
        copy(&live, i, &[format!("row {i}")]);
    }
    let mut menu = Browser::new(session.token());
    menu.menu(false).unwrap();
    let first = menu.project();
    let size = first.rows.len();
    let before = first.rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    let mut snapshot = live
        .read(|db, _| db.clipboard_snapshot("", "all", true))
        .unwrap()
        .0;
    snapshot.reverse();
    let removed = &snapshot[size..2 * size];
    live.publish_record(false, |repo| repo.clear_history(removed, |_| Ok(())))
        .unwrap();
    copy(&live, 181, &[format!("row {}", 180 - size)]);
    menu.perform("more", "", "");
    let second = menu.project();
    assert_eq!(second.rows.len(), size);
    assert_eq!(
        menu.active().unwrap().event,
        Uuid::from_u128(180 - 2 * size as u128).into_bytes()
    );
    menu.perform("previous", "", "");
    assert!(menu.project().rows.iter().map(|r| &r.key).eq(before.iter()));
    let mut history = Browser::new(session.token());
    history.history(None, None, false, false).unwrap();
    let active = history.active().unwrap();
    copy(&live, 182, &["newer".into()]);
    history.perform("more", "", "");
    assert_eq!(history.project().issue, -603);
    assert_eq!(history.active(), Some(active));
}

#[test]
fn history_detail_keeps_one_exact_anchor_across_timeline_pages() {
    let (_root, live) = Library::fresh();
    let session = CatalogSession::new(live.clone());
    let mut owner = Uuid::nil();
    for event in 1..=56 {
        owner = copy(&live, event, &["shared".into()]);
    }
    let mut history = Browser::new(session.token());
    let event = Uuid::from_u128(1).into_bytes();
    history
        .history(Some(owner.into_bytes()), Some(event), false, false)
        .unwrap();
    for (offset, op) in [
        (0, "olderEvents"),
        (20, "olderEvents"),
        (40, "newerEvents"),
        (20, "newerEvents"),
    ] {
        let page = history.project();
        let row = crate::input::ClipboardFrame::get(page.active.unwrap().frame.unwrap()).unwrap();
        assert_eq!(row.event_offset, offset);
        assert_eq!(row.event_total, 56);
        assert!(row.events.len() <= 21);
        assert_eq!(history.active().unwrap().event, event);
        history.perform(op, &page.preview.unwrap(), "");
    }
}
