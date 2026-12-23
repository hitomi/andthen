//! Exercise authorized lineage through real writer transactions and backups.
use super::{Fixture, contracts::grant, note, plan};
use crate::{
    VOLUME_STALE,
    content::*,
    documents::{ChatTurn, ChatWrite},
    live::Live,
};
use andthen_core::{
    content::{
        Asset, Availability, Origin, Representation, Retention, Revision as Payload, Role,
        Selected, Selection,
        access::{Access, Intent, Purpose},
    },
    operation::Delivery,
    search::fields,
};
use serde_json::json;
use uuid::Uuid;

fn history(live: &Live, members: &[HistoryMember<'_>]) -> HistoryReceipt {
    live.save_history(
        Uuid::new_v4(),
        1.,
        HistoryInfo::default(),
        members,
        grant(Origin::Clipboard, Intent::Observe),
        || false,
    )
    .unwrap()
}

fn event_image(live: &Live) -> (Uuid, Selected) {
    let mut members = ["A", "B", "C", "D", "E"].map(|text| HistoryMember {
        material: Material::Text(text),
        rich: None,
        markup: None,
    });
    members[4] = HistoryMember {
        material: Material::Image(b"synthetic pixels"),
        rich: None,
        markup: Some(b"seal"),
    };
    let saved = history(live, &members);
    let source = saved.receipt.outputs()[4];
    let event = saved.receipt.event().unwrap();
    let (revision, observed) = live
        .read(|db, _| {
            Ok((
                db.read_revision(source)?.unwrap(),
                db.member(source, event, 4)?.unwrap(),
            ))
        })
        .unwrap();
    let asset = Asset {
        digest: revision.rendered.unwrap(),
        availability: Availability::Ready,
        bytes: None,
    };
    let selected = Payload::image(source, Origin::Clipboard, Retention::Library, asset)
        .select()
        .with_event(observed)
        .unwrap()
        .with_member(4)
        .unwrap();
    (event, selected)
}

fn ocr(source: &Selected, text: &str) -> Selected {
    source.clone().with_ocr(text, Some(b"seal")).unwrap()
}

fn image_uses(image: &Selected, text: &str, between: Selected) -> Selection {
    let image = ocr(image, text);
    Selection::bound(
        vec![
            image.clone().with_role(Role::Attachment),
            image.clone().represent(Representation::OcrText).unwrap(),
            between,
            image.clone().with_role(Role::Attachment),
        ],
        vec![0, 0, 1, 2],
    )
    .unwrap()
}

fn check_sparse(rows: &[Input], event: Uuid, selection: &Selection) {
    assert_eq!(rows.len(), 3);
    for (edge, (position, source)) in rows.iter().zip([(0, 0), (1, 0), (3, 2)]) {
        let used = &selection.items()[position];
        assert_eq!((edge.position, edge.source_position), (position, source));
        assert_eq!(edge.reference, used.reference());
        assert_eq!((edge.event, edge.member), (Some(event), Some(4)));
        assert_eq!(edge.representation, used.representation());
        assert_eq!(edge.role, used.role());
        assert_eq!(
            edge.ocr_revision,
            if position == 1 {
                used.ocr_revision()
            } else {
                None
            }
        );
    }
}

#[test]
fn repeated_use_and_repeated_selection_stay_distinct_on_replay_and_restore() {
    let (fixture, live) = Fixture::create();
    let (_, source) = event_image(&live);
    let items = vec![source.clone(), source.with_role(Role::Context)];
    let first = Selection::bound(items.clone(), vec![0, 0]).unwrap();
    let second = Selection::bound(items, vec![0, 1]).unwrap();
    let outputs = [Output::Text {
        id: Uuid::new_v4(),
        text: "result",
    }];
    let save = plan(&first, &outputs);
    let other = Publication {
        grant: plan(&second, &outputs).grant,
        ..save
    };
    let one = live.publish_content(&save, || false).unwrap().outputs()[0];
    let separate = [Output::Text {
        id: Uuid::new_v4(),
        text: "result",
    }];
    let two = live
        .publish_content(&plan(&second, &separate), || false)
        .unwrap()
        .outputs()[0];
    drop(live);
    let live = fixture.reopen();
    let copy = fixture.restore(&live);
    for db in [&live, &copy] {
        assert_eq!(db.publish_content(&other, || false), Err(VOLUME_STALE));
        assert!(db.publish_content(&save, || false).unwrap().replayed());
        db.read(|catalog, _| {
            for (output, expected) in [(one, [0, 0]), (two, [0, 1])] {
                let details = catalog.input_details(output)?;
                assert_eq!(
                    details
                        .iter()
                        .map(|row| row.source_position)
                        .collect::<Vec<_>>(),
                    expected
                );
            }
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn staged_publication_preserves_ocr_and_sparse_edges_after_midpoint_delete() {
    let (fixture, live) = Fixture::create();
    let (event, image) = event_image(&live);
    let removed = note(&live, "to remove");
    let between = Payload::note(removed, Origin::Authored, "to remove", removed).select();
    let uses = image_uses(&image, "before", between.clone());
    let changed = image_uses(&image, "after", between);
    let ids = [0; 4].map(|_| Uuid::new_v4());
    let batch = |input, seal| {
        [
            Output::Text {
                id: ids[0],
                text: "caption",
            },
            Output::Image {
                id: ids[1],
                input: 3,
                seal: Some(b"seal"),
            },
            Output::Rendered {
                input: Some(input),
                id: ids[2],
                bytes: b"transformed",
                seal,
            },
            Output::Rendered {
                input: Some(TransformSource::AllInputs(3)),
                id: ids[3],
                bytes: b"whole group",
                seal: Some(b"projected"),
            },
        ]
    };
    for invalid in [
        batch(TransformSource::Single(0), None),
        batch(TransformSource::Single(1), Some(b"seal")),
        batch(TransformSource::Single(4), Some(b"seal")),
        batch(TransformSource::AllInputs(0), None),
        batch(TransformSource::AllInputs(1), Some(b"seal")),
        batch(TransformSource::AllInputs(4), Some(b"seal")),
    ] {
        assert_eq!(
            live.reserve_publication(&plan(&uses, &invalid)),
            Err(crate::sqlite::INVALID_ARGUMENT)
        );
        assert!(live.pending_publications().unwrap().is_empty());
    }
    let outputs = batch(TransformSource::Single(0), Some(b"projected"));
    let save = plan(&uses, &outputs);
    let modified = Publication {
        grant: plan(&changed, &outputs).grant,
        ..save
    };
    live.reserve_publication(&save).unwrap();
    for source in [TransformSource::Single(3), TransformSource::AllInputs(0)] {
        let swapped = batch(source, Some(b"projected"));
        assert_eq!(
            live.reserve_publication(&Publication {
                outputs: &swapped,
                grant: save.grant.clone(),
                ..save
            }),
            Err(VOLUME_STALE)
        );
    }
    assert_eq!(live.reserve_publication(&modified), Err(VOLUME_STALE));
    drop(live);
    let live = fixture.reopen();
    assert_eq!(live.pending_publications().unwrap(), [save.key]);
    assert!(live.recover_publications().unwrap().is_empty());
    assert_eq!(live.publish_content(&modified, || false), Err(VOLUME_STALE));
    let replay = live.publish_content(&save, || false).unwrap();
    assert!(replay.replayed());
    let [derived, copied, transformed, combined] = replay.outputs() else {
        panic!()
    };
    live.publish_record(false, |repo| repo.remove(&[key(removed.id())]))
        .unwrap();
    drop(live);
    let live = fixture.reopen();
    let copy = fixture.restore(&live);
    for store in [&live, &copy] {
        store
            .read(|db, _| {
                check_sparse(&db.input_details(*derived)?, event, &uses);
                let all = db.input_details(*combined)?;
                check_sparse(&all, event, &uses);
                assert!(all.iter().all(|input| input.output_position == 3));
                let copied = db.input_details(*copied)?;
                assert_eq!(copied.len(), 1);
                assert_eq!(copied[0].output_position, 1);
                assert_eq!((copied[0].position, copied[0].source_position), (3, 2));
                let inputs = db.input_details(*transformed)?;
                assert_eq!(inputs.len(), 1);
                assert_eq!(inputs[0].output_position, 2);
                assert_eq!((inputs[0].position, inputs[0].source_position), (0, 0));
                assert_eq!(
                    db.read_revision(*transformed)?.unwrap().markup.as_deref(),
                    Some(&b"projected"[..])
                );
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn saving_individual_results_does_not_link_neighbors_or_private_items() {
    let (fixture, live) = Fixture::create();
    let source = note(&live, "text");
    let item = Payload::note(source, Origin::Authored, "text", source).select();
    let selection = Selection::bound(
        vec![item.clone(), item.clone().session_only(), item],
        vec![2, 0, 1],
    )
    .unwrap();
    let outputs = [0; 3].map(|_| Output::Text {
        id: Uuid::new_v4(),
        text: "text",
    });
    let save = Publication {
        grant: Access::publish(&selection, Purpose::SaveSelected).unwrap(),
        ..plan(&selection, &outputs)
    };
    let receipt = live.publish_content(&save, || false).unwrap();
    let [first, private, last] = receipt.outputs() else {
        panic!()
    };
    let copy = fixture.restore(&live);
    for store in [&live, &copy] {
        store
            .read(|db, _| {
                assert_eq!(db.outputs(source)?, [*first, *last]);
                assert!(db.input_details(*private)?.is_empty());
                for (output, expected) in [(*first, (0, 2)), (*last, (2, 1))] {
                    let rows = db.input_details(output)?;
                    assert_eq!(rows.len(), 1);
                    assert_eq!((rows[0].position, rows[0].source_position), expected);
                }
                Ok(())
            })
            .unwrap();
        store
            .publish_record(false, |repo| repo.remove(&[key(first.id())]))
            .unwrap();
        store
            .read(|db, _| {
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM inputs", &[])?, 1);
                assert_eq!(db.input_details(*last)?[0].position, 2);
                Ok(())
            })
            .unwrap();
    }
}

fn save_chat(
    live: &Live,
    conversation: Uuid,
    create: bool,
    turns: Vec<ChatTurn<'_>>,
) -> crate::sqlite::Result<()> {
    let body = json!({
        "id": key(conversation), "kind": "conversation", "version": 1,
        "title": "question", "text": "question", "searchTerms": [],
    })
    .to_string()
    .into_bytes();
    live.write(|db| {
        db.chat_transaction(|| {
            db.save_chat(&key(conversation), create, |_| {
                Ok(ChatWrite {
                    template: Uuid::nil(),
                    template_snapshot: vec![],
                    metadata: vec![],
                    created: 0.,
                    used: 1.,
                    version: 1,
                    fields: fields(&body)?,
                    body,
                    references: vec![],
                    turns,
                })
            })
        })
    })
}

fn turn<'a>(id: Uuid, inputs: Option<&'a Selection>, finished: bool) -> ChatTurn<'a> {
    ChatTurn {
        id,
        inputs,
        definition: 1,
        time: 1.,
        context: vec![],
        retry_of: None,
        request: b"synthetic prompt".to_vec(),
        status: if finished { "interrupted" } else { "receiving" },
        finished,
        answer: "checkpoint",
    }
}

#[test]
fn ai_admission_checkpoint_and_retry_preserve_uses_without_temporary_ancestors() {
    let (fixture, live) = Fixture::create();
    let (event, image) = event_image(&live);
    let temp = Payload::text(
        andthen_core::content::ContentRef::session(Uuid::new_v4()).unwrap(),
        Origin::Selection,
        Retention::Session,
        "unique-unretained-private-marker",
    )
    .select();
    let uses = image_uses(&image, "recognized", temp);
    let other = Selection::bound(uses.items().to_vec(), vec![0, 1, 2, 3]).unwrap();
    let conversation = Uuid::new_v4();
    let id = Uuid::new_v4();
    let original = || turn(id, Some(&uses), false);
    let changed = || turn(id, Some(&other), false);
    save_chat(&live, conversation, true, vec![original()]).unwrap();
    assert_eq!(
        save_chat(&live, conversation, false, vec![changed()]),
        Err(VOLUME_STALE)
    );
    assert!(
        !live
            .read(|db, _| db.turn_matches(&key(conversation), &changed()))
            .unwrap()
    );
    save_chat(&live, conversation, false, vec![original()]).unwrap();
    assert_eq!(live.commit_fact(id), Ok(CommitFact::Committed));
    let final_id = live.read(|db, _| db.finalization_key(id)).unwrap().unwrap();
    drop(live);
    let live = fixture.reopen();
    let copy = fixture.restore(&live);
    for (store, state) in [
        (&live, TurnRecovery::Resume),
        (&copy, TurnRecovery::Snapshot),
    ] {
        store
            .read(|db, _| {
                assert_eq!(db.turn_recovery(id)?, state);
                assert_eq!(db.finalization_key(id)?, Some(final_id));
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM inputs", &[])?, 3);
                let matching = db.0.scalar(
                    c"SELECT count(*) FROM inputs
                  WHERE (position,source_position) IN ((0,0),(1,0),(3,2))
                  AND occurrence=? AND member=4",
                    &[Text(&key(event))],
                )?;
                assert_eq!(matching, 3);
                Ok(())
            })
            .unwrap();
    }
    let bytes = std::fs::read(fixture.0.join("backup/AndThen.sqlite")).unwrap();
    let marker = b"unique-unretained-private-marker";
    assert!(!bytes.windows(marker.len()).any(|w| w == marker));
    let finished = || turn(id, None, true);
    assert_eq!(
        save_chat(&copy, conversation, false, vec![finished()]),
        Err(VOLUME_STALE)
    );
    save_chat(&live, conversation, false, vec![finished()]).unwrap();
    let retry = Uuid::new_v4();
    let retry_turn = || ChatTurn {
        retry_of: Some(id),
        ..turn(retry, None, true)
    };
    save_chat(&live, conversation, false, vec![finished(), retry_turn()]).unwrap();
    drop(live);
    let live = fixture.reopen();
    let answer = |turn_id| andthen_core::content::ContentRef::new(turn_id, 1).unwrap();
    let details = |turn_id| {
        live.read(|db, _| db.input_details(answer(turn_id)))
            .unwrap()
    };
    let edges = details(id);
    assert_eq!(edges, details(retry));
    check_sparse(&edges, event, &uses);
    let snapshot = live
        .read(|db, _| db.clipboard_snapshot("", "all", false))
        .unwrap()
        .0;
    live.publish_record(false, |repo| repo.clear_history(&snapshot, |_| Ok(())))
        .unwrap();
    assert!(details(id).is_empty() && details(retry).is_empty());
    let after_deletion = Uuid::new_v4();
    let post = ChatTurn {
        retry_of: Some(id),
        ..turn(after_deletion, None, true)
    };
    save_chat(
        &live,
        conversation,
        false,
        vec![finished(), retry_turn(), post],
    )
    .unwrap();
    assert!(details(after_deletion).is_empty());
}

#[test]
fn same_event_same_version_different_formats_or_witnesses() {
    let (fixture, live) = Fixture::create();
    let lhs = HistoryMember {
        material: Material::Text("text"),
        rich: Some(b"rich"),
        markup: None,
    };
    let rhs = HistoryMember { rich: None, ..lhs };
    let path = fixture.0.join("example");
    std::fs::write(&path, b"one").unwrap();
    let original = [freeze_file(path.clone())];
    std::fs::rename(&path, fixture.0.join("previous")).unwrap();
    std::fs::write(&path, b"other").unwrap();
    let newer = [freeze_file(path)];
    assert_ne!(original[0].identity, newer[0].identity);
    let f1 = HistoryMember {
        material: Material::Files(&original),
        rich: None,
        markup: None,
    };
    let f2 = HistoryMember {
        material: Material::Files(&newer),
        ..f1
    };
    let masked = HistoryMember {
        material: Material::Image(b"image"),
        rich: None,
        markup: Some(b"mask"),
    };
    let unmasked = HistoryMember {
        markup: None,
        ..masked
    };
    let receipt = history(&live, &[lhs, rhs, f1, f2, masked, unmasked]).receipt;
    let event = receipt.event().unwrap();
    let items = receipt.outputs();
    assert_eq!(items[0], items[1]);
    assert_eq!(items[2], items[3]);
    assert_ne!(items[4], items[5]);
    drop(live);
    let live = fixture.reopen();
    let copy = fixture.restore(&live);
    for store in [&live, &copy] {
        store
            .read(|db, _| {
                assert_eq!(db.history_event(event)?, items);
                assert_eq!(db.rich_text(items[1], event, 1)?, None);
                assert_eq!(db.rich_text(items[0], event, 0)?, Some(b"rich".to_vec()));
                let wrong = Payload::rich_text(
                    db.member(items[1], event, 1)?.unwrap(),
                    Origin::Clipboard,
                    Retention::Library,
                    "text",
                    b"rich".to_vec().into(),
                )
                .unwrap()
                .select()
                .with_member(1)
                .unwrap()
                .represent(Representation::RichText)
                .unwrap();
                assert_eq!(db.validate_input(&wrong), Err(VOLUME_STALE));
                db.validate_input(&wrong.with_member(0).unwrap())?;
                for (slot, expected) in [(3, &newer), (2, &original), (3, &newer)] {
                    assert_eq!(
                        db.file_refs(items[slot], Some(event), Some(slot))?,
                        *expected
                    );
                }
                let a = db.read_revision(items[4])?.unwrap();
                let b = db.read_revision(items[5])?.unwrap();
                assert_eq!(a.rendered, b.rendered);
                assert_ne!(a.markup, b.markup);
                let forged = Payload::files(
                    items[2],
                    Origin::Clipboard,
                    Retention::Library,
                    newer.to_vec(),
                )
                .unwrap()
                .select()
                .with_event(db.member(items[2], event, 2)?.unwrap())
                .unwrap()
                .with_member(2)
                .unwrap();
                assert_eq!(db.validate_input(&forged), Err(VOLUME_STALE));
                db.validate_input(&forged.with_member(3).unwrap())?;
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn retry_delivery_rejects_changed_slot_or_ocr_revision() {
    let (fixture, live) = Fixture::create();
    let (_, image) = event_image(&live);
    let parts = |text, source| {
        let input = ocr(&image, text);
        Selection::bound(
            vec![
                input.clone(),
                input.represent(Representation::OcrText).unwrap(),
            ],
            vec![0, source],
        )
        .unwrap()
    };
    let id = Uuid::new_v4();
    let uses = parts("original", 0);
    assert!(
        live.prepare_materials(id, 0, 1, Delivery::Copy, &uses, false)
            .unwrap()
    );
    live.finish_delivery(id, 0, 1, delivery::Outcome::Failed)
        .unwrap();
    drop(live);
    let live = fixture.reopen();
    let pending = live.read(|db, _| db.pending_deliveries()).unwrap();
    assert_eq!(pending[0].materials[1].source_position, 0);
    assert_eq!(
        pending[0].materials[1].ocr_revision,
        uses.items()[1].ocr_revision()
    );
    for changed in [parts("original", 1), parts("changed", 0)] {
        assert_eq!(
            live.prepare_materials(id, 0, 2, Delivery::Copy, &changed, false),
            Err(VOLUME_STALE)
        );
    }
    assert!(
        live.prepare_materials(id, 0, 2, Delivery::Copy, &uses, false)
            .unwrap()
    );
}
