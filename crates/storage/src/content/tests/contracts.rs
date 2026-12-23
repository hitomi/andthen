//! Exercise the public boundaries with real SQLite files, including restarts.
use super::{Fixture, note, plan, query};
use crate::{
    CANCELLED, VOLUME_STALE,
    content::{delivery::Outcome, *},
    documents::{ChatTurn, ChatWrite},
    live::Live,
    sqlite::INVALID_ARGUMENT,
};
use andthen_core::{
    content::{
        Availability, ContentRef, Occurrence, Origin, Representation, Retention,
        Revision as Payload, Selection,
        access::{Access, Intent, Purpose, ReadGrant},
    },
    operation::Delivery,
    search::fields,
};
use serde_json::json;
use std::{cell::Cell, fs};
use uuid::Uuid;

fn observation() -> Occurrence {
    Occurrence {
        reference: ContentRef::new(Uuid::new_v4(), 1).unwrap(),
        id: Uuid::new_v4(),
        app: Some("Source app".into()),
        url: None,
        timestamp_ms: 1700000000123,
    }
}

#[test]
fn staged_save_rechecks_every_source_and_preserves_local_recovery() {
    use andthen_core::content::Authority;
    use std::sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    };

    let (fixture, live) = Fixture::create();
    let reference = note(&live, "source");
    let issuer = Authority::default();
    let item = Payload::note(reference, Origin::Authored, "source", reference).select();
    let state = Arc::new(AtomicU8::new(0));
    let second = issuer.issue_version(item.clone(), state.clone()).unwrap();
    let selected = Selection::new(vec![issuer.issue(item, None).unwrap(), second]).unwrap();
    let outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"restricted",
        seal: None,
    }];
    let bound = plan(&selected, &outputs);
    live.reserve_publication(&bound).unwrap();
    state.store(1, Ordering::Release);
    assert_eq!(live.publish_content(&bound, || false), Err(CANCELLED));
    assert_eq!(live.authorize_batch(&bound, true, || true), Err(CANCELLED));
    state.store(0, Ordering::Release);
    live.authorize_batch(&bound, true, || true).unwrap();
    live.simulate_legacy_batch(bound.key).unwrap();
    assert_eq!(
        live.authorize_batch(&bound, true, || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        live.resume_publication(bound.key, || false),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        live.authorize_recovery(bound.key, live.generation(), || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(live.abandon_publication(bound.key), Err(VOLUME_STALE));

    let local_outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"local",
        seal: None,
    }];
    let local = plan(&selected, &local_outputs);
    live.reserve_publication(&local).unwrap();
    drop(live);
    let live = fixture.reopen();
    assert_eq!(
        live.recover_publications().unwrap(),
        [(bound.key, VOLUME_STALE)]
    );
    assert_eq!(live.commit_fact(local.key), Ok(CommitFact::Committed));
    assert_eq!(
        live.authorize_batch(&bound, true, || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(live.publish_content(&bound, || false), Err(VOLUME_STALE));
    assert_eq!(live.pending_publications().unwrap(), [bound.key]);
}

#[test]
fn staged_import_recovery_respects_the_original_source_and_write_epochs() {
    let (fixture, live) = Fixture::create();
    let request = |key, event: &Occurrence| {
        Ingest::new(
            key,
            event,
            Material::Text("preserve the original event"),
            grant(Origin::Import, Intent::Confirm),
        )
    };
    let stage = |db: &Live, plan: &Ingest| {
        // Interrupt only after the staging transaction has committed.
        let checks = Cell::new(0);
        let result = db.ingest_content(plan, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        });
        assert_eq!(result, Err(CANCELLED));
        assert_eq!(db.commit_fact(plan.key()), Ok(CommitFact::Uncommitted));
        assert!(db.pending_publications().unwrap().contains(&plan.key()));
    };
    let local = request(Uuid::new_v4(), &observation());
    let bound = request(Uuid::new_v4(), &observation());
    let resumed = request(Uuid::new_v4(), &observation());
    for plan in [&local, &bound, &resumed] {
        stage(&live, plan);
    }
    let id = bound.key();
    let generation = live.generation();
    // Keep the matching request fingerprint. The legacy generation alone
    // must prevent ordinary retry, reauthorization and abandonment.
    live.simulate_legacy_batch(id).unwrap();
    assert_eq!(live.resume_publication(id, || false), Err(VOLUME_STALE));
    assert_eq!(live.ingest_content(&bound, || true), Err(CANCELLED));
    assert_eq!(
        live.ingest_content(&request(id, bound.event()), || false),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        live.discard_interrupted_save(id, generation, || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(live.reauthorize_publication(id), Err(VOLUME_STALE));
    assert_eq!(live.abandon_publication(id), Err(VOLUME_STALE));
    let mut different = resumed.event().clone();
    different.id = Uuid::new_v4();
    assert_eq!(
        live.ingest_content(&request(resumed.key(), &different), || false),
        Err(VOLUME_STALE)
    );
    let receipt = live.ingest_content(&resumed, || false).unwrap();
    assert_eq!(receipt.event(), Some(resumed.event().id));
    assert!(!receipt.replayed());
    let replay = live.ingest_content(&resumed, || true).unwrap();
    assert!(replay.replayed());
    assert_eq!(replay.event(), receipt.event());
    assert_eq!(replay.outputs(), receipt.outputs());
    drop(live);
    let live = fixture.reopen();
    assert_eq!(live.recover_publications().unwrap(), [(id, VOLUME_STALE)]);
    assert_eq!(
        live.receipt(local.key()).unwrap().unwrap().event(),
        Some(local.event().id)
    );
    assert_eq!(live.ingest_content(&bound, || false), Err(VOLUME_STALE));
    let revoked = request(Uuid::new_v4(), &observation());
    stage(&live, &revoked);
    live.revoke_writes().unwrap();
    drop(live);
    let live = fixture.reopen();
    assert_eq!(live.recover_publications().unwrap().len(), 2);
    assert_eq!(
        live.authorize_recovery(id, live.generation(), || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        live.discard_interrupted_save(revoked.key(), live.generation(), || true),
        Err(VOLUME_STALE)
    );
    let receipt = live
        .authorize_recovery(revoked.key(), live.generation(), || true)
        .unwrap();
    assert_eq!(receipt.outputs(), [revoked.event().reference]);
    assert_eq!(receipt.event(), Some(revoked.event().id));
    assert_eq!(live.pending_publications().unwrap(), [id]);
    assert_eq!(
        live.discard_interrupted_save(id, generation, || true),
        Err(VOLUME_STALE)
    );
    assert_eq!(live.abandon_publication(id), Err(VOLUME_STALE));
    assert_eq!(
        live.discard_interrupted_save(id, live.generation(), || false),
        Err(VOLUME_STALE)
    );
    assert_eq!(live.commit_fact(id), Ok(CommitFact::Uncommitted));
    live.discard_interrupted_save(id, live.generation(), || true)
        .unwrap();
    assert_eq!(live.commit_fact(id), Ok(CommitFact::Retired));
    assert!(live.pending_publications().unwrap().is_empty());
    assert_eq!(
        live.discard_interrupted_save(id, live.generation(), || true),
        Err(VOLUME_STALE)
    );
}

pub(super) fn grant(origin: Origin, intent: Intent) -> ReadGrant {
    Access::acquire(origin, intent).unwrap()
}

#[test]
fn history_revocation_rolls_back_the_card_and_stops_image_continuation() {
    // Cancel just before a text commit, on entry to the image continuation,
    // and after the image card has been written but before it commits.
    for (material, stop) in [
        (Material::Text("queued"), 2),
        (Material::Image(b"queued image"), 3),
        (Material::Image(b"queued image"), 6),
    ] {
        let (_fixture, live) = Fixture::create();
        let id = Uuid::new_v4();
        let checks = Cell::new(0);
        let saved = live.save_history(
            id,
            123.,
            HistoryInfo::default(),
            &[HistoryMember {
                material,
                rich: None,
                markup: None,
            }],
            grant(Origin::Clipboard, Intent::Observe),
            || {
                checks.set(checks.get() + 1);
                checks.get() >= stop
            },
        );
        assert_eq!(saved, Err(CANCELLED));
        assert_eq!(checks.get(), stop);
        if stop > 2 {
            assert_eq!(live.pending_publications().unwrap(), [id]);
            live.revoke_writes().unwrap();
            assert!(live.resume_publication(id, || false).is_err());
        } else {
            assert!(live.pending_publications().unwrap().is_empty());
        }
        assert!(
            live.read(|db, _| db.clipboard_owner(&key(id)))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn native_text_and_clipboard_share_a_read_path_without_sharing_identity() {
    let (fixture, live) = Fixture::create();
    let raw = "Ａ\0甲😀\r\nfirst";
    let event = observation();
    let publication = Uuid::new_v4();
    let acquisition = Ingest::new(
        publication,
        &event,
        Material::Text(raw),
        grant(Origin::Import, Intent::Confirm),
    );
    let invalid_source = Ingest::new(
        publication,
        &event,
        Material::Text(raw),
        grant(Origin::Screenshot, Intent::Confirm),
    );
    assert_eq!(
        live.ingest_content(&invalid_source, || false),
        Err(INVALID_ARGUMENT)
    );
    let denied = Ingest::new(
        publication,
        &event,
        Material::Text(raw),
        grant(Origin::Import, Intent::Preview),
    );
    assert_eq!(
        live.ingest_content(&denied, || false),
        Err(INVALID_ARGUMENT)
    );
    let cancelled = Cell::new(false);
    assert_eq!(
        live.ingest_content(&acquisition, || cancelled.replace(true)),
        Err(CANCELLED)
    );
    live.read(|db, _| {
        assert_eq!(db.search_content(&query(""), 1, 0)?.total, 0);
        assert_eq!(
            db.0.scalar(
                c"SELECT count(*) FROM commits WHERE purpose='acquisition'",
                &[]
            )?,
            0
        );
        Ok(())
    })
    .unwrap();

    let first = live.ingest_content(&acquisition, || false).unwrap();
    assert_eq!(first.outputs(), [event.reference]);
    assert_eq!(first.event(), Some(event.id));
    assert!(!first.replayed());
    assert!(
        live.ingest_content(&acquisition, || false)
            .unwrap()
            .replayed()
    );
    let conflict = Ingest::new(
        publication,
        &event,
        Material::Text("altered"),
        grant(Origin::Import, Intent::Confirm),
    );
    assert_eq!(live.ingest_content(&conflict, || false), Err(VOLUME_STALE));
    live.write(|db| {
        let item = key(event.reference.id());
        assert!(db.edit_inspector(&item, |raw| {
            let mut card = crate::content::parse(raw)?;
            card["tags"] = json!(["review"]);
            Ok(card.to_string().into_bytes())
        })?);
        assert_eq!(
            db.edit_inspector(&item, |raw| {
                let mut card = crate::content::parse(raw)?;
                card["version"] = json!(2);
                card["text"] = json!("replaced");
                Ok(card.to_string().into_bytes())
            }),
            Err(VOLUME_STALE)
        );
        Ok(())
    })
    .unwrap();
    let copy_event = observation();
    let later = Occurrence {
        timestamp_ms: copy_event.timestamp_ms + 1,
        ..observation()
    };
    let clipboard = Ingest::new(
        Uuid::new_v4(),
        &copy_event,
        Material::Text(raw),
        grant(Origin::Clipboard, Intent::Observe),
    );
    let second = Ingest::new(
        Uuid::new_v4(),
        &later,
        Material::Text(raw),
        grant(Origin::Clipboard, Intent::Observe),
    );
    let copied = live.ingest_content(&clipboard, || false).unwrap();
    assert_ne!(copied.outputs(), first.outputs());
    assert_eq!(
        live.ingest_content(&second, || false).unwrap().outputs(),
        copied.outputs()
    );
    assert!(live.ingest_content(&second, || true).unwrap().replayed());

    let restored = fixture.restore(&live);
    drop(live);
    for live in [&restored, &fixture.reopen()] {
        live.read(|db, _| {
            db.rebuild_search(fields)?;
            let projected = key(event.reference.id());
            db.browse(&[projected], false, |_, row| {
                let card = crate::content::parse(row.body)?;
                assert_eq!(card["origin"], "import");
                assert_eq!(card["materialKind"], "text");
                assert_eq!(card["text"], raw);
                assert_eq!(card["tags"], json!(["review"]));
                Ok(())
            })?;
            assert_eq!(
                db.0.scalar(c"SELECT count(*) FROM records WHERE kind='content'", &[])?,
                1
            );
            assert_eq!(
                db.0.scalar(c"SELECT count(*) FROM records WHERE kind='note'", &[])?,
                0
            );
            assert_eq!(db.0.scalar(c"SELECT count(*) FROM executions", &[])?, 0);
            assert_eq!(db.0.scalar(c"SELECT count(*) FROM events", &[])?, 2);
            assert_eq!(db.0.scalar(c"SELECT count(*) FROM occurrences", &[])?, 3);
            let is_import = Query {
                origin: Some(Origin::Import),
                ..query("甲😀")
            };
            let hit = &db.search_content(&is_import, 1, 0)?.hits[0];
            assert_eq!(
                hit.target,
                Target::Content {
                    reference: event.reference,
                    event: Some(event.id)
                }
            );
            assert_eq!(hit.range, Some(4..11));
            let revision = db.read_revision(event.reference)?.unwrap();
            assert_eq!(revision.text.as_deref(), Some(raw));
            assert!(!revision.note);
            assert_eq!(db.acquisition_event(event.reference)?, Some(event.id));
            assert_eq!(db.acquisition_event(event.reference.next().unwrap())?, None);
            assert_eq!(db.acquisition_event(copied.outputs()[0])?, None);
            assert_eq!(
                db.member(event.reference, event.id, 0)?,
                Some(event.clone())
            );
            let item =
                Payload::text(event.reference, Origin::Import, Retention::Library, raw).select();
            for forged in [
                Occurrence {
                    timestamp_ms: event.timestamp_ms - 1,
                    ..event.clone()
                },
                Occurrence {
                    app: None,
                    ..event.clone()
                },
                Occurrence {
                    url: Some("other".into()),
                    ..event.clone()
                },
            ] {
                assert_eq!(
                    db.validate_input(&item.clone().with_event(forged).unwrap()),
                    Err(VOLUME_STALE)
                );
            }
            let results = db.search_content(&query("甲😀"), 1, 0)?;
            assert_eq!((results.total, results.hits.len()), (2, 1));
            assert_eq!(
                db.search_content(&query("甲😀"), 1, 1)?.hits[0].reference(),
                Some(event.reference)
            );
            let (rows, outside) = db.clipboard_snapshot("甲😀", "text", false)?;
            assert_eq!((rows.len(), outside, rows[0].events), (1, 0, 2));
            assert_eq!(
                db.clipboard_page("甲😀", "text", true, Default::default(), 5)?
                    .into_iter()
                    .map(|o| o.entry)
                    .collect::<Vec<_>>(),
                [rows[0].id]
            );
            let (all, outside) = db.clipboard_snapshot("absent", "text", true)?;
            assert_eq!((all.len(), outside), (1, 2));
            assert_eq!(db.clipboard_owner(&key(event.id))?, None);
            Ok(())
        })
        .unwrap();
        let replay = live.ingest_content(&acquisition, || true).unwrap();
        assert_eq!(replay.outputs(), first.outputs());
        assert_eq!(replay.event(), first.event());
        assert!(replay.replayed());
        live.publish_record(false, |repo| repo.remove(&[key(event.reference.id())]))
            .unwrap();
        assert_eq!(
            live.ingest_content(&acquisition, || false),
            Err(VOLUME_STALE)
        );
        live.read(|db,_| {
            assert_eq!(db.0.scalar(c"SELECT count(*) FROM commits c WHERE purpose='acquisition' AND fingerprint IS NULL AND NOT EXISTS (SELECT 1 FROM committed_versions v WHERE v.publication=c.publication)",&[])?,1);
            Ok(())
        }).unwrap();
    }
}

#[test]
fn retained_scope_reopens_the_exact_output_and_never_rebinds_a_replay() {
    let (fixture, live) = Fixture::create();
    let source = note(&live, "alpha\n旧正文");
    let input = Selection::one(Payload::note(
        source,
        Origin::Authored,
        "alpha\n旧正文",
        source,
    ));
    let id = Uuid::new_v4();
    let outputs = [Output::Note {
        id,
        text: "alpha\n旧正文",
    }];
    let publication = Publication {
        grant: Access::publish(&input, Purpose::SaveNote).unwrap(),
        ..plan(&input, &outputs)
    };
    let original = live
        .publish_content(&publication, || false)
        .unwrap()
        .outputs()[0];
    live.write(|db| db.replace_note(&key(id), &db.note_body(&key(id))?.unwrap(), "new body"))
        .unwrap();
    let history = Query {
        scope: Scope::Retained,
        operation: Some(publication.operation),
        ..query("旧正文")
    };
    drop(live);
    for _ in 0..2 {
        let live = fixture.reopen();
        let replay = live.publish_content(&publication, || false).unwrap();
        assert!(replay.replayed());
        assert_eq!(replay.outputs(), [original]);
        live.read(|db, _| {
            db.rebuild_search(fields)?;
            assert_eq!(
                db.search_content(
                    &Query {
                        scope: Scope::Current,
                        ..history
                    },
                    5,
                    0
                )?
                .total,
                0
            );
            let hit = &db.search_content(&history, 5, 0)?.hits[0];
            assert_eq!(hit.reference(), Some(original));
            assert_eq!(hit.range, Some(6..15));
            assert_eq!(
                db.read_revision(original)?.unwrap().text.as_deref(),
                Some("alpha\n旧正文")
            );
            assert_eq!(
                db.search_content(
                    &Query {
                        text: "new body",
                        ..history
                    },
                    1,
                    0
                )?
                .total,
                0
            );
            let all = Query {
                scope: Scope::Retained,
                ..query("")
            };
            assert_eq!(db.search_content(&all, 0, 0)?.total, 3);
            assert_eq!(
                db.search_content(&all, 1, 0)?.hits[0].reference(),
                Some(original.next().unwrap())
            );
            assert_eq!(
                db.search_content(&all, 1, 1)?.hits[0].reference(),
                Some(original)
            );
            Ok(())
        })
        .unwrap();
    }
    let live = fixture.reopen();
    live.remove_revision(&live.review_revision(original).unwrap())
        .unwrap();
    live.read(|db, _| {
        db.rebuild_search(fields)?;
        assert_eq!(db.search_content(&history, 5, 0)?.total, 0);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        live.publish_content(&publication, || false),
        Err(VOLUME_STALE)
    );
}

#[test]
fn grants_are_checked_against_the_actual_selection_and_the_complete_output_set() {
    let (_fixture, live) = Fixture::create();
    let id = note(&live, "saved");
    let public = Selection::one(Payload::note(id, Origin::Authored, "saved", id));
    let session = Payload::text(
        observation().reference,
        Origin::Selection,
        Retention::Session,
        "secret body",
    )
    .select()
    .fragment(7..11)
    .unwrap();
    let mixed = Selection::new(vec![public.single().unwrap().clone(), session.clone()]).unwrap();
    let text = Output::Text {
        id: Uuid::new_v4(),
        text: "body",
    };
    let note = Output::Note {
        id: Uuid::new_v4(),
        text: "body",
    };
    assert_eq!(
        live.publish_content(&plan(&public, &[note]), || false),
        Err(INVALID_ARGUMENT)
    );
    let forged_outputs = [text];
    let forged = Publication {
        grant: Access::publish(&mixed, Purpose::Derived).unwrap(),
        operation: "template.example",
        ..plan(&public, &forged_outputs)
    };
    assert_eq!(
        live.publish_content(&forged, || false),
        Err(INVALID_ARGUMENT)
    );
    let private = Selection::from(session);
    let permit = Access::publish(&private, Purpose::SaveNote).unwrap();
    for outputs in [
        vec![text],
        vec![note, text],
        vec![Output::Note {
            id: Uuid::new_v4(),
            text: "secret body",
        }],
    ] {
        let illegal = Publication {
            grant: permit.clone(),
            ..plan(&private, &outputs)
        };
        assert_eq!(
            live.publish_content(&illegal, || false),
            Err(INVALID_ARGUMENT)
        );
    }
    let outputs = [note];
    let allowed = Publication {
        grant: permit,
        ..plan(&private, &outputs)
    };
    let result = live.publish_content(&allowed, || false).unwrap().outputs()[0];
    live.read(|db, _| {
        assert_eq!(
            db.read_revision(result)?.unwrap().text.as_deref(),
            Some("body")
        );
        assert!(db.input_details(result)?.is_empty());
        assert_eq!(db.search_content(&query("secret"), 5, 0)?.total, 0);
        assert_eq!(db.0.scalar(c"SELECT count(*) FROM inputs", &[])?, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_fragment_grant_cannot_publish_the_whole_input_or_an_equal_fragment_elsewhere() {
    let (fixture, live) = Fixture::create();
    let event = observation();
    let text = "same secret same";
    let full = Payload::text(event.reference, Origin::Selection, Retention::Session, text).select();
    let event = Occurrence {
        reference: full.reference(),
        ..event
    };
    let observed = full.clone().with_event(event.clone()).unwrap();
    let approved = Selection::from(observed.clone().fragment(0..4).unwrap());
    let grant = Access::publish(&approved, Purpose::SaveNote).unwrap();
    let other_event = full.with_event(Occurrence { app: None, ..event }).unwrap();
    let id = Uuid::new_v4();
    for replacement in [
        observed.clone(),
        observed.fragment(12..16).unwrap(),
        other_event.fragment(0..4).unwrap(),
    ] {
        let inputs = Selection::from(replacement);
        // There is no second input field on a publication. Even equal
        // bytes at another offset never replace the approved selection.
        assert!(!grant.inputs().same_inputs(&inputs));
        assert!(grant.inputs().same_inputs(&approved));
        if inputs.single().unwrap().text() == Some("same") {
            continue;
        }
        let outputs = [Output::Note {
            id,
            text: inputs.single().unwrap().text().unwrap(),
        }];
        let changed = Publication {
            grant: grant.clone(),
            ..plan(&inputs, &outputs)
        };
        assert_eq!(
            live.publish_content(&changed, || false),
            Err(INVALID_ARGUMENT)
        );
    }
    live.read(|db, _| {
        assert!(db.current(id)?.is_none());
        assert_eq!(db.0.scalar(c"SELECT count(*) FROM executions", &[])?, 0);
        Ok(())
    })
    .unwrap();
    let outputs = [Output::Note { id, text: "same" }];
    let allowed = Publication {
        grant,
        ..plan(&approved, &outputs)
    };
    let receipt = live.publish_content(&allowed, || false).unwrap();
    assert_eq!(receipt.outputs(), [ContentRef::new(id, 1).unwrap()]);
    assert!(live.publish_content(&allowed, || false).unwrap().replayed());
    let restored = fixture.restore(&live);
    drop(live);
    for catalog in [restored, fixture.reopen()] {
        catalog
            .read(|db, _| {
                db.rebuild_search(fields)?;
                assert_eq!(db.search_content(&query("secret"), 1, 0)?.total, 0);
                assert_eq!(db.search_content(&query("same"), 1, 0)?.total, 1);
                assert!(db.input_details(receipt.outputs()[0])?.is_empty());
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM occurrences", &[])?, 0);
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM inputs", &[])?, 0);
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn only_proven_local_imports_can_reopen_a_failed_delivery() {
    let (fixture, live) = Fixture::create();
    let event = observation();
    live.ingest_content(
        &Ingest::new(
            Uuid::new_v4(),
            &event,
            Material::Text("test"),
            grant(Origin::Import, Intent::Confirm),
        ),
        || false,
    )
    .unwrap();
    let item = Payload::text(event.reference, Origin::Import, Retention::Library, "test")
        .select()
        .with_event(event)
        .unwrap();
    let intent = Uuid::new_v4();
    let input = Selection::from(item.clone());
    for index in 0..3 {
        // The last delivery also depended on a specific live receiver.
        assert!(
            live.prepare_materials(intent, index, 1, Delivery::Paste, &input, index == 2)
                .unwrap()
        );
        live.begin_insertion(intent, index, 1).unwrap();
        live.finish_delivery(intent, index, 1, Outcome::Failed)
            .unwrap();
    }
    // A pre-scope import cannot prove which source permissions applied.
    live.write(|db| {
        db.0.run(
            c"UPDATE deliveries SET operation='paste' WHERE position=1",
            &[],
        )
    })
    .unwrap();
    drop(live);
    let live = fixture.reopen();
    let pending = live.read(|db, _| db.pending_deliveries()).unwrap();
    assert_eq!(pending.len(), 3);
    assert!(pending.iter().all(|p| p.outcome == Outcome::Failed));
    assert!(!pending[0].requires_source);
    assert!(pending[1].requires_source && pending[2].requires_source);
    for index in [1, 2] {
        assert_eq!(
            live.prepare_delivery(intent, index, 2, Delivery::Paste, &item),
            Err(VOLUME_STALE)
        );
    }
    live.prepare_delivery(intent, 0, 2, Delivery::Paste, &item)
        .unwrap();
}

#[test]
fn unsent_paste_settles_after_rollback_or_a_lost_reservation_reply_without_reissuing() {
    let (fixture, live) = Fixture::create();
    let id = note(&live, "paste");
    let source = Payload::note(id, Origin::Authored, "paste", id).select();
    let intent = Uuid::new_v4();
    for index in 0..5 {
        live.prepare_delivery(intent, index, 1, Delivery::Paste, &source)
            .unwrap();
    }
    live.write(|db| {
        db.0.run(
            c"CREATE TEMP TRIGGER fail_insertion BEFORE INSERT ON delivery_steps
              WHEN NEW.step=1 BEGIN SELECT RAISE(ABORT,'stop'); END",
            &[],
        )
    })
    .unwrap();
    assert!(live.begin_insertion(intent, 0, 1).is_err());
    assert!(live.finish_unsent_paste(intent, 0, 1).is_err());
    live.read(|db, _| {
        assert_eq!(db.delivery_steps(intent, 0, 1)?, [None]);
        assert_eq!(db.unknown_deliveries()?, 5);
        Ok(())
    })
    .unwrap();
    live.write(|db| db.0.run(c"DROP TRIGGER fail_insertion", &[]))
        .unwrap();
    for index in 1..5 {
        live.begin_insertion(intent, index, 1).unwrap();
    }
    for index in 0..2 {
        // A second settlement models losing the settlement reply itself.
        for _ in 0..2 {
            live.finish_unsent_paste(intent, index, 1).unwrap();
        }
        assert_eq!(live.begin_insertion(intent, index, 1), Err(VOLUME_STALE));
        assert_eq!(
            live.finish_unsent_paste(intent, index, 2),
            Err(VOLUME_STALE)
        );
    }
    for (index, outcome) in [(2, Outcome::Sent), (3, Outcome::Unknown)] {
        live.finish_delivery(intent, index, 1, outcome).unwrap();
        assert_eq!(
            live.finish_unsent_paste(intent, index, 1),
            Err(VOLUME_STALE)
        );
    }
    drop(live);
    fixture
        .reopen()
        .read(|db, _| {
            for (index, outcome) in [
                Outcome::Failed,
                Outcome::Failed,
                Outcome::Sent,
                Outcome::Unknown,
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(
                    db.delivery_steps(intent, index as u32, 1)?,
                    [Some(Outcome::Confirmed), Some(outcome)]
                );
            }
            // The last attempt was interrupted after reserving insertion.
            // Only the clipboard is provable on reopening.
            assert_eq!(
                db.delivery_steps(intent, 4, 1)?,
                [Some(Outcome::Confirmed), None]
            );
            let pending = db.pending_deliveries()?;
            assert_eq!(pending.len(), 4);
            assert!(pending.iter().all(|p| p.clipboard_confirmed));
            assert_eq!(pending[3].outcome, Outcome::Unknown);
            assert_eq!(db.unknown_deliveries()?, 2);
            Ok(())
        })
        .unwrap();
}

#[test]
fn recovery_tracks_each_delivery_slot_without_converting_unknown_into_failure() {
    let (fixture, live) = Fixture::create();
    let id = note(&live, "a文字b");
    let source = Payload::note(id, Origin::Authored, "a文字b", id)
        .select()
        .fragment(1..7)
        .unwrap();
    let intent = Uuid::new_v4();
    for index in 0..3 {
        live.prepare_delivery(intent, index, 1, Delivery::Paste, &source)
            .unwrap();
    }
    live.finish_delivery(intent, 0, 1, Outcome::Sent).unwrap();
    live.finish_delivery(intent, 0, 1, Outcome::Sent).unwrap();
    assert_eq!(
        live.finish_delivery(intent, 0, 1, Outcome::Failed),
        Err(VOLUME_STALE)
    );
    live.finish_delivery(intent, 1, 1, Outcome::Failed).unwrap();
    drop(live);
    for _ in 0..2 {
        let live = fixture.reopen();
        live.read(|db, _| {
            let pending = db.pending_deliveries()?;
            assert_eq!(db.unknown_deliveries()?, 1);
            assert_eq!(pending.len(), 2);
            assert_eq!(
                (
                    pending[0].item_index,
                    pending[0].attempt,
                    pending[0].outcome
                ),
                (1, 1, Outcome::Failed)
            );
            assert_eq!(
                (
                    pending[1].item_index,
                    pending[1].materials[0].source,
                    pending[1].outcome
                ),
                (2, id, Outcome::Unknown)
            );
            assert_eq!(pending[1].materials[0].range, Some(1..7));
            Ok(())
        })
        .unwrap();
        assert_eq!(
            live.prepare_delivery(intent, 0, 2, Delivery::Paste, &source),
            Err(VOLUME_STALE)
        );
        assert_eq!(
            live.prepare_delivery(intent, 2, 2, Delivery::Paste, &source),
            Err(VOLUME_STALE)
        );
        assert_eq!(
            live.prepare_delivery(intent, 1, 2, Delivery::Copy, &source),
            Err(VOLUME_STALE)
        );
    }
    let live = fixture.reopen();
    live.prepare_delivery(intent, 1, 2, Delivery::Paste, &source)
        .unwrap();
    assert_eq!(
        live.finish_delivery(intent, 1, 1, Outcome::Failed),
        Err(VOLUME_STALE)
    );
    live.write(|db|db.0.run(c"CREATE TEMP TRIGGER fail_delivery BEFORE UPDATE ON deliveries BEGIN SELECT RAISE(ABORT,'stop'); END",&[])).unwrap();
    assert!(live.finish_delivery(intent, 1, 2, Outcome::Sent).is_err());
    live.write(|db| db.0.run(c"DROP TRIGGER fail_delivery", &[]))
        .unwrap();
    assert_eq!(
        live.prepare_delivery(intent, 1, 3, Delivery::Paste, &source),
        Err(VOLUME_STALE)
    );
    live.finish_delivery(intent, 1, 2, Outcome::Sent).unwrap();
    assert_eq!(live.acknowledge_delivery(intent, 2, 2), Err(VOLUME_STALE));
    live.acknowledge_delivery(intent, 2, 1).unwrap();
    assert!(
        live.read(|db, _| db.pending_deliveries())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        live.prepare_delivery(intent, 2, 2, Delivery::Paste, &source),
        Err(VOLUME_STALE)
    );
    live.prepare_delivery(intent, 3, 1, Delivery::Paste, &source)
        .unwrap();
    live.publish_record(false, |repo| repo.remove(&[key(id.id())]))
        .unwrap();
    live.acknowledge_delivery(intent, 3, 1).unwrap();
    assert_eq!(
        live.finish_delivery(intent, 3, 1, Outcome::Sent),
        Err(VOLUME_STALE)
    );
}

fn copy_file(live: &Live, path: &std::path::Path, time: f64) -> (ContentRef, Uuid) {
    let event = Uuid::new_v4();
    let file = freeze_file(path.into());
    let files = [file.clone(), file];
    let member = HistoryMember {
        material: Material::Files(&files),
        rich: None,
        markup: None,
    };
    let saved = live
        .save_history(
            event,
            time,
            HistoryInfo::default(),
            &[member],
            grant(Origin::Clipboard, Intent::Copy),
            || false,
        )
        .unwrap();
    (saved.receipt.outputs()[0], event)
}

#[test]
fn file_identity_survives_backup_and_identical_paths_in_different_observations() {
    let (fixture, live) = Fixture::create();
    let folder = fixture.0.join("folder");
    let path = folder.join("file.txt");
    fs::create_dir(&folder).unwrap();
    fs::write(&path, b"reviewed").unwrap();
    let (reference, first) = copy_file(&live, &path, 1.);
    fs::rename(&path, folder.join("saved")).unwrap();
    fs::write(&path, b"replacement").unwrap();
    let current = freeze_file(path.clone());
    let files = [current.clone(), current];
    let event = observation();
    let receipt = live
        .ingest_content(
            &Ingest::new(
                Uuid::new_v4(),
                &event,
                Material::Files(&files),
                grant(Origin::Clipboard, Intent::Copy),
            ),
            || false,
        )
        .unwrap();
    let second = receipt.event().unwrap();
    assert_eq!(receipt.outputs(), [reference]);
    let copy = fixture.restore(&live);
    drop(live);
    for live in [&copy, &fixture.reopen()] {
        let (mut old, mut latest) = live
            .read(|db, _| {
                db.rebuild_search(fields)?;
                assert!(db.file_refs(reference, None, None).is_err());
                let old = db.file_refs(reference, Some(first), Some(0))?;
                let latest = db.file_refs(reference, Some(second), Some(0))?;
                assert_eq!(old.len(), 2);
                assert_ne!(old[0].identity, latest[0].identity);
                let forged = Payload::files(
                    reference,
                    Origin::Clipboard,
                    Retention::Library,
                    latest.clone(),
                )
                .unwrap()
                .select()
                .with_event(db.member(reference, first, 0)?.unwrap())
                .unwrap();
                assert_eq!(db.validate_input(&forged), Err(VOLUME_STALE));
                db.validate_input(&forged.represent(Representation::FilePaths).unwrap())?;
                Ok((old[0].clone(), latest[0].clone()))
            })
            .unwrap();
        recheck_file(&mut old);
        recheck_file(&mut latest);
        assert_eq!(old.availability, Availability::Replaced);
        assert_eq!(latest.availability, Availability::Ready);
        assert!(matches!(open_reviewed(&old), Err(Availability::Replaced)));
        assert!(open_reviewed(&latest).is_ok());
    }
    let mut file = copy
        .read(|db, _| db.file_refs(reference, Some(second), Some(0)))
        .unwrap()
        .remove(0);
    let disconnected = fixture.0.join("detached");
    fs::rename(&folder, &disconnected).unwrap();
    recheck_file(&mut file);
    assert_eq!(file.availability, Availability::Offline);
    fs::rename(&disconnected, &folder).unwrap();
    recheck_file(&mut file);
    assert_eq!(file.availability, Availability::Ready);
    fs::rename(&path, folder.join("same-object")).unwrap();
    recheck_file(&mut file);
    assert_eq!(file.availability, Availability::Missing);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(folder.join("same-object"), &path).unwrap();
        recheck_file(&mut file);
        assert_eq!(file.availability, Availability::Replaced);
        assert!(open_reviewed(&file).is_err());
    }
}

#[test]
fn prompt_is_navigation_and_the_answer_is_ordinary_content() {
    let (_fixture, live) = Fixture::create();
    let conversation = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let body=json!({"id":key(conversation),"kind":"conversation","version":1,"title":"conversation",
       "text":"","searchTerms":[],
       "turns":[{"id":turn.to_string(),"prompt":"prompt","answer":"answer","model":"test","status":"complete"}]
    }).to_string().into_bytes();
    live.write(|db| {
        db.chat_transaction(|| {
            db.save_chat(&key(conversation), true, |_| {
                Ok(ChatWrite {
                    template: Uuid::new_v4(),
                    template_snapshot: vec![],
                    turns: vec![ChatTurn {
                        id: turn,
                        time: 1.,
                        definition: 1,
                        inputs: None,
                        context: vec![],
                        retry_of: None,
                        request: b"prompt".to_vec(),
                        status: "complete",
                        finished: true,
                        answer: "answer",
                    }],
                    fields: fields(&body)?,
                    body,
                    metadata: vec![],
                    references: vec![],
                    created: 1.,
                    used: 1.,
                    version: 1,
                })
            })
        })
    })
    .unwrap();
    live.read(|db, _| {
        assert!(db.current(conversation)?.is_none());
        let prompt = db.search_content(&query("prompt"), 10, 0)?;
        assert_eq!(prompt.hits[0].target, Target::Navigation { conversation });
        assert_eq!(prompt.hits[0].turn, Some(turn));
        assert!(prompt.hits[0].reference().is_none());
        let answer = db.search_content(&query("answer"), 10, 0)?;
        assert_eq!(answer.total, 1);
        let content = answer.hits[0].reference().unwrap();
        assert_eq!(db.conversation_for(content)?, Some(conversation));
        assert_eq!(
            db.read_revision(content)?.unwrap().text.as_deref(),
            Some("answer")
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn image_ingestion_registers_acquired_bytes_and_checks_the_exact_location() {
    use andthen_core::content::Asset;
    let (_fixture, live) = Fixture::create();
    let event = observation();
    let publication = Uuid::new_v4();
    let ingest = |bytes: &[u8]| {
        live.ingest_content(
            &Ingest::new(
                publication,
                &event,
                Material::Image(bytes),
                grant(Origin::Import, Intent::Confirm),
            ),
            || false,
        )
    };
    let rendered = b"reviewed render";
    assert_eq!(ingest(&[]), Err(INVALID_ARGUMENT));
    let acquired = ingest(rendered).unwrap();
    assert_eq!(acquired.outputs(), [event.reference]);
    let digest = live
        .read(|db, _| {
            Ok(db
                .read_revision(event.reference)?
                .unwrap()
                .rendered
                .unwrap())
        })
        .unwrap();
    assert_eq!(live.image(&digest).unwrap().unwrap(), rendered);
    // A known address cannot be used to refer to the image by itself.
    assert_eq!(ingest(digest.as_bytes()), Err(VOLUME_STALE));
    assert_eq!(ingest(rendered).unwrap().outputs(), [event.reference]);
    assert!(ingest(rendered).unwrap().replayed());
    assert_eq!(ingest(b"different bytes"), Err(VOLUME_STALE));
    let inputs = Selection::one(Payload::image(
        event.reference,
        Origin::Import,
        Retention::Library,
        Asset {
            digest,
            bytes: None,
            availability: Availability::Ready,
        },
    ));
    let id = Uuid::new_v4();
    let publish = |seal| {
        live.publish_content(
            &plan(&inputs, &[Output::Image { id, input: 0, seal }]),
            || false,
        )
    };
    assert_eq!(publish(Some(&[])), Err(INVALID_ARGUMENT));
    assert_eq!(publish(Some(b"extra")), Err(INVALID_ARGUMENT));
    let output = publish(None).unwrap().outputs()[0];
    live.read(|db, _| {
        assert!(db.read_revision(output)?.unwrap().markup.is_none());
        Ok(())
    })
    .unwrap();
}

#[test]
fn heterogeneous_outputs_are_atomic_and_an_image_can_be_the_next_input() {
    use crate::{documents::ImageRecord, media::Layers};
    use andthen_core::content::{Asset, Kind, Role};
    let (fixture, live) = Fixture::create();
    let source = note(&live, "source");
    let layers = Layers::new(b"reviewed render", b"private original").unwrap();
    let id = Uuid::new_v4();
    let body =
        json!({"title":"photo","text":"","version":1,"origin":Origin::Import,"kind":"capture",
        "imageID":layers.image(),"originalID":layers.original()})
        .to_string()
        .into_bytes();
    let record = ImageRecord {
        origin: Origin::Import,
        original: Some(layers.original().into()),
        publication: None,
        derivation: None,
        id: key(id),
        version: 1,
        kind: "capture".into(),
        created: 1.,
        used: 1.,
        pinned: None,
        fields: fields(&body).unwrap(),
        body,
        digest: layers.image().into(),
        references: vec![layers.image().into(), layers.original().into()],
        attachments: [None, Some(b"editable markup".to_vec()), None],
        events: vec![],
    };
    live.publish(|repo| layers.commit(repo, 1., &record, false, || Ok(vec![1])))
        .unwrap();
    let reference = ContentRef::new(id, 1).unwrap();
    let asset = |digest: &str| Asset {
        digest: digest.into(),
        availability: Availability::Ready,
        bytes: None,
    };
    let selected = Payload::editable_image(
        reference,
        Origin::Import,
        Retention::Library,
        asset(layers.image()),
        asset(layers.original()),
    )
    .select();
    let input = Selection::new(vec![
        Payload::note(source, Origin::Authored, "source", source).select(),
        selected.clone(),
        selected.clone().with_role(Role::Context),
    ])
    .unwrap();
    let text = Uuid::new_v4();
    let image = Uuid::new_v4();
    let projected = &b"projected seal"[..];
    let pair = |input, seal| {
        [
            Output::Text {
                id: text,
                text: "same",
            },
            Output::Image {
                id: image,
                input,
                seal,
            },
        ]
    };
    for outputs in [
        pair(usize::MAX, Some(projected)),
        pair(0, Some(projected)),
        pair(1, None),
    ] {
        assert_eq!(
            live.publish_content(&plan(&input, &outputs), || false),
            Err(INVALID_ARGUMENT)
        );
    }
    let original = Selection::new(vec![
        selected.represent(Representation::OriginalImage).unwrap(),
    ])
    .unwrap();
    assert_eq!(
        live.publish_content(&plan(&original, &pair(0, Some(projected))), || false),
        Err(VOLUME_STALE)
    );
    let forged = Selection::one(Payload::image(
        reference,
        Origin::Import,
        Retention::Library,
        asset(layers.original()),
    ));
    assert_eq!(
        live.publish_content(&plan(&forged, &pair(0, Some(projected))), || false),
        Err(VOLUME_STALE)
    );
    live.read(|db, _| {
        assert!(db.current(text)?.is_none());
        assert!(db.current(image)?.is_none());
        assert!(db.outputs(source)?.is_empty());
        assert!(db.outputs(reference)?.is_empty());
        Ok(())
    })
    .unwrap();
    let outputs = pair(1, Some(projected));
    let publication = plan(&input, &outputs);
    let receipt = live.publish_content(&publication, || false).unwrap();
    let [a, b] = receipt.outputs() else { panic!() };
    assert_eq!(a.id(), text);
    assert_eq!(b.id(), image);
    let mixed = Selection::new(vec![
        Payload::image(
            *b,
            Origin::Operation,
            Retention::Library,
            asset(layers.image()),
        )
        .select()
        .with_role(Role::Context),
        Payload::text(*a, Origin::Operation, Retention::Library, "same").select(),
    ])
    .unwrap();
    let result = live
        .publish_content(
            &plan(
                &mixed,
                &[Output::Text {
                    id: Uuid::new_v4(),
                    text: "continued",
                }],
            ),
            || false,
        )
        .unwrap()
        .outputs()[0];
    let restored = fixture.restore(&live);
    let replay = restored.publish_content(&publication, || true).unwrap();
    assert!(replay.replayed());
    assert_eq!(replay.outputs(), receipt.outputs());
    // Even equal image bytes at another position represent a different decision.
    for replacement in [
        pair(2, Some(projected)),
        pair(1, Some(b"modified")),
        pair(1, Some(&[])),
    ] {
        let changed = Publication {
            grant: publication.grant.clone(),
            outputs: &replacement,
            ..publication
        };
        assert_eq!(
            restored.publish_content(&changed, || false),
            Err(VOLUME_STALE)
        );
    }
    let empty = restored
        .publish_content(
            &plan(
                &input,
                &[Output::Image {
                    id: Uuid::new_v4(),
                    input: 1,
                    seal: Some(&[]),
                }],
            ),
            || false,
        )
        .unwrap()
        .outputs()[0];
    restored
        .read(|db, _| {
            let revision = db.read_revision(*b)?.unwrap();
            assert_eq!(revision.kind, Kind::Image);
            assert_eq!(revision.rendered.as_deref(), Some(layers.image()));
            assert!(revision.original.is_none());
            assert_eq!(revision.markup.as_deref(), Some(projected));
            assert!(db.read_revision(empty)?.unwrap().markup.is_none());
            let mut seen = false;
            db.browse(&[key(image)], true, |_, row| {
                assert_eq!(row.markup, Some(projected));
                seen = true;
                Ok(())
            })?;
            assert!(seen);
            assert_eq!(db.inputs(result)?, [*b, *a]);
            let details = db.input_details(result)?;
            assert_eq!(details[0].role, Role::Context);
            assert_eq!(details[1].position, 1);
            Ok(())
        })
        .unwrap();
    restored
        .publish_record(false, |repo| repo.remove(&[key(id)]))
        .unwrap();
    assert_eq!(
        restored.publish_content(&publication, || false),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        restored.image(layers.image()).unwrap().unwrap(),
        b"reviewed render"
    );
}

#[test]
fn movie_uses_the_frozen_file_object_and_the_original_version_after_relink() {
    use andthen_core::content::FileRef;
    let (_fixture, live) = Fixture::create();
    let id = Uuid::new_v4();
    let reference = ContentRef::new(id, 1).unwrap();
    let card = |version, file: u64| crate::documents::Recording {
        path: "/movies/one.mov",
        title: "video",
        version,
        stamp: json!({"object":{"volume":22,"high":0,"low":file},"length":1,"modified":[5,0]}),
    };
    live.write(|db| db.insert_recording(&key(id), 10., card(1, 1), None))
        .unwrap();
    live.write(|db| {
        let mut original = Vec::new();
        db.browse(&[key(id)], false, |_, row| {
            original = row.body.to_vec();
            Ok(())
        })?;
        db.relink_recording(&key(id), &original, card(2, 2), b"cover")
    })
    .unwrap();
    let movie = |reference, file| {
        Payload::video(
            reference,
            Origin::Recording,
            Retention::Library,
            FileRef {
                path: "/movies/one.mov".into(),
                identity: (22, file),
                revision: Some(andthen_core::content::FileRevision {
                    length: 1,
                    modified: (5, 0),
                }),
                availability: Availability::Ready,
            },
        )
        .select()
    };
    live.read(|db, _| {
        db.validate_input(&movie(reference, 1))?;
        assert_eq!(db.validate_input(&movie(reference, 2)), Err(VOLUME_STALE));
        db.validate_input(&movie(reference.next().unwrap(), 2))?;
        Ok(())
    })
    .unwrap();
    let input = Selection::from(movie(reference, 1));
    let outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"decoded frame",
        seal: None,
    }];
    let mut publication = Publication {
        frame_seconds: Some(-1.),
        ..plan(&input, &outputs)
    };
    assert_eq!(
        live.publish_content(&publication, || false),
        Err(INVALID_ARGUMENT)
    );
    publication.frame_seconds = Some(1.25);
    let frame = live
        .publish_content(&publication, || false)
        .unwrap()
        .outputs()[0];
    let receipt = live.resume_publication(publication.key, || false).unwrap();
    assert_eq!(receipt.outputs(), [frame]);
    assert_eq!(live.read(|db, _| db.frame_seconds(frame)), Ok(Some(1.25)));
    publication.frame_seconds = Some(2.5);
    assert_eq!(
        live.publish_content(&publication, || false),
        Err(VOLUME_STALE)
    );
}

#[test]
fn deleting_one_output_preserves_commit_fact_and_retires_only_unpublished_dependents() {
    let (fixture, live) = Fixture::create();
    let parent = note(&live, "parent");
    let input = Selection::one(Payload::note(parent, Origin::Authored, "parent", parent));
    let pair = ["A", "B"].map(|text| Output::Text {
        id: Uuid::new_v4(),
        text,
    });
    let request = plan(&input, &pair);
    let receipt = live.publish_content(&request, || false).unwrap();
    let a = receipt.outputs()[0];
    let b = receipt.outputs()[1];
    let selected = Selection::one(Payload::text(a, Origin::Operation, Retention::Library, "A"));
    let outputs = [Output::Text {
        id: Uuid::new_v4(),
        text: "child",
    }];
    let child = plan(&selected, &outputs);
    live.reserve_publication(&child).unwrap();
    assert_eq!(live.commit_fact(child.key), Ok(CommitFact::Uncommitted));
    assert_eq!(
        live.deletion_targets(&[a.id()]).unwrap().positions,
        [(request.key, 0)]
    );
    live.publish_record(false, |repo| repo.remove(&[key(a.id())]))
        .unwrap();
    drop(live);
    for _ in 0..2 {
        let live = fixture.reopen();
        assert_eq!(live.commit_fact(request.key), Ok(CommitFact::Committed));
        assert_eq!(live.receipt(request.key), Ok(None));
        assert_eq!(live.output_state(request.key, 0), Ok(OutputState::Deleted));
        assert_eq!(
            live.output_state(request.key, 1),
            Ok(OutputState::Available(b))
        );
        assert_eq!(live.publish_content(&request, || false), Err(VOLUME_STALE));
        assert_eq!(live.commit_fact(child.key), Ok(CommitFact::Retired));
        assert_eq!(live.reauthorize_publication(child.key), Err(VOLUME_STALE));
        assert_eq!(live.publish_content(&child, || false), Err(VOLUME_STALE));
        assert_eq!(live.abandon_publication(request.key), Err(VOLUME_STALE));
        live.abandon_publication(child.key).unwrap();
    }
    let live = fixture.reopen();
    let temp = Selection::one(Payload::text(
        ContentRef::new(Uuid::new_v4(), 1).unwrap(),
        Origin::Operation,
        Retention::Session,
        "child",
    ));
    let save = Publication {
        grant: Access::publish(&temp, Purpose::SaveSelected).unwrap(),
        ..plan(&temp, &outputs)
    };
    let saved = live.publish_content(&save, || false).unwrap();
    assert!(
        live.read(|db, _| db.inputs(saved.outputs()[0]))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn staged_batch_survives_revocation_without_reusing_the_authority_of_a_backup() {
    use crate::archive::Snapshot;
    let (fixture, live) = Fixture::create();
    let parent = note(&live, "source");
    let input = Selection::one(Payload::note(parent, Origin::Authored, "source", parent));
    let outputs = [
        Output::Rendered {
            input: None,
            id: Uuid::new_v4(),
            bytes: b"pixels",
            seal: Some(b"left"),
        },
        Output::Text {
            id: Uuid::new_v4(),
            text: "caption",
        },
        Output::Rendered {
            input: None,
            id: Uuid::new_v4(),
            bytes: b"another",
            seal: None,
        },
        Output::Rendered {
            input: None,
            id: Uuid::new_v4(),
            bytes: b"pixels",
            seal: Some(b"right"),
        },
    ];
    let plan = plan(&input, &outputs);
    live.reserve_publication(&plan).unwrap();
    assert_eq!(live.commit_fact(plan.key), Ok(CommitFact::Uncommitted));
    let backup = fixture.0.join("snapshot");
    live.backup(&backup, false).unwrap();
    let copy = fixture.0.join("copy");
    Snapshot::inspect(&backup.join("AndThen.sqlite"))
        .unwrap()
        .restore(&copy)
        .unwrap();
    let independent = Live::open(&copy, true, 4096).unwrap();
    assert!(independent.recover_publications().unwrap().is_empty());
    assert_eq!(independent.commit_fact(plan.key), Ok(CommitFact::Retired));
    assert_eq!(
        independent.reauthorize_publication(plan.key),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        independent.publish_content(&plan, || false),
        Err(VOLUME_STALE)
    );
    assert_eq!(independent.inherited_publications().unwrap(), [plan.key]);
    assert_eq!(
        live.discard_inherited_publication(plan.key),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        independent.inherited_material(plan.key, 1).unwrap(),
        SnapshotMaterial::Text("caption".into())
    );
    assert_eq!(
        independent.inherited_material(plan.key, 3).unwrap(),
        SnapshotMaterial::Rendered {
            bytes: b"pixels".to_vec(),
            seal: Some(b"right".to_vec())
        }
    );
    independent.backup(&copy.join("full"), true).unwrap();
    independent.discard_inherited_publication(plan.key).unwrap();
    assert!(independent.inherited_publications().unwrap().is_empty());
    assert_eq!(
        independent.inherited_material(plan.key, 1),
        Err(VOLUME_STALE)
    );
    assert_eq!(independent.commit_fact(plan.key), Ok(CommitFact::Retired));
    // Interrupt after a real media append, independent of how many times
    // the writer rechecks the grant before touching a volume.
    let first = fixture.0.join("Images-0001.sqlite");
    assert!(!first.exists());
    assert_eq!(
        live.resume_publication(plan.key, || first.is_file()),
        Err(CANCELLED)
    );
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT count(*) FROM locations", &[])),
        Ok(1)
    );
    live.revoke_writes().unwrap();
    drop(live);
    let live = fixture.reopen();
    assert_eq!(
        live.recover_publications().unwrap(),
        [(plan.key, VOLUME_STALE)]
    );
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT count(*) FROM locations", &[])),
        Ok(1)
    );
    assert_eq!(
        live.read(|db, _| db.search_content(&query("caption"), 10, 0))
            .unwrap()
            .total,
        0
    );
    live.reauthorize_publication(plan.key).unwrap();
    assert!(live.recover_publications().unwrap().is_empty());
    let receipt = live.receipt(plan.key).unwrap().unwrap();
    assert_eq!(receipt.outputs().len(), 4);
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT count(*) FROM locations", &[])),
        Ok(2)
    );
    for (i, mask) in [(0, b"left".as_slice()), (3, b"right".as_slice())] {
        let revision = live
            .read(|db, _| db.read_revision(receipt.outputs()[i]))
            .unwrap()
            .unwrap();
        assert_eq!(revision.markup.as_deref(), Some(mask));
        assert!(revision.original.is_none());
    }
    assert_eq!(live.publish_content(&plan, || true).unwrap(), receipt);
}

#[test]
fn grouped_history_preserves_repeated_positions_and_clears_only_matching_events() {
    let (fixture, live) = Fixture::create();
    let text = HistoryMember {
        material: Material::Text("A"),
        rich: None,
        markup: None,
    };
    let image = HistoryMember {
        material: Material::Image(b"photo"),
        rich: None,
        markup: Some(b"mask"),
    };
    let rich = HistoryMember {
        rich: Some(b"original-format"),
        ..text
    };
    let save = |stamp, source, members: &[_]| {
        live.save_history(
            Uuid::new_v4(),
            stamp,
            HistoryInfo {
                source: Some(source),
                ..Default::default()
            },
            members,
            grant(Origin::Clipboard, Intent::Observe),
            || false,
        )
        .unwrap()
    };
    let e1 = save(1., "Alpha", &[rich, image, text]);
    let e2 = save(2., "Beta", &[text]);
    let e3 = save(3., "Gamma", &[text, image, rich]);
    assert_eq!(e1.entry, e3.entry);
    assert_ne!(e2.entry, e1.entry);
    drop(live);
    let live = fixture.reopen();
    let snapshot = live
        .read(|db, _| {
            db.rebuild_search(fields)?;
            let first = e1.receipt.event().unwrap();
            let latest = e3.receipt.event().unwrap();
            assert_eq!(db.history_latest(e1.entry)?, Some(latest));
            assert_eq!(
                db.clipboard_page("alpha", "image", true, Default::default(), 5)?
                    .into_iter()
                    .map(|o| (o.entry, o.event))
                    .collect::<Vec<_>>(),
                [(e1.entry.into_bytes(), first.into_bytes())]
            );
            let items = db.history_event(first)?;
            assert_eq!(items.len(), 3);
            assert_eq!(
                db.rich_text(items[0], first, 0)?,
                Some(b"original-format".to_vec())
            );
            assert_eq!(db.rich_text(items[2], first, 2)?, None);
            assert_eq!(
                db.member(items[2], first, 2)?.unwrap().app.as_deref(),
                Some("Alpha")
            );
            assert_eq!(items[0], items[2]);
            assert!(db.member(items[2], first, 1)?.is_none());
            assert_eq!(db.rich_text(items[0], latest, 0)?, None);
            assert_eq!(
                db.rich_text(items[2], latest, 2)?,
                Some(b"original-format".to_vec())
            );
            assert_eq!(db.history_event(latest)?.len(), 3);
            assert_eq!(db.clipboard_count("", "all")?, 2);
            let all = db.clipboard_snapshot("", "image", false)?.0;
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].observations.len(), 2);
            let hit = db.search_content(
                &Query {
                    kind: Some(andthen_core::content::Kind::Image),
                    ..query("")
                },
                10,
                0,
            )?;
            assert_eq!(hit.total, 1);
            assert_eq!(hit.hits[0].member, Some(1));
            assert_eq!(hit.hits[0].event(), Some(latest));
            let snapshot = db.clipboard_snapshot("alpha", "image", false)?.0;
            assert_eq!(snapshot.len(), 1);
            assert_eq!(snapshot[0].observations.len(), 1);
            // Changing a matched event with the same record, event ID and
            // member count must invalidate the original confirmation.
            db.0.run(
                c"UPDATE events SET stamp=stamp+0.1 WHERE id=?",
                &[crate::sqlite::Value::Text(&key(first))],
            )?;
            let changed = db.clipboard_snapshot("alpha", "image", false)?.0;
            assert_ne!(snapshot, changed);
            db.0.run(
                c"UPDATE occurrences SET app='Alpha (changed)' WHERE id=? AND member=1",
                &[crate::sqlite::Value::Text(&key(first))],
            )?;
            let current = db.clipboard_snapshot("alpha", "image", false)?.0;
            assert_ne!(current, changed);
            Ok(current)
        })
        .unwrap();
    live.publish_record(false, |repo| {
        repo.clear_history(&snapshot, |db| {
            if db.clipboard_snapshot("alpha", "image", false)?.0 != snapshot {
                return Err(VOLUME_STALE);
            }
            Ok(())
        })
    })
    .unwrap();
    live.read(|db, _| {
        db.rebuild_search(fields)?;
        assert_eq!(db.clipboard_snapshot("", "all", true)?.0.len(), 2);
        assert_eq!(db.history_event(e3.receipt.event().unwrap())?.len(), 3);
        assert!(db.history_event(e1.receipt.event().unwrap())?.is_empty());
        Ok(())
    })
    .unwrap();
    live.publish_record(false, |repo| repo.remove(&[key(e3.entry)]))
        .unwrap();
    assert_eq!(
        live.read(|db, _| db.search_content(&query("A"), 5, 0))
            .unwrap()
            .total,
        1
    );
}

#[test]
fn check_point_in_a_restored_conversation_is_history_not_authority() {
    use crate::archive::Snapshot;
    let (fixture, live) = Fixture::create();
    let conversation = Uuid::new_v4();
    let turn = Uuid::new_v4();
    let write = |live: &Live, create: bool, answer: &str, finished: bool| {
        let body =
            json!({"id":key(conversation),"kind":"conversation","version":1,"title":"question",
            "text":"question","searchTerms":[]})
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
                        turns: vec![ChatTurn {
                            id: turn,
                            time: 1.,
                            definition: 1,
                            inputs: None,
                            context: vec![],
                            retry_of: None,
                            request: b"prompt".to_vec(),
                            status: if finished { "interrupted" } else { "receiving" },
                            finished,
                            answer,
                        }],
                    })
                })
            })
        })
    };
    write(&live, true, "", false).unwrap();
    write(&live, false, "", false).unwrap();
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT sequence FROM chat_turns", &[])),
        Ok(0)
    );
    write(&live, false, "甲", false).unwrap();
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT sequence FROM chat_turns", &[])),
        Ok(1)
    );
    let id = live
        .read(|db, _| db.finalization_key(turn))
        .unwrap()
        .unwrap();
    assert_ne!(id, turn);
    assert_eq!(live.commit_fact(turn), Ok(CommitFact::Committed));
    assert_eq!(live.commit_fact(id), Ok(CommitFact::Uncommitted));
    assert_eq!(write(&live, false, "", false), Err(VOLUME_STALE));
    let snapshot = fixture.0.join("snap");
    live.backup(&snapshot, false).unwrap();
    let target = fixture.0.join("duplicate");
    Snapshot::inspect(&snapshot.join("AndThen.sqlite"))
        .unwrap()
        .restore(&target)
        .unwrap();
    live.revoke_writes().unwrap();
    drop(live);
    for _ in 0..2 {
        let live = fixture.reopen();
        assert_eq!(
            live.read(|db, _| db.turn_recovery(turn)),
            Ok(TurnRecovery::AwaitingAuthorization)
        );
        assert_eq!(write(&live, false, "甲", true), Err(VOLUME_STALE));
        let copy = Live::open(&target, true, 4096).unwrap();
        assert_eq!(
            copy.read(|db, _| db.turn_recovery(turn)),
            Ok(TurnRecovery::Snapshot)
        );
        assert_eq!(copy.reauthorize_publication(id), Err(VOLUME_STALE));
        assert_eq!(write(&copy, false, "甲", true), Err(VOLUME_STALE));
        assert!(copy.read(|db, _| db.current(turn)).unwrap().is_none());
    }
    let live = fixture.reopen();
    live.reauthorize_publication(id).unwrap();
    assert_eq!(
        live.read(|db, _| db.turn_recovery(turn)),
        Ok(TurnRecovery::Resume)
    );
    write(&live, false, "甲", true).unwrap();
    assert_eq!(
        live.read(|db, _| db.turn_recovery(turn)),
        Ok(TurnRecovery::Finished)
    );
    assert_eq!(live.receipt(id).unwrap().unwrap().outputs().len(), 1);
    assert_eq!(write(&live, false, "甲乙", false), Err(VOLUME_STALE));
    live.publish_record(false, |repo| repo.remove(&[key(conversation)]))
        .unwrap();
    assert_eq!(
        live.read(|db, _| db.turn_recovery(turn)),
        Ok(TurnRecovery::Deleted)
    );
    assert_eq!(live.commit_fact(id), Ok(CommitFact::Committed));
    assert!(live.receipt(id).unwrap().is_none());
}

#[test]
fn a_failed_revocation_stops_automatic_writes_even_across_reopen() {
    let (fixture, live) = Fixture::create();
    let parent = note(&live, "source");
    let input = Selection::one(Payload::note(parent, Origin::Authored, "source", parent));
    let outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"only pixels",
        seal: None,
    }];
    let plan = plan(&input, &outputs);
    live.reauthorize_publication(plan.key).unwrap();
    live.reserve_publication(&plan).unwrap();
    live.write(|catalog| {
        catalog.0.run(
            c"CREATE TEMP TRIGGER deny_revocation BEFORE UPDATE ON properties
        WHEN NEW.name='revoking' BEGIN SELECT RAISE(ABORT,'denied'); END",
            &[],
        )
    })
    .unwrap();
    assert!(live.revoke_writes().is_err());
    drop(live);
    let live = fixture.reopen();
    assert_eq!(
        live.recover_publications().unwrap(),
        [(plan.key, VOLUME_STALE)]
    );
    let copy = fixture.0.join("raw-duplicate");
    std::fs::create_dir(&copy).unwrap();
    std::fs::copy(
        fixture.0.join("AndThen.sqlite"),
        copy.join("AndThen.sqlite"),
    )
    .unwrap();
    let duplicate = Live::open(&copy, true, 4096).unwrap();
    assert_eq!(
        duplicate.reauthorize_publication(plan.key),
        Err(VOLUME_STALE)
    );
    live.reauthorize_publication(plan.key).unwrap();
    assert_eq!(
        live.read(|db, _| db.0.scalar(c"SELECT count(*) FROM locations", &[])),
        Ok(0)
    );
    assert!(
        live.read(|db, _| db.read_revision(parent))
            .unwrap()
            .is_some()
    );

    assert!(live.recover_publications().unwrap().is_empty());
    assert_eq!(live.commit_fact(plan.key), Ok(CommitFact::Committed));
}

#[test]
fn lost_proof_requires_an_individual_grant_and_a_complete_manifest() {
    let (fixture, live) = Fixture::create();
    let parent = note(&live, "source");
    let input = Selection::one(Payload::note(parent, Origin::Authored, "source", parent));
    let outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"one",
        seal: None,
    }];
    let first = plan(&input, &outputs);
    let outputs = [Output::Rendered {
        input: None,
        id: Uuid::new_v4(),
        bytes: b"two",
        seal: None,
    }];
    let other = plan(&input, &outputs);
    let blocked = plan(&input, &outputs);
    assert_eq!(
        live.authorize_batch(&blocked, false, || false),
        Err(CANCELLED)
    );
    assert_eq!(live.publish_content(&blocked, || true), Err(CANCELLED));
    live.authorize_batch(&first, false, || true).unwrap();
    live.authorize_batch(&other, false, || true).unwrap();
    drop(live);
    let record = fixture.0.join(".andthen-write-authority");
    fs::write(&record, b"unknown").unwrap();
    let live = fixture.reopen();
    assert_eq!(live.recover_publications().unwrap().len(), 2);
    assert_eq!(live.authorize_batch(&first, true, || false), Err(CANCELLED));
    live.authorize_batch(&first, true, || true).unwrap();
    assert_eq!(fs::read(record).unwrap(), b"unknown");
    drop(live);
    let live = fixture.reopen();
    assert_eq!(
        live.recover_publications().unwrap(),
        [(other.key, VOLUME_STALE)]
    );
    assert_eq!(live.commit_fact(first.key), Ok(CommitFact::Committed));
    live.write(|db| db.0.run(c"DELETE FROM staged_outputs", &[]))
        .unwrap();
    assert_eq!(live.reauthorize_publication(other.key), Err(VOLUME_STALE));
    assert_eq!(live.commit_fact(other.key), Ok(CommitFact::Uncommitted));
}

#[test]
fn history_ocr_matches_only_the_displayed_member_and_survives_reopen() {
    let (fixture, live) = Fixture::create();
    let save = |stamp, markup| {
        live.save_history(
            Uuid::new_v4(),
            stamp,
            HistoryInfo {
                source: Some(if stamp == 1. { "keep" } else { "erase" }),
                ..Default::default()
            },
            &[HistoryMember {
                material: Material::Image(b"same"),
                markup: Some(markup),
                rich: None,
            }],
            grant(Origin::Clipboard, Intent::Observe),
            || false,
        )
        .unwrap()
    };
    let first = save(1., b"left");
    let hidden = save(2., b"right");
    let current = save(3., b"left");
    let repeated = save(4., b"left");
    let member = current.receipt.outputs()[0];
    let kept = first.receipt.outputs()[0];
    assert_ne!(kept, member);
    assert_eq!(repeated.receipt.outputs()[0], member);
    let owner = current.entry;
    let id = key(owner);
    live.publish_record(false, |repo| {
        let body = repo.body(&id)?.unwrap();
        let mut doc = parse(&body)?;
        doc["ocr"] = json!("前甲乙　后");
        repo.write_recognition(&id, &body, Some(b"left"), doc.to_string().as_bytes())
    })
    .unwrap();
    drop(live);
    let live = fixture.reopen();
    live.read(|db, _| {
        db.rebuild_search(fields)?;
        for other in [first, hidden] {
            assert!(
                db.read_revision(other.receipt.outputs()[0])?
                    .unwrap()
                    .ocr
                    .is_none()
            );
        }
        assert_eq!(
            db.read_revision(member)?.unwrap().ocr.as_deref(),
            Some("前甲乙　后")
        );
        let page = db.group_hits(
            &query("甲乙"),
            Chapter {
                category: "clipboard",
                recent: true,
                images: false,
            },
            owner,
            0,
            20,
            || Ok(()),
        )?;
        assert_eq!(page.hits.len(), 2);
        for (hit, copy) in page.hits.iter().zip([repeated, current]) {
            assert_eq!(hit.field.as_deref(), Some("ocr"));
            assert_eq!(hit.reference(), Some(member));
            assert_eq!(hit.member, Some(0));
            assert_eq!(hit.event(), copy.receipt.event());
            assert_eq!(hit.range, Some(3..9));
        }
        Ok(())
    })
    .unwrap();
    let snapshot = live
        .read(|db, _| db.clipboard_snapshot("erase", "image", false))
        .unwrap()
        .0;
    assert_eq!(snapshot[0].observations.len(), 3);
    live.publish_record(false, |repo| repo.clear_history(&snapshot, |_| Ok(())))
        .unwrap();
    live.read(|db, _| {
        assert!(db.read_revision(kept)?.unwrap().ocr.is_none());
        assert_eq!(db.search_content(&query("甲乙"), 10, 0)?.total, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn clearing_an_image_event_restores_only_a_surviving_seal_and_never_recycles_references() {
    let (_fixture, live) = Fixture::create();
    let save = |app, stamp, markup| {
        let info = HistoryInfo {
            source: Some(app),
            ..Default::default()
        };
        live.save_history(
            Uuid::new_v4(),
            stamp,
            info,
            &[HistoryMember {
                material: Material::Image(b"same"),
                markup,
                rich: None,
            }],
            grant(Origin::Clipboard, Intent::Observe),
            || false,
        )
        .unwrap()
    };
    let first = save("Left", 1., Some(b"left"));
    let third = save("Bare", 3., None);
    let second = save("Right", 2., Some(b"right"));
    assert_eq!((first.entry, third.entry), (second.entry, second.entry));
    let bare = third.receipt.outputs()[0];
    let right = second.receipt.outputs()[0];
    live.read(|db, _| {
        assert!(db.current(first.entry)?.is_none());
        assert_eq!(
            db.history_event(db.history_latest(first.entry)?.unwrap())?,
            [bare]
        );
        assert!(db.read_revision(bare)?.unwrap().markup.is_none());
        assert_eq!(
            db.search_content(&query("right"), 10, 0)?.hits[0].reference(),
            Some(right)
        );
        assert_eq!(
            db.search_content(&query(""), 10, 0)?.hits[0].reference(),
            Some(bare)
        );
        Ok(())
    })
    .unwrap();
    let clear = live
        .read(|db, _| db.clipboard_snapshot("bare", "image", false))
        .unwrap()
        .0;
    live.publish_record(false, |repo| repo.clear_history(&clear, |_| Ok(())))
        .unwrap();
    live.read(|db, _| {
        assert!(db.current(first.entry)?.is_none());
        assert_eq!(
            db.history_event(db.history_latest(first.entry)?.unwrap())?,
            [right]
        );
        assert!(db.read_revision(bare)?.is_none());
        assert_eq!(
            db.read_revision(right)?.unwrap().markup,
            Some(b"right".to_vec())
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        live.output_state(third.receipt.key(), 0),
        Ok(OutputState::Deleted)
    );
    let next = save("New", 4., None);
    assert_ne!(next.receipt.outputs()[0], bare);
}
