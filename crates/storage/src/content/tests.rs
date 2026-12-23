use super::*;
use crate::{CANCELLED, archive::Snapshot, live::Live};
use andthen_core::{
    content::{
        Revision as Material,
        access::{Access, Purpose},
    },
    search::fields,
};
use std::{cell::Cell, ffi::CString, fs, path::PathBuf, sync::Arc};

struct Fixture(PathBuf);
impl Fixture {
    fn create() -> (Self, Arc<Live>) {
        let path = std::env::temp_dir().join(format!("AndThen-publication-{}", Uuid::new_v4()));
        let live = Live::open(&path, false, 4096).unwrap();
        (Self(path), live)
    }
    fn reopen(&self) -> Arc<Live> {
        Live::open(&self.0, true, 4096).unwrap()
    }
    fn restore(&self, live: &Live) -> Arc<Live> {
        let backup = self.0.join("backup");
        let restored = self.0.join("restored");
        live.backup(&backup, true).unwrap();
        Snapshot::inspect(&backup.join("AndThen.sqlite"))
            .unwrap()
            .restore(&restored)
            .unwrap();
        Live::open(&restored, true, 4096).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}

fn note(live: &Live, text: &str) -> ContentRef {
    let id = Uuid::new_v4();
    live.write(|db| db.create_note(&key(id), 1., text)).unwrap();
    ContentRef::new(id, 1).unwrap()
}

fn plan<'a>(source: &'a Selection, outputs: &'a [Output<'a>]) -> Publication<'a> {
    Publication {
        key: Uuid::new_v4(),
        execution: Uuid::new_v4(),
        operation: "script.transform",
        definition: 1,
        frame_seconds: None,
        grant: Access::publish(source, Purpose::Derived).unwrap(),
        outputs,
        time: 10.,
    }
}
fn query(text: &str) -> Query<'_> {
    Query {
        text,
        ..Default::default()
    }
}

#[test]
fn publication_rolls_back_every_step_and_replays_after_backup() {
    for table in [
        "executions",
        "inputs",
        "records",
        "ranking",
        "revisions",
        "content",
        "searchable",
        "outputs",
    ] {
        for when in ["BEFORE", "AFTER"] {
            let (fixture, live) = Fixture::create();
            let source = note(&live, "a精选b");
            let selected = Material::note(source, Origin::Authored, "a精选b", source).select();
            let selection = Selection::new(vec![
                selected.clone().fragment(1..7).unwrap(),
                selected.with_role(Role::Context),
            ])
            .unwrap();
            let text = Uuid::new_v4();
            let duplicate_id = Uuid::new_v4();
            let outputs = [
                Output::Text {
                    id: text,
                    text: "Ａ Straße\0!",
                },
                Output::Text {
                    id: duplicate_id,
                    text: "Ａ Straße\0!",
                },
            ];
            let plan = plan(&selection, &outputs);
            let trigger=CString::new(format!("CREATE TEMP TRIGGER fail {when} INSERT ON {table} BEGIN SELECT RAISE(ABORT,'stop'); END")).unwrap();
            live.write(|db| db.0.run(&trigger, &[])).unwrap();
            assert!(
                live.publish_content(&plan, || false).is_err(),
                "{when} {table}"
            );
            drop(live);
            for _ in 0..2 {
                fixture
                    .reopen()
                    .read(|db, _| {
                        assert_eq!(db.current(text)?, None);
                        assert_eq!(db.current(duplicate_id)?, None);
                        assert!(db.outputs(source)?.is_empty());
                        assert_eq!(db.0.scalar(c"SELECT count(*) FROM executions", &[])?, 0);
                        assert_eq!(db.search_content(&query("STRASSE"), 5, 0)?.total, 0);
                        Ok(())
                    })
                    .unwrap();
            }
            let live = fixture.reopen();
            let receipt = live.publish_content(&plan, || false).unwrap();
            assert!(!receipt.replayed);
            let [a, b] = receipt.outputs[..] else {
                panic!()
            };
            drop(live);
            let live = fixture.reopen();
            let copy = fixture.restore(&live);
            for library in [&live, &copy] {
                let replay = library.publish_content(&plan, || true).unwrap();
                assert!(replay.replayed);
                assert_eq!(replay.outputs, receipt.outputs);
                assert_eq!(library.revision(), 0);
                let mut altered = Publication {
                    definition: 2,
                    grant: plan.grant.clone(),
                    ..plan
                };
                assert_eq!(
                    library.publish_content(&altered, || false),
                    Err(VOLUME_STALE)
                );
                altered.definition = 1;
                let replacement = [Output::Text {
                    id: text,
                    text: "wrong",
                }];
                altered.outputs = &replacement;
                assert_eq!(
                    library.publish_content(&altered, || false),
                    Err(VOLUME_STALE)
                );
                library
                    .read(|db, _| {
                        assert_eq!(db.inputs(b)?, vec![source, source]);
                        let inputs = db.input_details(a)?;
                        assert_eq!(inputs[0].range, Some(1..7));
                        assert_eq!(inputs[1].role, Role::Context);
                        assert_eq!(db.outputs(source)?, vec![a, b, a, b]);
                        let search = Query {
                            operation: Some(plan.operation),
                            origin: Some(Origin::Operation),
                            kind: Some(Kind::Text),
                            ..query("STRASSE\0")
                        };
                        let page = db.search_content(&search, 1, 1)?;
                        assert_eq!(page.total, 2);
                        assert_eq!(page.hits[0].reference().unwrap(), a);
                        assert_eq!(page.hits[0].range, None);
                        db.rebuild_search(fields)?;
                        assert_eq!(db.search_content(&search, 1, 1)?, page);
                        Ok(())
                    })
                    .unwrap();
            }
        }
    }
}

#[test]
fn interrupted_batch_rolls_back_written_positions_before_retry() {
    let (_fixture, live) = Fixture::create();
    let source = note(&live, "seed");
    let selection = Selection::one(Material::note(source, Origin::Authored, "seed", source));
    let outputs = ["first", "second", "third"].map(|text| Output::Text {
        id: Uuid::new_v4(),
        text,
    });
    let request = plan(&selection, &outputs);
    let checks = Cell::new(0);
    assert_eq!(
        live.publish_content(&request, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        }),
        Err(CANCELLED)
    );
    live.read(|db, _| {
        assert_eq!(db.search_content(&query("first"), 1, 0)?.total, 0);
        assert!(db.outputs(source)?.is_empty());
        assert_eq!(db.0.scalar(c"SELECT count(*) FROM executions", &[])?, 0);
        Ok(())
    })
    .unwrap();
    let receipt = live.publish_content(&request, || false).unwrap();
    assert!(!receipt.replayed());
    assert_eq!(receipt.outputs().len(), 3);
}

#[test]
fn cancellation_and_privacy_have_no_partial_effects() {
    let (_fixture, live) = Fixture::create();
    let source = note(&live, "source");
    let outputs = [Output::Text {
        id: Uuid::new_v4(),
        text: "saved",
    }];
    let real = Selection::one(Material::note(source, Origin::Authored, "source", source));
    let attempts = Cell::new(false);
    assert_eq!(
        live.publish_content(&plan(&real, &outputs), || attempts.replace(true)),
        Err(CANCELLED)
    );
    let forged = Selection::one(Material::note(
        source,
        Origin::Authored,
        "different",
        source,
    ));
    assert_eq!(
        live.publish_content(&plan(&forged, &outputs), || false),
        Err(VOLUME_STALE)
    );
    let tmp = Selection::one(Material::text(
        source,
        Origin::Selection,
        Retention::Session,
        "saved",
    ));
    let note_outputs = [Output::Note {
        id: Uuid::new_v4(),
        text: "saved",
    }];
    let mut private = plan(&tmp, &note_outputs);
    assert_eq!(
        live.publish_content(&private, || false),
        Err(INVALID_ARGUMENT)
    );
    private.operation = "builtin.saveNote";
    assert_eq!(
        live.publish_content(&private, || false),
        Err(INVALID_ARGUMENT)
    );
    private.operation = "any.native";
    private.grant = Access::publish(&tmp, Purpose::SaveNote).unwrap();
    let receipt = live.publish_content(&private, || false).unwrap();
    live.read(|db, _| {
        assert_eq!(db.0.scalar(c"SELECT count(*) FROM executions", &[])?, 1);
        assert!(db.inputs(receipt.outputs[0])?.is_empty());
        assert_eq!(db.search_content(&query("private"), 5, 0)?.total, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn event_filters_bind_the_same_observation_and_deletion_forgets_source() {
    let (_fixture, live) = Fixture::create();
    let save = |stamp: f64, app: &str, url: &str, rich: &[u8]| {
        let event = Uuid::new_v4();
        let member = HistoryMember {
            material: super::Material::Text("copy"),
            rich: Some(rich),
            markup: None,
        };
        let info = HistoryInfo {
            source: Some(app),
            url: Some(url),
            ..Default::default()
        };
        let receipt = live
            .save_history(
                event,
                stamp,
                info,
                &[member],
                contracts::grant(
                    Origin::Clipboard,
                    andthen_core::content::access::Intent::Observe,
                ),
                || false,
            )
            .unwrap();
        (receipt.receipt.outputs()[0], event)
    };
    let (source, first) = save(1., "First", "one", b"rich-one");
    let (again, last) = save(2., "Last", "two", b"rich-two");
    assert_eq!(source, again);
    let item = live
        .read(|db, _| {
            let mut q = Query {
                app: Some("First"),
                url: Some("two"),
                ..query("copy")
            };
            assert_eq!(db.search_content(&q, 5, 0)?.total, 0);
            q.url = Some("one");
            let event = db.search_content(&q, 5, 0)?.hits[0].event().unwrap();
            assert_eq!(event, first);
            assert_eq!(
                db.search_content(&query("two"), 5, 0)?.hits[0].event(),
                Some(last)
            );
            q.from = Some(1.1);
            assert_eq!(db.search_content(&q, 5, 0)?.total, 0);
            let data = db.rich_text(source, event, 0)?.unwrap();
            assert_eq!(data, b"rich-one");
            Ok(Material::rich_text(
                db.member(source, event, 0)?.unwrap(),
                Origin::Clipboard,
                Retention::Library,
                "copy",
                data.into(),
            )
            .unwrap())
        })
        .unwrap();
    let selection = Selection::one(item);
    let outputs = [Output::Text {
        id: Uuid::new_v4(),
        text: "retained",
    }];
    let publication = plan(&selection, &outputs);
    let result = live
        .publish_content(&publication, || false)
        .unwrap()
        .outputs[0];
    let owner = live
        .read(|db, _| db.clipboard_owner(&key(first)))
        .unwrap()
        .unwrap();
    assert_ne!(owner, source.id().into_bytes());
    live.publish_record(false, |repo| repo.remove(&[key(Uuid::from_bytes(owner))]))
        .unwrap();
    live.read(|db, _| {
        assert_eq!(db.current(source.id())?, None);
        assert!(db.inputs(result)?.is_empty());
        assert_eq!(
            db.read_revision(result)?.unwrap().text.as_deref(),
            Some("retained")
        );
        assert_eq!(db.search_content(&query("First"), 1, 0)?.total, 0);
        for table in ["events", "occurrences", "formats", "inputs"] {
            let sql = CString::new(format!("SELECT count(*) FROM {table}")).unwrap();
            assert_eq!(db.0.scalar(&sql, &[])?, 0);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        live.publish_content(&publication, || false),
        Err(VOLUME_STALE)
    );
}

#[test]
fn historical_deletion_binds_head_and_metadata_and_keeps_descendants() {
    let (fixture, live) = Fixture::create();
    let first = note(&live, "private");
    let id = key(first.id());
    assert!(live.review_revision(first).is_err());
    let source = Selection::one(Material::note(first, Origin::Authored, "private", first));
    let outputs = [Output::Text {
        id: Uuid::new_v4(),
        text: "branch",
    }];
    let publication = plan(&source, &outputs);
    let branch = live
        .publish_content(&publication, || false)
        .unwrap()
        .outputs[0];
    let wrong_time = Publication {
        time: publication.time + 1.,
        grant: publication.grant.clone(),
        ..publication
    };
    assert_eq!(
        live.publish_content(&wrong_time, || false),
        Err(VOLUME_STALE)
    );
    let changed = Selection::one(Material::note(first, Origin::Authored, "impostor", first));
    let wrong_text = Publication {
        grant: Access::publish(&changed, Purpose::Derived).unwrap(),
        ..publication
    };
    assert_eq!(
        live.publish_content(&wrong_text, || false),
        Err(VOLUME_STALE)
    );
    live.write(|db| db.replace_note(&id, &db.note_body(&id)?.unwrap(), "revised"))
        .unwrap();
    let next = first.next().unwrap();
    let old_review = live.review_revision(first).unwrap();
    live.write(|db| {
        assert_eq!(db.revisions(first.id())?, vec![next, first]);
        assert_eq!(db.inputs(branch)?, vec![first]);
        assert_eq!(
            db.read_revision(first)?.unwrap().text.as_deref(),
            Some("private")
        );
        assert_eq!(
            db.read_revision(next)?.unwrap().text.as_deref(),
            Some("revised")
        );
        db.toggle_pinned(&id, 1.)?;
        db.toggle_pinned(&id, 2.)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(live.remove_revision(&old_review), Err(VOLUME_STALE));
    let review = live.review_revision(first).unwrap();
    let restored = fixture.restore(&live);
    assert_eq!(restored.remove_revision(&review), Err(VOLUME_STALE));
    live.remove_revision(&review).unwrap();
    assert_eq!(live.remove_revision(&review), Err(VOLUME_STALE));
    assert_eq!(
        live.publish_content(&publication, || false),
        Err(VOLUME_STALE)
    );
    live.read(|db, _| {
        assert_eq!(db.current(first.id())?, Some(next));
        assert!(db.read_revision(first)?.is_none());
        assert_eq!(db.inputs(branch)?, vec![]);
        assert_eq!(db.search_content(&query("private"), 5, 0)?.total, 0);
        assert_eq!(db.search_content(&query("branch"), 5, 0)?.total, 1);
        Ok(())
    })
    .unwrap();
}

#[test]
fn retained_images_protect_the_original_until_their_last_claim_is_released() {
    use crate::{documents::ImageRecord, media::Layers};
    let (fixture, live) = Fixture::create();
    let id = Uuid::new_v4();
    let save = |version: i64, pixels: &[u8], markup: u8| {
        let layers = Layers::new(pixels, b"shared").unwrap();
        let body=json!({"title":"photo","source":"My Camera","text":"","version":version,"origin":Origin::Import,"kind":"capture",
            "imageID":layers.image(),"originalID":layers.original()}).to_string().into_bytes();
        let record = ImageRecord {
            origin: Origin::Import,
            original: Some(layers.original().into()),
            publication: None,
            derivation: None,
            id: key(id),
            version,
            kind: "capture".into(),
            created: 1.,
            used: 1.,
            pinned: None,
            fields: fields(&body).unwrap(),
            body,
            digest: layers.image().into(),
            references: vec![layers.image().into(), layers.original().into()],
            attachments: [None, Some(vec![markup]), None],
            events: vec![],
        };
        live.publish(|repo| layers.commit(repo, 1., &record, false, || Ok(vec![markup])))
            .unwrap();
        (layers.image().to_string(), layers.original().to_string())
    };
    let (old, shared) = save(1, b"first", 1);
    let acquisition = Query {
        app: Some("Camera"),
        ..query("photo")
    };
    let event = live
        .read(|db, _| {
            Ok(db.search_content(&acquisition, 1, 0)?.hits[0]
                .event()
                .unwrap())
        })
        .unwrap();
    let (new, _) = save(2, b"second", 2);
    let first = ContentRef::new(id, 1).unwrap();
    let restored = fixture.restore(&live);
    for library in [&live, &restored] {
        library
            .read(|db, _| {
                let revised = db.search_content(&acquisition, 1, 0)?;
                assert_eq!(revised.hits[0].reference().unwrap(), first.next().unwrap());
                assert_eq!(revised.hits[0].event(), Some(event));
                assert!(db.member(first, event, 0)?.is_some());
                let row = db.read_revision(first)?.unwrap();
                assert_eq!(row.rendered.as_ref(), Some(&old));
                assert_eq!(row.original.as_ref(), Some(&shared));
                assert_eq!(row.markup, Some(vec![1]));
                assert_eq!(
                    db.search_content(
                        &Query {
                            origin: Some(Origin::Import),
                            kind: Some(Kind::Image),
                            ..query("photo")
                        },
                        1,
                        0
                    )?
                    .total,
                    1
                );
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM image_refs", &[])?, 4);
                assert_eq!(
                    db.0.scalar(c"SELECT count(*) FROM pending_deletion", &[])?,
                    0
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(library.image(&old).unwrap(), Some(b"first".to_vec()));
        library
            .remove_revision(&library.review_revision(first).unwrap())
            .unwrap();
        library
            .read(|db, _| {
                assert!(db.member(first, event, 0)?.is_none());
                assert!(db.member(first.next().unwrap(), event, 0)?.is_some());
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM image_refs", &[])?, 2);
                assert_eq!(
                    db.0.scalar(
                        c"SELECT count(*) FROM pending_deletion WHERE digest=?",
                        &[Text(&old)]
                    )?,
                    1
                );
                assert_eq!(
                    db.0.scalar(
                        c"SELECT count(*) FROM pending_deletion WHERE digest IN (?,?)",
                        &[Text(&shared), Text(&new)]
                    )?,
                    0
                );
                Ok(())
            })
            .unwrap();
        library.publish(|repo| repo.remove(&[key(id)])).unwrap();
        library
            .read(|db, _| {
                assert_eq!(db.search_content(&acquisition, 1, 0)?.total, 0);
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM occurrences", &[])?, 0);
                assert_eq!(db.0.scalar(c"SELECT count(*) FROM image_refs", &[])?, 0);
                assert_eq!(
                    db.0.scalar(c"SELECT count(*) FROM pending_deletion", &[])?,
                    3
                );
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn abandoning_a_specific_pending_write_leaves_other_intents_recoverable() {
    let (fixture, live) = Fixture::create();
    let id = key(Uuid::new_v4());
    let other = key(Uuid::new_v4());
    live.publish(|repo| {
        for name in [&id, &other] {
            repo.stage_layers(name, b"approved", &[("digest", b"pending")], None)?
        }
        Ok::<(), i32>(())
    })
    .unwrap();
    assert_eq!(live.abandon_image(&id, b"stale"), Err(VOLUME_STALE));
    live.abandon_image(&id, b"approved").unwrap();
    drop(live);
    let live = fixture.reopen();
    live.read(|db, _| {
        assert!(db.image_intent(&id)?.is_none());
        assert_eq!(db.image_intent(&other)?, Some(b"approved".to_vec()));
        assert_eq!(db.0.scalar(c"SELECT count(*) FROM pending_layers", &[])?, 1);
        Ok(())
    })
    .unwrap();
    live.abandon_image(&other, b"approved").unwrap();
    fixture.restore(&live);
}

#[test]
fn normalized_matches_keep_counts_and_raw_byte_ranges_across_group_pages() {
    let (_fixture, live) = Fixture::create();
    let mut text = String::from("标题\n");
    let mut ranges = Vec::new();
    for word in ["Needle", "needle", "ＮＥＥＤＬＥ"]
        .into_iter()
        .cycle()
        .take(21)
    {
        let start = text.len();
        text.push_str(word);
        ranges.push(Some(start..text.len()));
        text.push(' ');
    }
    let accent = text.len();
    text.push_str("e\u{301} Ｅ\u{301} ßs");
    let id = note(&live, &text);
    let chapter = Chapter {
        category: "note",
        recent: false,
        images: false,
    };
    live.read(|db, _| {
        for needle in ["needle", "NeEdLe", "ＮＥＥＤＬＥ"] {
            let query = query(needle);
            let counts = db.chapter_counts(&query, chapter, || Ok(()))?;
            assert_eq!((counts.records, counts.hits), (1, ranges.len()));
            let first = db.chapter_page(&query, chapter, Boundary::First, 1, || Ok(()))?;
            assert_eq!(first[0].first.as_ref().unwrap().range, ranges[0]);
            for offset in [0, 20, 0] {
                let page = db.group_hits(&query, chapter, id.id(), offset, 20, || Ok(()))?;
                assert_eq!(page.more, offset == 0);
                assert_eq!(page.hits.len(), (ranges.len() - offset).min(20));
                for (i, hit) in page.hits.iter().enumerate() {
                    assert_eq!(hit.reference(), Some(id));
                    assert_eq!(hit.field.as_deref(), Some("text"));
                    assert_eq!(hit.range, ranges[offset + i]);
                }
            }
        }
        let accents = db.group_hits(&query("é"), chapter, id.id(), 0, 20, || Ok(()))?;
        assert_eq!(accents.hits.len(), 2);
        assert_eq!(accents.hits[0].range, Some(accent..accent + 3));
        assert_eq!(accents.hits[1].range, Some(accent + 4..accent + 9));
        let expanded = db.group_hits(&query("s"), chapter, id.id(), 0, 20, || Ok(()))?;
        assert_eq!(expanded.hits.len(), 3);
        assert!(expanded.hits[0].range.is_none() && expanded.hits[1].range.is_none());
        assert_eq!(expanded.hits[2].range, Some(text.len() - 1..text.len()));
        Ok(())
    })
    .unwrap();
}

#[test]
fn raw_identity_and_exact_search_remain_distinct_without_fts() {
    use crate::clipboard::verify_identity;
    let data = json!({"filePaths":["a","b"]}).to_string();
    assert_eq!(
        verify_identity(data.as_bytes(), Null, Blob(br#"["b","a"]"#)),
        Err(VOLUME_STALE)
    );
    assert_eq!(
        verify_identity(br#"{"text":"S\u0000s"}"#, Null, Text("S")),
        Err(VOLUME_STALE)
    );
    let (_fixture, live) = Fixture::create();
    live.write(|db| {
        db.0.run(
            c"UPDATE properties SET value='exact-1' WHERE name='search'",
            &[],
        )
    })
    .unwrap();
    let id = note(&live, "Ａbc\0ß");
    live.read(|db, _| {
        let hit = db.search_content(&query("abc\0ss"), 1, 0)?;
        assert_eq!(hit.hits[0].reference().unwrap(), id);
        assert_eq!(hit.hits[0].range, None);
        assert_eq!(db.search_content(&query("newＡ"), 1, 0)?.total, 0);
        db.rebuild_search(fields)?;
        assert_eq!(db.search_content(&query("abc\0ss"), 1, 0)?, hit);
        Ok(())
    })
    .unwrap();
}

#[test]
fn lost_projection_is_rebuilt_on_reopen() {
    let (fixture, live) = Fixture::create();
    let reference = note(&live, "恢复Ａ");
    live.write(|db| db.0.run(c"DROP TABLE searchable", &[]))
        .unwrap();
    drop(live);
    for _ in 0..2 {
        fixture
            .reopen()
            .read(|db, _| {
                let page = db.search_content(&query("恢复a"), 1, 0)?;
                assert_eq!(page.total, 1);
                assert_eq!(page.hits[0].reference().unwrap(), reference);
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn staged_image_result_restores_exact_input_or_retires_with_the_source() {
    use crate::{documents::ImageRecord, media::Layers};
    for remove_source in [false, true] {
        let (fixture, live) = Fixture::create();
        let source = note(&live, "QR content");
        let derivation = Derivation {
            key: Uuid::new_v4(),
            execution: Uuid::new_v4(),
            definition: 1,
            operation: "builtin.generateQr".into(),
            inputs: Selection::one(Material::note(
                source,
                Origin::Authored,
                "QR content",
                source,
            )),
        };
        let layers = Layers::new(b"generated pixels", b"generated pixels").unwrap();
        let body = json!({"title":"QR image","text":"","version":1,"kind":"capture",
            "origin":Origin::Operation,"imageID":layers.image(),"originalID":layers.original()})
        .to_string()
        .into_bytes();
        let id = Uuid::new_v4();
        let mut record = ImageRecord {
            origin: Origin::Operation,
            original: Some(layers.original().into()),
            publication: None,
            id: key(id),
            kind: "capture".into(),
            version: 1,
            created: 1.,
            used: 1.,
            pinned: None,
            fields: fields(&body).unwrap(),
            body,
            digest: layers.image().into(),
            references: vec![layers.image().into()],
            attachments: [None, None, None],
            events: vec![],
            derivation: Some(derivation.clone()),
        };
        live.write(|db| {
            db.0.run(
                c"CREATE TEMP TRIGGER fail_result AFTER INSERT ON outputs
                    BEGIN SELECT RAISE(ABORT,'simulated loss'); END",
                &[],
            )
        })
        .unwrap();
        assert!(
            live.publish(|repo| layers.commit(repo, 2., &record, false, || Ok(b"intent".to_vec())))
                .is_err()
        );
        drop(live);
        let live = fixture.reopen();
        live.read(|db, _| {
            assert!(db.current(id)?.is_none());
            assert_eq!(db.image_intent(&record.id)?, Some(b"intent".to_vec()));
            db.verify_derivation(&record.id, Some(&derivation))?;
            let forged = Derivation {
                definition: 2,
                ..derivation.clone()
            };
            assert_eq!(
                db.verify_derivation(&record.id, Some(&forged)),
                Err(VOLUME_STALE)
            );
            Ok(())
        })
        .unwrap();
        record.derivation = None;
        if remove_source {
            live.publish_record(false, |repo| repo.remove(&[key(source.id())]))
                .unwrap();
        }
        drop(live);
        let live = fixture.reopen();
        let receipt = live.publish(|repo| repo.resume_image(&record, b"intent"));
        if remove_source {
            assert_eq!(receipt, Err(VOLUME_STALE))
        } else {
            receipt.unwrap()
        }
        let restored = fixture.restore(&live);
        for store in [&live, &restored] {
            store
                .read(|db, _| {
                    assert_eq!(db.image_intent(&record.id)?, None);
                    assert_eq!(
                        db.0.scalar(c"SELECT count(*) FROM pending_derivations", &[])?,
                        0
                    );
                    let result = db.current(id)?;
                    if remove_source {
                        assert!(result.is_none());
                        assert_eq!(db.0.scalar(c"SELECT count(*) FROM inputs", &[])?, 0);
                    } else {
                        let result = result.unwrap();
                        assert_eq!(db.inputs(result)?, [source]);
                        assert_eq!(db.outputs(source)?, [result]);
                        let search = Query {
                            operation: Some("builtin.generateQr"),
                            ..query("QR image")
                        };
                        assert_eq!(
                            db.search_content(&search, 5, 0)?.hits[0]
                                .reference()
                                .unwrap(),
                            result
                        );
                    }
                    Ok(())
                })
                .unwrap();
        }
    }
}

mod contracts;
mod lineage;
