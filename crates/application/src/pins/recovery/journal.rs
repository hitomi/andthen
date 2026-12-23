//! A pin journal owns one workspace writer and one retry set. Encoding is
//! serialized with removals, but hashing never monopolizes the catalog lock.
//! Pin metadata is private to the workspace and never advances page revision.
use super::*;
#[cfg(test)]
use crate::pins::text::Texts;
use andthen_core::browse::drafts::DraftBook;
use andthen_storage::live::Live;
use std::sync::{Arc, Mutex};

const INVALID: i32 = -2;

pub struct Journal {
    store: Arc<Live>,
    #[cfg(test)]
    texts: Texts,
    pending: Mutex<Outbox>,
}

impl Journal {
    pub(in crate::pins) fn new(store: Arc<Live>) -> Self {
        #[cfg(test)]
        let texts = crate::workspace::DesktopWorkspace::application()
            .filter(|app| app.store().is_some_and(|s| Arc::ptr_eq(&s, &store)))
            .map(|app| app.pins.borrow().texts.clone())
            .unwrap_or_default();
        Self {
            store,
            #[cfg(test)]
            texts,
            pending: Mutex::default(),
        }
    }

    pub(in crate::pins) fn note(
        &self,
        source: Key,
        book: &DraftBook,
    ) -> Result<Option<(Arc<str>, i64)>, i32> {
        #[derive(Deserialize)]
        struct Note {
            id: String,
            kind: String,
            version: i64,
            text: String,
        }
        let key = source.name();
        let Some(body) = self.store.read(|db, _| db.note_body(&key))? else {
            return Ok(None);
        };
        if let Some(draft) = book.note(Uuid::from_bytes(source.bytes)) {
            return Ok(Some((draft.text, draft.version)));
        }
        let note: Note = serde_json::from_slice(&body).map_err(|_| INVALID)?;
        if note.id != key || note.kind != "note" {
            return Err(INVALID);
        }
        Ok(Some((note.text.into(), note.version)))
    }

    pub(in crate::pins) fn submit(
        &self,
        id: Key,
        source: Option<Key>,
        data: Option<&[u8]>,
    ) -> Result<(), i32> {
        let mut outbox = self.pending.lock().map_err(|_| INVALID)?;
        let key = id.name();
        let source = source.map(Key::name);
        self.store.check()?;
        self.store.write(|db| match data {
            None => outbox.forget(&db, &key),
            Some(data) => outbox.save(&db, &key, source.as_deref(), data, None),
        })
    }

    fn restore(&self, send: impl FnMut(Replay)) -> Result<(), i32> {
        let snapshot = {
            let _guard = self.pending.lock().map_err(|_| INVALID)?;
            self.store.read(|db, _| db.pin_snapshot())?
        };
        Playback::replay(snapshot, send);
        Ok(())
    }

    // The on-disk plist is a complete standalone recovery snapshot. The
    // platform only encodes presentation and never owns a copy of the draft.
    #[cfg(test)]
    fn encode(&self, id: Key, state: &[u8]) -> Result<Option<Vec<u8>>, i32> {
        let mut layout =
            plist::Value::from_reader(std::io::Cursor::new(state)).map_err(|_| INVALID)?;
        let map = layout.as_dictionary_mut().ok_or(INVALID)?;
        if map.remove("hasText") != Some(plist::Value::Boolean(true)) {
            return Ok(None);
        }
        let body = self.texts.get(id).ok_or(INVALID)?;
        map.insert("text".into(), plist::Value::String(body.text.to_string()));
        let mut bytes = Vec::new();
        layout.to_writer_binary(&mut bytes).map_err(|_| INVALID)?;
        Ok(Some(bytes))
    }

    #[cfg(test)]
    fn project(&self, state: &[u8]) -> Option<Vec<u8>> {
        let mut layout = plist::Value::from_reader(std::io::Cursor::new(state)).ok()?;
        let map = layout.as_dictionary_mut()?;
        if let Some(text) = map.remove("text") {
            let id = Key::parse(map.get("id")?.as_string()?)?;
            let plist::Value::String(value) = text else {
                return None;
            };
            // A repeated restore is ignored by the window registry. It must
            // not roll back a pending edit before reaching that guard.
            if self.texts.get(id).is_none() {
                self.texts.put(id, value.into(), None)?;
            }
            map.insert("hasText".into(), true.into());
        } else if map.contains_key("hasText") {
            return None;
        }
        let mut bytes = Vec::new();
        layout.to_writer_binary(&mut bytes).ok()?;
        Some(bytes)
    }

    pub(in crate::pins) fn save_picture(
        &self,
        id: Key,
        source: Option<Key>,
        state: &[u8],
        picture: &crate::pins::registry::managed::Picture,
    ) -> Result<(), i32> {
        let layers = Layers {
            document: picture.document,
            original: &picture.base,
            composite: &picture.composite,
            markup: picture.markup.as_deref(),
            screen: picture.capture,
        };
        let prepared = Prepared::picture(id, source, state, layers).ok_or(INVALID)?;
        let mut outbox = self.pending.lock().map_err(|_| INVALID)?;
        self.store.check()?;
        self.store.write(|db| prepared.commit(&mut outbox, &db))
    }
    pub(in crate::pins) fn restore_layout(&self, mut send: impl FnMut(Replay)) -> Result<(), i32> {
        use crate::pins::registry::managed::{self, Picture};
        let active = managed::connected(self);
        let mut bases = HashMap::<usize, Arc<[u8]>>::new();
        self.restore(|replay| {
            if active {
                let mut picture = None;
                match replay.kind {
                    BASE => {
                        if let Some(blob) = replay.pixels {
                            bases.insert(replay.base, blob.into());
                        }
                        return;
                    }
                    IMAGE => {
                        let Some(base) = bases.get(&replay.base).cloned() else {
                            return send(Replay {
                                kind: MISSING,
                                ..Default::default()
                            });
                        };
                        // Playback has checked the manifest before releasing
                        // any composite or original bytes to a window.
                        let composite = replay.pixels.map_or_else(|| base.clone(), Arc::from);
                        let markup = replay.markup.map(Arc::from);
                        picture = Some(Picture {
                            document: replay.document,
                            base,
                            composite,
                            markup,
                            capture: replay.screen,
                        });
                    }
                    WINDOW => {}
                    _ => return send(replay),
                }
                if !managed::restore(self, replay.state, picture) {
                    send(Replay {
                        kind: INVALID_LAYOUT,
                        ..Default::default()
                    });
                }
                return;
            }
            #[cfg(not(test))]
            send(Replay {
                kind: INVALID_LAYOUT,
                ..Default::default()
            });
            #[cfg(test)]
            {
                if replay.kind != WINDOW {
                    return send(replay);
                }
                let Some(layout) = self.project(replay.state) else {
                    return send(Replay {
                        kind: INVALID_LAYOUT,
                        ..Default::default()
                    });
                };
                send(Replay {
                    state: &layout,
                    ..replay
                });
            }
        })
    }

    pub(in crate::pins) fn retry(&self, ids: Option<&[Key]>) -> Result<(), i32> {
        let filter = ids.map(|ids| ids.iter().map(|id| id.name()).collect::<Vec<_>>());
        let mut pending = self.pending.lock().map_err(|_| INVALID)?;
        self.store.check()?;
        self.store.write(|db| pending.drain(&db, filter.as_deref()))
    }
    #[cfg(test)]
    unsafe fn apply(&self, command: u8, payload: &Payload, ids: &[Key]) -> Result<(), i32> {
        if command == 2 || command == 3 {
            return self.retry((command == 3).then_some(ids));
        }
        let mut outbox = self.pending.lock().map_err(|_| INVALID)?;
        match command {
            0 => {
                let mut prepared = unsafe { payload.prepare() }.ok_or(INVALID)?;
                let encoded;
                if !payload.image {
                    encoded = self.encode(payload.id, prepared.state)?;
                    if let Some(bytes) = &encoded {
                        prepared.state = bytes;
                    }
                }
                self.store.write(|db| prepared.commit(&mut outbox, &db))
            }
            1 => {
                self.texts.forget(payload.id);
                self.store
                    .write(|db| outbox.forget(&db, &payload.id.name()))
            }
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text_payload(id: Key, state: &[u8]) -> Payload {
        Payload {
            id,
            source: Key::default(),
            document: Key::default(),
            state: BytesRef::of(state),
            base: BytesRef::default(),
            composite: BytesRef::default(),
            markup: BytesRef::default(),
            rect: Rect::default(),
            has_source: false,
            image: false,
            has_rect: false,
            has_markup: false,
        }
    }

    #[test]
    fn movie_handoff_waits_for_display_and_rechecks_the_saved_file_when_reopened() {
        use crate::{
            delivery::Outcome,
            operations::Delivery,
            pins::registry::managed,
            recording::media::playback::{Decode, Head, Job},
            workspace::{DesktopWorkspace, jobs, tasks::State},
        };
        use std::{cell::RefCell, fs};
        thread_local! {
            static OPENED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
        }
        let queue = jobs::bind();
        let pump = || {
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
        };
        let root = std::env::temp_dir().join(format!("pin-media-{}", Uuid::new_v4()));
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let desktop = DesktopWorkspace::isolated(store.clone());
        let path = root.join("synthetic.mp4");
        fs::write(&path, b"movie").unwrap();
        let app = DesktopWorkspace::application().unwrap();
        managed::attach(managed::Host {
            english: || true,
            checkpoint: |_| true,
            screens: || {
                vec![managed::Monitor::new(
                    "left".into(),
                    Rect::new(0., 0., 1200., 800.),
                    Rect::new(0., 0., 1200., 800.),
                )]
            },
            mouse: || andthen_core::Point::new(300., 200.),
            open: |id| {
                if !managed::awaiting_frame(id) {
                    managed::mounted(id);
                    return true;
                }
                assert!(managed::SelectionRequest::new(id).is_err());
                let previous = OPENED.with_borrow_mut(|v| {
                    let first = v.first().cloned();
                    v.push(id.to_owned());
                    first
                });
                if let Some(previous) = previous {
                    assert_ne!(id, previous);
                    managed::mounted(&previous);
                    assert!(managed::awaiting_frame(id));
                    managed::mounted(id);
                } else {
                    managed::failed(id);
                }
                true
            },
            refresh: |_| {},
        });
        assert!(managed::restore_workspace());
        let checked = Job::external(path.to_str().unwrap().to_owned(), true)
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
        let head = Head {
            seconds: 2.5,
            muted: true,
            looping: true,
        };
        let receipt = jobs::runtime()
            .unwrap()
            .block_on(checked.pin(head, None))
            .unwrap();
        assert!(matches!(receipt.snapshot().unwrap().state, State::Running));
        pump();
        assert_eq!(
            receipt.snapshot().unwrap().deliveries[0].outcome,
            Outcome::Failed
        );
        let retry = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.retries_delivery(Delivery::Pin))
            .unwrap();
        app.tasks.retry(retry).unwrap();
        assert!(app.tasks.retry(retry).is_err());
        pump();
        jobs::runtime()
            .unwrap()
            .block_on(receipt.mounted())
            .unwrap();
        let settled = receipt.snapshot().unwrap().deliveries;
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].attempt, 2);
        assert_eq!(settled[0].outcome, Outcome::Confirmed);
        let [_first, second] = OPENED.take().try_into().unwrap();
        drop(receipt);
        let selection = managed::SelectionRequest::new(&second)
            .unwrap()
            .selection()
            .unwrap();
        assert_eq!(selection.single().unwrap().files().unwrap()[0].path, path);
        assert!(managed::checkpoint_workspace());
        managed::failed(&second);
        drop(app);
        drop(desktop);
        let desktop = DesktopWorkspace::isolated(store);
        assert!(managed::restore_workspace());
        let movie = managed::movie(&second).unwrap();
        assert_eq!(movie.head().seconds, head.seconds);
        assert!(movie.head().muted && movie.head().looping);
        fs::write(&path, b"edited in place").unwrap();
        assert!(
            movie
                .restore(true)
                .inspect(|_, _, _| panic!("decoded a changed movie"))
                .is_err()
        );
        assert!(managed::remove(&second));
        assert!(managed::checkpoint_workspace());
        drop(desktop);
        jobs::shutdown();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn answer_opens_in_rust_replays_as_a_pin_and_close_never_resurrects_it() {
        use crate::pins::registry::managed;
        use crate::workspace::{DesktopWorkspace, jobs};
        let root = std::env::temp_dir().join(format!("pin-desktop-{}", Uuid::new_v4()));
        let store = Live::open(&root, false, 1 << 20).unwrap();
        let desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        managed::attach(managed::Host {
            english: || false,
            checkpoint: |_| true,
            screens: || {
                vec![managed::Monitor::new(
                    "left".into(),
                    Rect::new(-800., 10., 780., 1200.),
                    Rect::new(-810., 0., 800., 1240.),
                )]
            },
            mouse: || andthen_core::Point::new(-340., 415.),
            open: |id| {
                if !managed::awaiting_frame(id) {
                    managed::mounted(id);
                }
                true
            },
            refresh: |_| {},
        });
        assert!(managed::restore_workspace());
        let text = "Generated 🎨\n- [x] 测试";
        let pending = jobs::bind();
        assert!(managed::pin_text_observed(
            text.into(),
            None,
            None,
            Box::new(managed::report_mount)
        ));
        let aborted = app.pins.borrow().manager()[0].id.clone();
        assert!(managed::awaiting_frame(&aborted));
        assert!(pending.is_empty());
        assert!(managed::checkpoint_workspace());
        assert!(
            store
                .read(|db, _| db.pin_snapshot())
                .unwrap()
                .instances
                .is_empty()
        );
        assert!(managed::remove(&aborted));
        managed::failed(&aborted); // the later native close must not report again
        assert!(app.pins.borrow().manager().is_empty());
        assert_eq!(
            jobs::drive(pending.try_recv().unwrap()),
            Err("贴出失败，请重试。".to_owned())
        );

        assert!(managed::pin_text_observed(
            text.into(),
            None,
            None,
            Box::new(managed::report_mount)
        ));
        let id = app.pins.borrow().manager()[0].id.clone();
        managed::mounted(&aborted);
        assert!(managed::awaiting_frame(&id));
        assert!(pending.is_empty());
        managed::mounted(&id);
        assert!(!managed::awaiting_frame(&id));
        // The first frame schedules a journal write. Its foreground
        // continuation shares this queue with the failure notification.
        assert_eq!(jobs::drive(pending.try_recv().unwrap()), Ok(()));
        assert!(pending.is_empty());
        let saved = store.read(|db, _| db.pin_snapshot()).unwrap();
        assert_eq!(saved.instances.len(), 1);
        assert_eq!(saved.instances[0].key, id.as_bytes());
        jobs::shutdown();
        assert_eq!(&*crate::pins::text::body(&id).unwrap().text, text);
        assert!(managed::view(&id).unwrap().frame.x < 0.);
        managed::command(&id, "font", "20");
        managed::command(&id, "fold", "");
        assert!(managed::visibility("pins.hide"));
        let pending = managed::view(&id).unwrap().pending.unwrap();
        managed::expire(&id, pending);
        assert!(managed::checkpoint_workspace());
        managed::failed(&id); // platform teardown keeps a durable recovery copy
        assert!(app.pins.borrow().manager().is_empty());
        drop(app);
        drop(desktop);
        let desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        assert!(managed::restore_workspace());
        assert_eq!(app.pins.borrow().manager().len(), 1);
        let restored = managed::view(&id).unwrap();
        assert!(restored.hidden && restored.folded);
        assert_eq!(restored.font, 20.);
        assert_eq!(&*crate::pins::text::body(&id).unwrap().text, text);
        assert!(managed::visibility("pins.show"));
        assert!(!managed::view(&id).unwrap().hidden);
        assert!(managed::remove(&id));
        managed::expire(&id, pending);
        managed::drain(&app.pins);
        drop(app);
        drop(desktop);
        let desktop = DesktopWorkspace::isolated(store);
        let app = DesktopWorkspace::application().unwrap();
        assert!(managed::restore_workspace());
        assert!(app.pins.borrow().manager().is_empty());
        drop(app);
        drop(desktop);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn picture_keeps_edits_and_colors_without_republishing_pixels_on_move() {
        use crate::pins::registry::managed;
        use crate::workspace::DesktopWorkspace;
        use image::ImageEncoder;
        let root = std::env::temp_dir().join(format!("pin-picture-{}", Uuid::new_v4()));
        let desktop = DesktopWorkspace::isolated(Live::open(&root, false, 1 << 20).unwrap());
        let app = DesktopWorkspace::application().unwrap();
        let journal = Arc::new(Journal::new(app.store().unwrap()));
        managed::connect(&mut app.pins.borrow_mut(), journal.clone());
        managed::attach(managed::Host {
            english: || false,
            checkpoint: |_| true,
            screens: || {
                vec![managed::Monitor::new(
                    "A".into(),
                    Rect::new(0., 0., 900., 720.),
                    Rect::new(0., 0., 900., 720.),
                )]
            },
            mouse: || andthen_core::Point::new(300., 300.),
            open: |_| true,
            refresh: |_| {},
        });
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![42; 96 * 96 * 4],
                96,
                96,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        assert!(managed::fixture_image(png.clone().into(), None));
        let id = app.pins.borrow().manager()[0].id.clone();
        assert_eq!(managed::original(&id).unwrap().editable_layers().0, png);
        managed::mounted(&id);
        let mounted = managed::original(&id).expect("journal did not consume mounted image");
        assert_eq!(&*mounted.pixels(), png.as_slice());
        let mut painted = Vec::new();
        image::codecs::png::PngEncoder::new(&mut painted)
            .write_image(
                &vec![99; 96 * 96 * 4],
                96,
                96,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        let editor = managed::ImageSession::begin(&id).unwrap();
        assert!(managed::ImageSession::begin(&id).is_none());
        assert!(!editor.preview(b"corrupt".as_slice().into(), None));
        assert!(editor.preview(painted.as_slice().into(), None));
        let pending = managed::view(&id).unwrap().pending.unwrap();
        let markup = Some(std::sync::Arc::from(b"hidden region".as_slice()));
        assert!(editor.preview(painted.as_slice().into(), markup.clone()));
        managed::expire(&id, pending);
        let latest = managed::view(&id).unwrap().pending.unwrap();
        assert_ne!(pending, latest);
        managed::expire(&id, latest);
        assert!(managed::view(&id).unwrap().pending.is_none());
        assert_eq!(
            managed::original(&id).unwrap().editable_layers().0.as_ptr(),
            mounted.pixels().as_ptr()
        );
        // Cancelling a checkpointed edit restores the exact original layers.
        assert!(editor.finish(false));
        assert!(managed::original(&id).unwrap().markup().is_none());
        let next = managed::ImageSession::begin(&id).unwrap();
        assert!(next.preview(painted.as_slice().into(), markup));
        assert!(!editor.preview(png.as_slice().into(), None));
        assert!(!editor.finish(false));
        assert!(next.finish(true));
        assert!(managed::view(&id).unwrap().pending.is_none());
        drop(next);
        managed::set_effect(&id, Some("/profiles/print.icc"));
        let mut colors = managed::colors(&id).unwrap();
        colors.rgb = true;
        managed::store_colors(&id, &colors);
        assert_eq!(managed::effect(&id).as_deref(), Some("/profiles/print.icc"));
        managed::set_grayscale(&id, false);
        assert!(managed::effect(&id).is_none());
        managed::set_grayscale(&id, true);
        managed::command(&id, "fold", "");
        let ticket = managed::view(&id).unwrap().pending.unwrap();
        managed::expire(&id, ticket);
        managed::drain(&app.pins);
        let edited = managed::original(&id).expect("the edit survives a background save");
        assert!(!Arc::ptr_eq(&mounted.pixels(), &edited.pixels()));
        assert_eq!(&*edited.pixels(), painted.as_slice());
        managed::failed(&id);
        journal
            .restore_layout(|_| panic!("decoded pixels must not go through a host window"))
            .unwrap();
        assert!(managed::view(&id).unwrap().folded);
        let source = managed::original(&id).unwrap();
        assert!(source.grayscale());
        assert_eq!(&*source.pixels(), painted.as_slice());
        assert!(managed::colors(&id).unwrap().rgb);
        assert_eq!(
            source.editable_layers(),
            (png.as_slice(), Some(b"hidden region".as_slice()))
        );
        managed::mounted(&id);
        assert!(source.duplicate(&id));
        let other = app
            .pins
            .borrow()
            .manager()
            .into_iter()
            .find(|row| row.id != id)
            .unwrap()
            .id;
        assert!(managed::remove(&id));
        assert_eq!(
            managed::original(&other).unwrap().editable_layers(),
            (png.as_slice(), Some(b"hidden region".as_slice()))
        );
        managed::mounted(&other);
        assert!(managed::remove(&other));
        managed::drain(&app.pins);
        journal
            .restore_layout(|_| panic!("removed pin recovered"))
            .unwrap();
        assert!(app.pins.borrow().manager().is_empty());
        drop(journal);
        drop(app);
        drop(desktop);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn editor_detaches_after_record_deletion_and_restores_without_host_text() {
        use crate::workspace::CatalogSession;
        let root = std::env::temp_dir().join(format!("andthen-journal-{}", Uuid::new_v4()));
        let journal = Journal::new(Live::open(&root, false, 1 << 20).unwrap());
        let session = CatalogSession::new(journal.store.clone());
        let owner = Key { bytes: [9; 16] };
        let layout = journal
            .project(&super::super::tests::layout(owner, 400, true))
            .unwrap();
        let payload = text_payload(owner, &layout);
        let note = Key {
            bytes: crate::notes::create(&journal.store, &journal.texts.get(owner).unwrap().text)
                .unwrap(),
        };
        let book = DraftBook::default();
        let draft = "- [x] 📝\n校对";
        book.edit(Uuid::from_bytes(note.bytes), 1, "内容", draft, true)
            .unwrap();
        let shared = journal.note(note, &book).unwrap().unwrap();
        assert_eq!(
            journal.texts.put(owner, shared.0, Some(shared.1)),
            Some(true)
        );
        CatalogSession::remove(session.token(), &[note.name()]).unwrap();
        assert!(journal.note(note, &book).unwrap().is_none());
        unsafe { journal.apply(0, &payload, &[]) }.unwrap();
        drop(session);
        drop(journal);

        let reader = Journal::new(Live::open(&root, true, 1 << 20).unwrap());
        assert_eq!(unsafe { reader.apply(0, &payload, &[]) }, Err(INVALID));
        let mut count = 0;
        reader
            .restore_layout(|r| {
                assert_eq!(r.kind, WINDOW);
                let value: plist::Dictionary = plist::from_bytes(r.state).unwrap();
                assert_eq!(
                    value.get("hasText").and_then(|v| v.as_boolean()),
                    Some(true)
                );
                assert!(!value.contains_key("text"));
                assert_eq!(&*reader.texts.get(owner).unwrap().text, draft);
                count += 1;
            })
            .unwrap();
        assert_eq!(count, 1);
        reader.texts.put(owner, "未提交".into(), None).unwrap();
        reader.restore_layout(|_| {}).unwrap();
        assert_eq!(&*reader.texts.get(owner).unwrap().text, "未提交");
        unsafe { reader.apply(1, &payload, &[]) }.unwrap();
        assert!(reader.texts.get(owner).is_none());
        drop(reader);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pin_writes_survive_relaunch_without_advancing_library_revision() {
        let root = std::env::temp_dir().join(format!("andthen-journal-{}", Uuid::new_v4()));
        let open = |existing| Journal::new(Live::open(&root, existing, 1 << 20).unwrap());
        let id = Key { bytes: [4; 16] };
        let state = super::super::tests::layout(id, 400, true);
        let payload = text_payload(id, &state);
        let writer = open(false);
        let before = writer.store.revision();
        unsafe { writer.apply(0, &payload, &[]) }.unwrap();
        assert_eq!(writer.store.revision(), before);
        drop(writer);
        let journal = open(true);
        let mut count = 0;
        journal
            .restore(|replay| {
                assert_eq!(replay.kind, WINDOW);
                assert_eq!(replay.state, &state);
                count += 1;
                // A restore callback may immediately close its window.
                unsafe { journal.apply(1, &payload, &[]) }.unwrap();
            })
            .unwrap();
        assert_eq!(count, 1);
        journal
            .restore(|_| panic!("closed window was resurrected"))
            .unwrap();
        drop(journal);
        std::fs::remove_dir_all(root).unwrap();
    }
}
