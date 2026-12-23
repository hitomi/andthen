//! The preview owns a lease, not a second copy of a record or an action list.
//! The same handoff handles a history detail and a stored page of Quick Look.
use super::load::ClipboardFrame;
use crate::{
    ai::{
        presenter,
        session::{LibraryInput, Origin},
    },
    content::{Representation, Selection},
    editor::{
        menu::{self, Projection},
        pad,
    },
    input::output::{Receipt, Write},
    workspace::{DesktopWorkspace, tasks::Error},
};
use andthen_core::intelligence::{Kind, suggest};
use uuid::Uuid;

pub struct QuickCommand {
    save: std::cell::RefCell<Option<crate::notes::Save>>,
    frame: u64,
    projection: Projection,
    original: bool,
}

enum Target {
    Ai,
    Script(Option<menu::Selection>),
}

type ReadSelection = Box<dyn FnOnce() -> Result<Selection, Error> + Send>;

pub enum QuickEffect {
    /// Requires original-format paste, file manager, image processing or focus.
    Platform,
    Stale,
    Pinning(async_channel::Receiver<bool>),
    Opening(std::pin::Pin<Box<dyn Future<Output = Result<(), Error>>>>),
    Saving(crate::notes::Save),
    Copied(Receipt),
    CopyPaths(ReadSelection),
    Qr(ReadSelection),
    Open(String),
    Reveal(String),
    Video,
}

impl ClipboardFrame {
    pub(super) fn current_single(&self) -> bool {
        if !self.complete || self.grouped() || self.live().is_none() {
            return false;
        }
        self.ephemeral
            || DesktopWorkspace::application().is_some_and(|app| {
                app.single_history(
                    &Uuid::from_bytes(self.id).to_string().to_ascii_uppercase(),
                    self.version,
                    self.choice().and_then(|e| Uuid::parse_str(&e.id).ok()),
                )
            })
    }

    /// A raw path is never promoted to ordinary text until the explicit
    /// path command. No image data is materialized by this accessor.
    fn file_paths(&self) -> Option<&[String]> {
        (!self.files.is_empty() && self.image.is_none() && self.current_single())
            .then_some(self.files.as_slice())
    }
    pub(crate) fn video_source(&self, path: &str) -> Option<Option<Uuid>> {
        let [file] = self.file_paths()? else {
            return None;
        };
        (path == file).then(|| (!self.ephemeral).then(|| Uuid::from_bytes(self.id)))
    }

    /// Literal, color and ordinary copies have the same source policy.
    /// Transforming the displayed value never grants additional retention.
    fn copy_value(
        &self,
        app: &crate::workspace::Application,
        text: &str,
        write: impl FnOnce(&str) -> Write,
    ) -> Receipt {
        if let Some(source) = self.transient.as_ref().filter(|s| !s.special && !s.peek) {
            let write = |v: &str| match write(v) {
                Write::Published { generation, .. } => Write::Published {
                    generation,
                    application: source.bundle.as_deref().map(str::to_owned),
                },
                other => other,
            };
            let app_name = self.source.clone();
            let url = self.source_url();
            let mut published = None;
            let receipt = app.copy_attributed(
                text,
                |v| {
                    let result = write(v);
                    if let Write::Published { generation, .. } = result {
                        published = Some(generation);
                    }
                    result
                },
                (app_name, url),
            );
            if let Some(count) = published {
                let url = if matches!(receipt, Receipt::Recording(_)) {
                    self.source_url()
                } else {
                    None
                };
                app.clipboard(count)
                    .remember(count, self.source.clone(), url);
            }
            return receipt;
        }
        if self.ephemeral {
            let Some(source) = self.transient.as_ref() else {
                return app.copy_temporary(text, write);
            };
            let Some(grant) = source.grant() else {
                return Receipt::Failed;
            };
            return app.copy_preview_text(text, &grant, write);
        }
        app.copy_output(text, write)
    }

    pub fn toolbar(&self, token: u64, original: bool) -> QuickCommand {
        let projection = if self.files.is_empty() {
            if self.image.is_some() {
                Projection::image(self.ocr.as_deref().is_some_and(|s| !s.trim().is_empty()))
            } else {
                let id = Uuid::from_bytes(self.suggestion().script);
                Projection::text((!id.is_nil()).then_some(id))
            }
        } else {
            Projection::default()
        };
        QuickCommand {
            save: Default::default(),
            frame: token,
            projection,
            original,
        }
    }
}

impl QuickCommand {
    pub fn video_job(
        &self,
        en: bool,
    ) -> Result<
        impl FnOnce() -> Result<
            (
                crate::recording::media::playback::Job,
                crate::content::Selection,
            ),
            crate::workspace::tasks::Error,
        > + Send
        + 'static,
        crate::workspace::tasks::Error,
    > {
        use crate::workspace::tasks::Error;
        let load = ClipboardFrame::selection_job(self.frame)?;
        Ok(move || {
            let selection = load()?;
            let [file] = selection
                .single()
                .and_then(|item| item.files())
                .ok_or(Error::Stale)?
            else {
                return Err(Error::Invalid);
            };
            let job = crate::recording::media::playback::Job::selected(file, en)?;
            Ok((job, selection))
        })
    }
    pub fn pin_video(
        &self,
        file: crate::recording::media::playback::File,
        selection: crate::content::Selection,
    ) -> Option<crate::workspace::tasks::Subscription> {
        let frame = ClipboardFrame::get(self.frame)?;
        let source = frame.video_source(file.path())?;
        if !self.current()
            || (!frame.ephemeral
                && selection.single()?.event()? != Uuid::parse_str(&frame.choice()?.id).ok()?)
        {
            return None;
        }
        DesktopWorkspace::application()?
            .tasks
            .pin_reviewed(
                selection,
                file,
                Default::default(),
                source,
                Some(self.frame),
                None,
            )
            .ok()
    }
    pub fn current(&self) -> bool {
        ClipboardFrame::is_current(self.frame)
    }
    pub fn menu(&self) -> Projection {
        self.projection
    }

    fn text_job(
        &self,
        paths: bool,
    ) -> Result<impl FnOnce() -> Result<Selection, Error> + Send + use<>, Error> {
        let load = ClipboardFrame::selection_job(self.frame)?;
        Ok(move || {
            let input = load()?;
            let item = input.single().ok_or(Error::Invalid)?;
            if paths {
                Ok(item.clone().represent(Representation::FilePaths)?.into())
            } else if item.text().is_some() {
                Ok(input)
            } else {
                Err(Error::Invalid)
            }
        })
    }

    fn launch(
        &self,
        source: &std::sync::Arc<ClipboardFrame>,
        target: Target,
        en: bool,
    ) -> Option<QuickEffect> {
        use crate::workspace::jobs;
        let app = DesktopWorkspace::application()?;
        let (ready, mounted) = async_channel::bounded(1);
        let token = self.frame;
        let offer = source.transient.as_ref().is_none_or(|t| t.peek);
        let open_ai =
            move |app: &crate::workspace::Application, ticket, ready: async_channel::Sender<()>| {
                if presenter::open_checked(ticket, None, None, offer, move |_| {
                    ClipboardFrame::is_current(token) && ready.try_send(()).is_ok()
                }) {
                    true
                } else {
                    app.conversations.take_images(ticket);
                    false
                }
            };
        let accepted = async move { mounted.recv().await.map_err(|_| Error::Stale) };
        if matches!(target, Target::Ai) && source.files.is_empty() {
            return open_ai(&app, source.stage(en)?, ready)
                .then_some(QuickEffect::Opening(Box::pin(accepted)));
        }
        // Let the operation match the original group and representation.
        // Only the explicit path commands may convert files to text.
        let named = matches!(target, Target::Script(Some(_)));
        let load: ReadSelection = if named {
            Box::new(ClipboardFrame::selection_job(self.frame).ok()?)
        } else {
            Box::new(self.text_job(!source.files.is_empty()).ok()?)
        };
        let runtime = jobs::runtime()?;
        let anchor = source.transient.as_ref().map(|s| {
            let r = s.anchor();
            [r.x, r.y, r.width, r.height]
        });
        let lease = self.projection.lease;
        Some(QuickEffect::Opening(Box::pin(async move {
            let input = runtime
                .spawn_blocking(load)
                .await
                .map_err(|_| Error::Stale)??;
            let current = move || {
                ClipboardFrame::is_current(token)
                    && (!named || Projection::text(None).lease == lease)
            };
            if !current() || !app.tasks.owns(&input) {
                return Err(Error::Stale);
            }
            let opened = if let Target::Script(selected) = target {
                let mut request = pad::Request {
                    anchor,
                    current: Some(Box::new(current)),
                    mounted: Some(ready),
                    ..Default::default()
                };
                if let Some(selected) = selected {
                    selected.resolve(&app, true, &input)?;
                    request.script = Some(selected.id);
                    request.revision = Some(selected.revision);
                    request.arguments = selected.overrides;
                }
                pad::open(request, input)
            } else {
                let input = LibraryInput::selected(input, Origin::Clipboard).ok_or(Error::Stale)?;
                open_ai(&app, app.conversations.stage(input), ready)
            };
            opened.then_some(()).ok_or(Error::Stale)?;
            accepted.await
        })))
    }

    pub fn execute(
        &self,
        op: &str,
        value: &str,
        english: bool,
        write: impl FnOnce(&str) -> Write,
    ) -> QuickEffect {
        use QuickEffect::*;
        if !matches!(
            op,
            "copy"
                | "pin"
                | "pinPaths"
                | "note"
                | "chooseAI"
                | "chooseScript"
                | "run"
                | "literal"
                | "rgb"
                | "qr"
                | "open"
                | "reveal"
        ) {
            return Platform;
        }
        let Some(app) = DesktopWorkspace::application() else {
            return Stale;
        };
        let Some(frame) = ClipboardFrame::get(self.frame) else {
            return Stale;
        };
        let Some(_) = frame.live() else {
            return Stale;
        };
        if !frame.complete || !frame.bubble_valid() {
            return Stale;
        }
        match op {
            "open" => frame
                .current_text()
                .map_or(Stale, |text| Open(text.trim().to_owned())),
            "reveal" => frame
                .file_paths()
                .and_then(|paths| paths.get(value.parse::<usize>().ok()?))
                .map_or(Stale, |path| Reveal(path.clone())),
            "pin" if frame.files.len() == 1 && frame.image.is_none() => {
                if frame.file_paths().is_some() {
                    Video
                } else {
                    Stale
                }
            }
            "pinPaths" | "pin"
                if frame.image.is_none() && (op == "pinPaths") != frame.files.is_empty() =>
            {
                use crate::workspace::jobs;
                let token = self.frame;
                let Ok(read) = self.text_job(op == "pinPaths") else {
                    return Stale;
                };
                let Some(runtime) = jobs::runtime() else {
                    return Stale;
                };
                let anchor = frame.transient.as_ref().map(|s| s.anchor());
                let (sender, mounted) = async_channel::bounded(1);
                if jobs::task(async move {
                    let success = async {
                        let input = runtime.spawn_blocking(read).await.ok()?.ok()?;
                        if !ClipboardFrame::is_current(token) || sender.is_closed() {
                            return None;
                        }
                        let app = DesktopWorkspace::application()?;
                        app.tasks.pin_at(input, anchor).ok()?.mounted().await.ok()
                    }
                    .await
                    .is_some();
                    let _ = sender.try_send(success);
                    Ok(())
                }) {
                    Pinning(mounted)
                } else {
                    Stale
                }
            }
            "chooseAI" => self.launch(&frame, Target::Ai, english).unwrap_or(Stale),
            "chooseScript" => self
                .launch(&frame, Target::Script(None), english)
                .unwrap_or(Stale),
            "run" => {
                let Some((true, selected)) = self.projection.selected(value) else {
                    return Stale;
                };
                self.launch(&frame, Target::Script(Some(selected)), english)
                    .unwrap_or(Stale)
            }
            "copy" if !self.original && frame.image.is_none() && frame.files.is_empty() => {
                let Some(text) = frame.current_text() else {
                    return Stale;
                };
                if frame.ephemeral {
                    return Copied(frame.copy_value(&app, text, write));
                }
                let owner = Uuid::from_bytes(frame.id).to_string().to_ascii_uppercase();
                let version = frame.version;
                let Ok(event) = frame.choice().map(|e| Uuid::parse_str(&e.id)).transpose() else {
                    return Stale;
                };
                Copied(app.copy_history(text, owner, version, event, write))
            }
            "note" => {
                let previous = self.save.borrow().clone();
                let Ok(save) = crate::notes::Save::submit(&app, previous.as_ref(), || {
                    frame
                        .selected_text(&app)
                        .ok_or(crate::workspace::tasks::Error::Stale)
                }) else {
                    return Stale;
                };
                self.save.replace(Some(save.clone()));
                Saving(save)
            }
            "qr" if frame.image.is_none() => self
                .text_job(!frame.files.is_empty())
                .map_or(Stale, |read| Qr(Box::new(read))),
            "literal" if !frame.files.is_empty() && frame.image.is_none() => self
                .text_job(true)
                .map_or(Stale, |read| CopyPaths(Box::new(read))),
            "literal" => frame
                .current_text()
                .map_or(Stale, |text| Copied(frame.copy_value(&app, text, write))),
            "rgb" => {
                let Some(text) = frame.current_text() else {
                    return Stale;
                };
                let color = suggest(text);
                if color.kind != Kind::Color {
                    return Stale;
                }
                let rgb = color.number;
                Copied(frame.copy_value(
                    &app,
                    &format!("rgb({}, {}, {})", rgb >> 16, rgb >> 8 & 255, rgb & 255),
                    write,
                ))
            }
            _ => Platform,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        input::archive::{Content, Details, load::peek, tests::setup},
        library::new_record_id,
        workspace::CatalogSession,
    };
    #[test]
    fn suggested_script_reports_worker_unavailable_and_rejects_a_replaced_menu() {
        use crate::{
            operations::{Reason, Status},
            workspace::jobs,
        };
        let (_folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _desktop = DesktopWorkspace::isolated(store.clone());
        let app = DesktopWorkspace::application().unwrap();
        app.editor();
        app.tasks.configure_worker(None);
        Projection::refresh_local();
        Content {
            text: r#"{"value":"test"}"#,
            ..Default::default()
        }
        .save(&store, new_record_id(), 1.)
        .unwrap();
        let observation = store
            .read(|db, _| db.clipboard_page("", "all", false, Default::default(), 1))
            .unwrap()[0];
        let frame = peek(catalog.token(), observation).unwrap();
        let token = frame.retain();
        let command = frame.toolbar(token, false);
        assert_eq!(command.menu().buttons(true)[0].title, "Format JSON");
        let start = || command.execute("run", "0", true, |_| panic!("unexpected copy"));
        let open = || {
            let QuickEffect::Opening(opening) = start() else {
                panic!("missing script launch");
            };
            opening
        };
        let runtime = jobs::runtime().unwrap();
        assert_eq!(
            runtime.block_on(open()),
            Err(Error::Rejected(Status::Forbidden(Reason::Scripts)))
        );
        let delayed = open();
        Projection::refresh_local();
        assert_eq!(runtime.block_on(delayed), Err(Error::Stale));
        assert!(matches!(start(), QuickEffect::Stale));
        assert!(!pad::has_windows() && !app.tasks.blocks_close());
        ClipboardFrame::retire(token);
    }

    #[test]
    fn video_pin_uses_one_checked_file_and_revalidates_after_loading() {
        use crate::{
            content::Representation, delivery::Outcome, operations::Delivery,
            pins::registry::managed as pins, recording::media::playback::Decode, workspace::jobs,
        };
        use andthen_core::{Point, Rect};
        use std::cell::Cell;
        thread_local! {static OPENS: Cell<usize> = const { Cell::new(0) };}
        let (folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _app = DesktopWorkspace::isolated(store.clone());
        let file = folder.0.join("movie.mp4");
        std::fs::write(&file, b"clip").unwrap();
        let path = file.to_str().unwrap();
        let queue = jobs::bind();
        let pump = || {
            while let Ok(job) = queue.try_recv() {
                jobs::drive(job).unwrap();
            }
        };
        pins::attach(pins::Host {
            screens: || {
                let rect = Rect::new(0., 0., 1200., 900.);
                vec![pins::Monitor::new("screen".into(), rect, rect)]
            },
            mouse: || Point::new(100., 200.),
            english: || true,
            checkpoint: |_| true,
            refresh: |_| {},
            open: |id| {
                OPENS.set(OPENS.get() + 1);
                if OPENS.get() == 1 {
                    return false;
                }
                pins::mounted(id);
                true
            },
        });
        assert!(pins::restore_workspace());
        let publish = |date| {
            Content {
                text: path,
                details: Details {
                    files: vec![path.into()],
                    ..Default::default()
                },
                ..Default::default()
            }
            .save(&store, new_record_id(), date)
            .unwrap()
        };
        let id = publish(1.);
        let key = Uuid::parse_str(&id).unwrap();
        let observation = store
            .read(|db, _| db.clipboard_page("", "all", false, Default::default(), 1))
            .unwrap()[0];
        assert_eq!(observation.entry, key.into_bytes());
        let frame = peek(catalog.token(), observation).unwrap();
        let token = frame.retain();
        let command = frame.toolbar(token, false);
        let pin = || {
            command.execute("pin", "", true, |_| {
                panic!("video pins never touch the pasteboard")
            })
        };
        let QuickEffect::Video = pin() else {
            panic!("expected a file handoff")
        };
        assert_eq!(frame.video_source(path), Some(Some(key)));
        assert_eq!(frame.video_source("another.mp4"), None);
        let QuickEffect::Qr(paths) = command.execute("qr", "", true, |_| panic!("unexpected copy"))
        else {
            panic!("missing path action")
        };
        let selection = std::thread::spawn(paths).join().unwrap().unwrap();
        let selected = selection.single().unwrap();
        assert_eq!(selected.representation(), Representation::FilePaths);
        assert_eq!(selected.event(), Some(Uuid::from_bytes(observation.event)));
        assert_eq!(selected.member(), Some(0));
        assert_eq!(selected.reference().version(), Some(1));
        assert_eq!(selected.text(), Some(path));
        let app = DesktopWorkspace::application().unwrap();
        let qr = crate::qr::Generation::start(app.tasks.clone(), selection, 512).unwrap();
        assert!(jobs::runtime().unwrap().block_on(qr.render()).is_some());
        let read = || {
            let (job, input) = std::thread::spawn(command.video_job(true).unwrap())
                .join()
                .unwrap()
                .unwrap();
            assert!(!input.single().unwrap().supports(Representation::Video));
            let checked = job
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
            (checked, input)
        };
        let (checked, input) = read();
        let receipt = command.pin_video(checked, input).unwrap();
        pump();
        assert_eq!(
            receipt.snapshot().unwrap().deliveries[0].outcome,
            Outcome::Failed
        );
        assert!(command.current());
        let [pending] = store
            .read(|db, _| db.pending_deliveries())
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(pending.op, Delivery::Pin);
        assert_eq!(pending.outcome, Outcome::Failed);
        assert_eq!(pending.materials.len(), 1);
        let material = &pending.materials[0];
        assert_eq!(material.representation, Representation::Video);
        assert_eq!(material.event, Some(Uuid::from_bytes(observation.event)));
        assert_eq!(material.member, Some(0));
        let app = DesktopWorkspace::application().unwrap();
        let retry = app
            .tasks
            .pending()
            .into_iter()
            .find(|p| p.retries_delivery(Delivery::Pin))
            .unwrap();
        app.tasks.retry(retry).unwrap();
        pump();
        jobs::runtime()
            .unwrap()
            .block_on(receipt.mounted())
            .unwrap();
        assert_eq!(receipt.snapshot().unwrap().deliveries[0].attempt, 2);
        assert_eq!(OPENS.get(), 2);
        assert!(
            store
                .read(|db, _| db.pending_deliveries())
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            app.pins.borrow().linked_count(&[key.into_bytes()].into()),
            1
        );
        let owner = app.pins.borrow().manager()[0].id.clone();
        assert_eq!(pins::movie(&owner).unwrap().path(), path);
        assert!(pins::remove(&owner));
        pump();

        // The shared panel starts from the very same Quick Look row.
        // Opening it leaves files untouched until the explicit video pick.
        use crate::operations::{Builtin, Devices, OperationId};
        let input = ClipboardFrame::selection_job(token).unwrap()().unwrap();
        let view = app.tasks.open(&[input]).unwrap();
        let mut picks = view.picks();
        assert_eq!(
            app.tasks
                .pick(&picks)
                .unwrap()
                .single()
                .unwrap()
                .representation(),
            Representation::Files
        );
        picks[0].representation = Some(Representation::Video);
        app.tasks.connect(Devices {
            video: Some(|path, seconds, _| {
                assert_eq!(std::fs::read(path).unwrap(), b"clip");
                Some((
                    Decode {
                        width: 256.,
                        height: 256.,
                        cover: crate::qr::Artwork::encode("frame", 256)
                            .unwrap()
                            .into_png()
                            .to_vec(),
                    },
                    seconds,
                ))
            }),
            clipboard_layout: crate::input::output::Layout::Mac,
            codes: None,
            copy_intent: || panic!("unexpected clipboard access"),
            write: |_, _, _| panic!("unexpected write"),
            recognize: |_, _, _| panic!("unexpected recognition"),
        });
        let input = app.tasks.review_video(&picks, 0).unwrap()().unwrap();
        let selected = input.single().unwrap();
        assert_eq!(selected.event(), Some(Uuid::from_bytes(observation.event)));
        assert_eq!(selected.member(), Some(0));
        let pin_choice = app
            .tasks
            .menu(&input)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::Pin))
            .unwrap();
        let receipt = app
            .tasks
            .invoke(Uuid::new_v4(), &pin_choice, Default::default())
            .unwrap();
        pump();
        jobs::runtime()
            .unwrap()
            .block_on(receipt.mounted())
            .unwrap();
        let owner = app.pins.borrow().manager()[0].id.clone();
        assert_eq!(pins::movie(&owner).unwrap().path(), path);
        assert!(pins::remove(&owner));
        pump();
        let (stale, input) = read();
        // Re-copying the same file only advances the timeline. Deleting the
        // row while the native decoder runs must revoke the handoff.
        assert_eq!(id, publish(2.));
        assert_eq!(frame.video_source(path), Some(Some(key)));
        CatalogSession::remove(catalog.token(), &[id]).unwrap();
        assert!(frame.video_source(path).is_none());
        assert!(command.pin_video(stale, input).is_none());
        assert_eq!(OPENS.get(), 3);
        assert!(matches!(pin(), QuickEffect::Stale));
        ClipboardFrame::retire(token);
        jobs::shutdown();
    }
}
