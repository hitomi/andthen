use super::*;
use andthen_storage::live::Live;

fn screens() -> Vec<Monitor> {
    let area = Rect::new(-800., 0., 800., 900.);
    vec![Monitor::new("left".into(), area, area)]
}

impl Registry {
    pub(crate) fn test_bind(&mut self, owner: [u8; 16], source: [u8; 16]) {
        let id = Key { bytes: owner };
        let content = Content::Text("".into(), Some(1));
        let monitors = screens();
        let placement = Placement::captured(Rect::new(-720., 120., 200., 100.), &monitors).unwrap();
        let sheet = Sheet::new(id, Some(Key { bytes: source }), placement, false, &content);
        assert!(self.install(id, sheet, content, &monitors, None));
    }
}

fn workspace(run: impl FnOnce(&Application)) {
    let root = std::env::temp_dir().join(format!("pin-registry-{}", Uuid::new_v4()));
    let desktop = DesktopWorkspace::isolated(Live::open(&root, false, 1 << 20).unwrap());
    attach(Host {
        english: || true,
        checkpoint: |_| true,
        screens,
        mouse: || Point::new(-345., 512.),
        open: |_| true,
        refresh: |_| {},
    });
    let app = DesktopWorkspace::application().unwrap();
    register(&app);
    run(&app);
    drop(app);
    drop(desktop);
    std::fs::remove_dir_all(root).unwrap();
}

fn pin(app: &Application, source: Uuid, note: bool) -> String {
    assert!(create(
        "visible".into(),
        Some(source),
        None,
        note.then_some(1),
        Box::new(|shown| assert!(shown))
    ));
    let id = app.pins.borrow().manager().pop().unwrap().id;
    mounted(&id);
    id
}

#[test]
fn toggling_multiple_copies_only_writes_changed_windows() {
    workspace(|app| {
        let source = Uuid::new_v4();
        let first = pin(app, source, false);
        let other = pin(app, source, false);
        assert!(command(&other, "hide", ""));
        let old = view(&other).unwrap().pending;
        assert!(visibility("pins.toggle"));
        assert_eq!(view(&other).unwrap().pending, old);
        let mut rows = app.pins.borrow().manager();
        assert!(rows.iter().all(|pin| pin.hidden));
        let pending = view(&first).unwrap().pending.unwrap();
        assert!(visibility("pins.toggle"));
        rows = app.pins.borrow().manager();
        assert!(rows.iter().all(|pin| !pin.hidden));
        assert!(checkpoint_workspace());
        expire(&first, pending);
        assert_eq!(view(&first).unwrap().pending, None);
        assert!(remove(&first));
        assert_eq!(
            app.pins
                .borrow()
                .linked_count(&HashSet::from([source.into_bytes()])),
            1
        );
    });
}

#[test]
fn bulk_visibility_queues_changed_pins_in_presentation_order() {
    thread_local! {
        static SHOWN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }
    workspace(|app| {
        let ids: Vec<_> = (0..6).map(|_| pin(app, Uuid::new_v4(), false)).collect();
        assert!(visibility("pins.hide"));
        assert!(command(&ids[2], "hide", "false"));
        attach(Host {
            refresh: |id| {
                assert!(!view(id).unwrap().hidden);
                SHOWN.with_borrow_mut(|shown| shown.push(id.to_owned()));
            },
            ..HOST.get().unwrap()
        });
        assert!(visibility("pins.show"));
        let mut expected = ids;
        expected.remove(2);
        assert_eq!(SHOWN.take(), expected);
        assert!(visibility("pins.show"));
        assert!(SHOWN.take().is_empty());
    });
}

#[test]
fn changing_settings_coalesces_writes_and_rejects_stale_ticks() {
    workspace(|app| {
        let id = pin(app, Uuid::new_v4(), false);
        assert!(visibility("pins.hide"));
        let old = view(&id).unwrap().pending.unwrap();
        assert!(visibility("pins.hide"));
        assert_eq!(view(&id).unwrap().pending, Some(old));
        assert!(command(&id, "opacity", "0.6"));
        let next = view(&id).unwrap().pending.unwrap();
        assert_ne!(next, old);
        command(&id, "opacity", "0.6");
        command(&id, "opacity", "NaN");
        command(&id, "font", "100");
        expire(&id, old);
        let pin = view(&id).unwrap();
        assert_eq!((pin.pending, pin.opacity, pin.font), (Some(next), 0.6, 15.));
        expire(&id, next);
        assert!(view(&id).unwrap().pending.is_none());
        assert!(command(&id, "pass", ""));
        assert!(visibility("pins.interactive"));
        assert!(!view(&id).unwrap().pass);
        assert!(checkpoint_workspace());
        failed(&id);
        // Presentation teardown retains the last durable layout.
        assert!(restore_workspace());
        assert!(restore_workspace());
        assert_eq!(app.pins.borrow().manager().len(), 1);
        mounted(&id);
        let pin = view(&id).unwrap();
        assert!(pin.hidden && !pin.pass && pin.opacity == 0.6);
        assert!(command(&id, "font", "16"));
        let late = view(&id).unwrap().pending.unwrap();
        assert!(remove(&id));
        expire(&id, late);
        assert!(!command(&id, "font", "11"));
        assert!(!remove(&id));
        assert!(checkpoint_workspace());
        assert!(
            app.store()
                .unwrap()
                .read(|db, _| db.pin_snapshot())
                .unwrap()
                .instances
                .is_empty()
        );
    });
}

#[test]
fn composing_and_reentrant_note_close_do_not_drop_or_flush_a_draft_twice() {
    use crate::notes::DesktopNoteEvent;
    thread_local! {
        static CLOSING: Cell<Option<String>> = const { Cell::new(None) };
    }
    workspace(|app| {
        assert!(app.bind_notes(true, |_, event| {
            if matches!(event, DesktopNoteEvent::Refresh)
                && let Some(id) = CLOSING.take()
            {
                assert!(!remove(&id));
                assert!(view(&id).is_some());
            }
        }));
        let store = app.store().unwrap();
        let note = Uuid::from_bytes(crate::notes::create(&store, "visible").unwrap());
        let id = pin(app, note, true);
        let other = pin(app, note, true);
        assert!(command(&id, "compose", "1"));
        command(&id, "pass", "");
        assert!(!view(&id).unwrap().pass);
        assert!(!remove(&id));
        assert!(command(&other, "font", "22"));
        assert!(!checkpoint_workspace());
        assert!(view(&other).unwrap().pending.is_none());
        assert!(command(&id, "compose", "0"));
        let key = note.to_string().to_ascii_uppercase();
        crate::pins::text::edit(&id, &key, "visible".into(), "saved".into(), false);
        assert_eq!(title(&other).as_deref(), Some("saved"));
        CLOSING.set(Some(id.clone()));
        assert!(remove(&id));
        assert!(CLOSING.take().is_none());
        assert!(!remove(&id));
        let body = store.read(|db, _| db.note_body(&key)).unwrap().unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(saved["text"], "saved");
        assert_eq!(saved["version"], 2);
        assert!(checkpoint_workspace());
        detach(note);
        assert!(view(&other).unwrap().note.is_none());
        assert_eq!(title(&other).as_deref(), Some("saved"));
    });
}

fn pixels(shade: u8) -> Arc<[u8]> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            &vec![shade; 96 * 96 * 4],
            96,
            96,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes.into()
}

#[test]
fn restoring_the_same_pinned_text_does_not_restore_an_old_request() {
    workspace(|app| {
        let source = Uuid::new_v4();
        let id = pin(app, source, true);
        let request = SelectionRequest::new(&id).unwrap();
        let original = crate::pins::text::body(&id).unwrap().text;
        assert!(command(&id, "font", "22"));
        assert!(request.current());
        app.pins
            .borrow_mut()
            .publish_note(source.as_bytes(), "edited".into());
        app.pins
            .borrow_mut()
            .publish_note(source.as_bytes(), original);
        assert!(!request.current());
        assert!(SelectionRequest::new(&id).unwrap().current());
    });
}

#[test]
fn image_handoff_survives_layout_changes_but_rechecks_pixels_and_masks() {
    workspace(|app| {
        let base = pixels(42);
        let seal = crate::input::archive::encode_seal(&[Rect::new(0., 0., 0.25, 0.25)])
            .unwrap()
            .into();
        assert!(from_library(
            Uuid::new_v4(),
            base.clone(),
            None,
            Some(seal),
            false,
            Box::new(|ok| assert!(ok))
        ));
        let id = app.pins.borrow().manager()[0].id.clone();
        mounted(&id);
        let request = SelectionRequest::new(&id).unwrap();
        let input = request.clone().selection().unwrap();
        let image = input.single().unwrap().session_image().unwrap();
        assert!(image.markup.is_some());
        position(&id, Rect::new(-560., 120., 96., 96.), false);
        assert!(command(&id, "opacity", "0.6"));
        assert!(view(&id).unwrap().pending.is_some());
        assert!(request.current());

        let editor = ImageSession::begin(&id).unwrap();
        assert!(!request.current());
        assert!(editor.preview(base, None));
        assert!(editor.finish(true));
        drop(editor);
        assert!(!request.current());
        let unmasked = SelectionRequest::new(&id).unwrap();
        let editor = ImageSession::begin(&id).unwrap();
        assert!(editor.preview(pixels(95), None));
        assert!(editor.finish(true));
        drop(editor);
        assert!(!unmasked.current());
        let updated = SelectionRequest::new(&id).unwrap();
        assert!(updated.current() && remove(&id));
        assert!(!updated.current());
    });
}

#[test]
fn video_handoff_survives_playback_changes_but_rechecks_the_file() {
    use crate::recording::media::playback::{Decode, Job};
    workspace(|app| {
        let path = app.store().unwrap().root().join("pinned.mp4");
        std::fs::write(&path, b"synthetic video").unwrap();
        let video = Job::external(path.to_str().unwrap().into(), true)
            .inspect(|_, _, _| {
                Some(Decode {
                    width: 320.,
                    height: 240.,
                    cover: vec![],
                })
            })
            .unwrap()
            .file()
            .unwrap();
        assert!(pin_verified_movie(
            video.movie(Default::default()),
            None,
            video.size(),
            Box::new(|ok| assert!(ok))
        ));
        let id = app.pins.borrow().manager()[0].id.clone();
        mounted(&id);
        let request = SelectionRequest::new(&id).unwrap();
        progress(&id, 3., true, false, true);
        progress(&id, 3., true, false, false);
        assert!(view(&id).unwrap().pending.is_some());
        assert!(command(&id, "opacity", "0.5"));
        let input = request.clone().selection().unwrap();
        let file = &input.single().unwrap().files().unwrap()[0];
        assert_eq!(file.path, path);
        assert!(Job::selected(file, true).is_ok());
        assert!(request.current());
        std::fs::write(&path, b"replacement").unwrap();
        assert!(Job::selected(file, true).is_err());
        assert!(request.clone().selection().is_err());
        assert!(remove(&id));
        assert!(!request.current());
    });
}

#[test]
fn unfinished_markup_keeps_pending_layout_and_does_not_block_sibling_writes() {
    workspace(|app| {
        let source = Uuid::new_v4();
        let affected = HashSet::from([source.into_bytes()]);
        let base = pixels(42);
        assert!(from_library(
            source,
            base.clone(),
            None,
            None,
            false,
            Box::new(|ok| assert!(ok))
        ));
        let id = app.pins.borrow().manager()[0].id.clone();
        assert!(!preserve(&app.pins, &affected));
        mounted(&id);
        let sibling = Uuid::new_v4();
        let other = pin(app, sibling, false);
        thumbnail(&id, &base);
        let before = app.pins.borrow().manager()[0].thumbnail.clone().unwrap();
        let editor = ImageSession::begin(&id).unwrap();
        attach(Host {
            checkpoint: |owner| {
                assert!(view(owner).is_some());
                false
            },
            ..HOST.get().unwrap()
        });
        assert!(command(&id, "fold", ""));
        let pending = view(&id).unwrap().pending.unwrap();
        assert!(command(&other, "font", "20"));
        assert!(!preserve(&app.pins, &affected));
        assert!(view(&other).unwrap().pending.is_some());
        assert!(preserve(&app.pins, &HashSet::from([sibling.into_bytes()])));
        assert!(view(&other).unwrap().pending.is_none());
        assert!(command(&other, "font", "21"));
        assert!(!checkpoint_workspace());
        assert!(view(&other).unwrap().pending.is_none());
        assert_eq!(view(&id).unwrap().pending, Some(pending));
        expire(&id, pending);
        assert!(view(&id).unwrap().pending.is_none());
        assert!(!checkpoint_workspace());
        assert!(!editor.preview(b"broken".as_slice().into(), None));
        assert!(editor.preview(pixels(95), None));
        attach(Host {
            checkpoint: |_| true,
            ..HOST.get().unwrap()
        });
        assert!(checkpoint_workspace());
        let row = app.pins.borrow().manager().remove(0);
        assert!(row.folded && Arc::ptr_eq(&before, row.thumbnail.as_ref().unwrap()));
        assert!(remove(&id));
        assert!(!editor.preview(base, None));
        thumbnail(&id, &before);
        assert!(app.pins.borrow().manager()[0].thumbnail.is_none());
    });
}

#[test]
fn duplicate_flags_stale_speed_and_editing_non_images_are_ignored() {
    workspace(|app| {
        let id = pin(app, Uuid::new_v4(), false);
        assert!(!app.pins.borrow().manager()[0].editable);
        assert!(ImageSession::begin(&id).is_none());
        for op in ["fold", "pass", "hide"] {
            assert!(command(&id, op, "true"));
            let ticket = view(&id).unwrap().pending;
            assert!(!command(&id, op, "true"));
            assert!(!command(&id, op, "stale"));
            assert_eq!(view(&id).unwrap().pending, ticket);
            assert!(command(&id, op, "false"));
        }
        assert!(command(&id, "mode", "2"));
        assert!(command(&id, "speed", "0.5"));
        for speed in ["3.25", "1.2", "NaN"] {
            assert!(!command(&id, "speed", speed));
        }
        let row = app.pins.borrow().manager().remove(0);
        assert_eq!((row.mode, row.custom_speed), (2, Some(0.5)));
        assert!(command(&id, "speedDefault", ""));
        assert!(!view(&id).unwrap().custom_speed);
    });
}
