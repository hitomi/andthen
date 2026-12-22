//! The preview owns a lease, not a second copy of a record or an action list.
//! The same handoff handles a history detail and a stored page of Quick Look.
use super::load::ClipboardFrame;
use crate::{
    ai::{
        presenter,
        session::{LibraryInput, Origin},
    },
    editor::{menu::Projection, pad},
    input::output::{Receipt, Write},
    workspace::DesktopWorkspace,
};
use andthen_core::intelligence::{Kind, suggest};
use uuid::Uuid;

pub struct QuickCommand {
    save: std::cell::RefCell<Option<crate::notes::Save>>,
    frame: u64,
    projection: Projection,
    original: bool,
}

pub enum QuickEffect {
    /// Requires original-format paste, file manager, image processing or focus.
    Platform,
    Stale,
    Pinning(async_channel::Receiver<bool>),
    Opening(async_channel::Receiver<()>),
    Saving(crate::notes::Save),
    Copied(Receipt),
    Qr(crate::content::Selection),
    Open(String),
    Reveal(String),
    Video(std::sync::Arc<ClipboardFrame>),
}

impl ClipboardFrame {
    /// A raw path is never promoted to ordinary text until the explicit
    /// path command. No image data is materialized by this accessor.
    fn file_paths(&self) -> Option<&[String]> {
        if !self.complete || self.files.is_empty() || self.image.is_some() {
            return None;
        }
        if self.ephemeral {
            self.live()?;
            return Some(self.files.as_slice());
        }
        let key = Uuid::from_bytes(self.id).to_string().to_ascii_uppercase();
        self.live()?
            .read(|db, _| db.is_current_delivery(&key, self.version, "clipboard"))
            .ok()?
            .then_some(self.files.as_slice())
    }
    pub(crate) fn video_source(&self, path: &str) -> Option<Option<Uuid>> {
        let [file] = self.file_paths()? else {
            return None;
        };
        (path == file).then(|| (!self.ephemeral).then(|| Uuid::from_bytes(self.id)))
    }

    fn text_or_paths(&self) -> Option<String> {
        if !self.complete || self.image.is_some() {
            return None;
        }
        if self.files.is_empty() {
            return self.current_text().map(str::to_owned);
        }
        self.file_paths().map(|paths| paths.join("\n"))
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
            return app.copy_temporary(text, write);
        }
        app.copy_output(text, write)
    }

    pub fn toolbar(&self, token: u64, original: bool) -> QuickCommand {
        let projection = if self.files.is_empty() {
            if self.image.is_some() {
                Projection::preview_for(2, None)
            } else {
                let id = Uuid::from_bytes(self.suggestion().script);
                Projection::preview_for(1, (!id.is_nil()).then_some(id))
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
        impl FnOnce() -> Result<crate::recording::media::playback::Job, crate::workspace::tasks::Error>
        + Send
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
            crate::recording::media::playback::Job::selected(file, en)
        })
    }
    pub fn current(&self) -> bool {
        ClipboardFrame::is_current(self.frame)
    }
    pub fn menu(&self) -> Projection {
        self.projection
    }

    fn launch(&self, source: &ClipboardFrame, script: bool, en: bool) -> Option<QuickEffect> {
        let app = DesktopWorkspace::application()?;
        if script {
            let (ready, mounted) = async_channel::bounded(1);
            let request = pad::Request {
                mounted: Some(ready),
                ..Default::default()
            };
            if source.ephemeral || !source.files.is_empty() {
                let origin = if source
                    .transient
                    .as_ref()
                    .is_some_and(|t| !t.peek && !t.special)
                {
                    crate::content::Origin::Selection
                } else {
                    crate::content::Origin::Clipboard
                };
                let input = app.tasks.temporary(source.text_or_paths()?, origin);
                presenter::dismiss();
                return pad::open(request, input).then_some(QuickEffect::Opening(mounted));
            }
            if source.image.is_some() {
                return None;
            }
            let reader = app.tasks.reader().ok()?;
            let (record, version) = (Uuid::from_bytes(source.id), source.version);
            let event = source
                .choice()
                .map(|e| Uuid::parse_str(&e.id))
                .transpose()
                .ok()?;
            let token = self.frame;
            let text = source.text.clone();
            let owner = std::rc::Rc::downgrade(&app);
            let runtime = crate::workspace::jobs::runtime()?;
            return crate::workspace::jobs::task(async move {
                let stale = || crate::workspace::tasks::Error::Stale.message(en);
                let input = runtime
                    .spawn_blocking(move || reader.stored_text(record, version, event, &text))
                    .await
                    .map_err(|_| stale())?
                    .map_err(|err| err.message(en))?;
                let app = owner.upgrade().ok_or_else(stale)?;
                if !DesktopWorkspace::application()
                    .is_some_and(|current| std::rc::Rc::ptr_eq(&current, &app))
                {
                    return Err(stale());
                }
                if request
                    .mounted
                    .as_ref()
                    .is_some_and(|ready| ready.is_closed())
                    || !ClipboardFrame::get(token).is_some_and(|frame| frame.bubble_valid())
                {
                    return Err(stale());
                }
                presenter::dismiss();
                pad::open(request, input).then_some(()).ok_or_else(stale)
            })
            .then_some(QuickEffect::Opening(mounted));
        }
        let ticket = if source.files.is_empty() {
            source.stage(en)?
        } else {
            app.conversations.stage(LibraryInput {
                origin: Origin::Clipboard,
                text: Some(source.text_or_paths()?),
                ..Default::default()
            })
        };
        pad::dismiss_tips();
        let (ready, mounted) = async_channel::bounded(1);
        if presenter::open_observed(
            ticket,
            None,
            None,
            source.transient.as_ref().is_none_or(|t| t.peek),
            ready,
        ) {
            Some(QuickEffect::Opening(mounted))
        } else {
            app.conversations.take_images(ticket);
            None
        }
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
                    Video(frame)
                } else {
                    Stale
                }
            }
            "pinPaths" | "pin"
                if frame.image.is_none() && (op == "pinPaths") != frame.files.is_empty() =>
            {
                let Some(text) = frame.text_or_paths() else {
                    return Stale;
                };
                let (sender, mounted) = async_channel::bounded(1);
                if crate::pins::registry::managed::pin_text_observed(
                    text.into(),
                    (!frame.ephemeral).then(|| Uuid::from_bytes(frame.id)),
                    frame.transient.as_ref().map(|source| source.anchor()),
                    Box::new(move |ok| {
                        let _ = sender.try_send(ok);
                    }),
                ) {
                    Pinning(mounted)
                } else {
                    Stale
                }
            }
            "chooseAI" | "chooseScript" => self
                .launch(&frame, op == "chooseScript", english)
                .unwrap_or(Stale),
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
            "qr" if frame.image.is_none() => frame
                .selected_text(&app)
                .or_else(|| {
                    let paths = frame.file_paths()?;
                    Some(
                        app.tasks
                            .temporary(paths.join("\n"), crate::content::Origin::Clipboard),
                    )
                })
                .map_or(Stale, Qr),
            "literal" => frame
                .text_or_paths()
                .map_or(Stale, |text| Copied(frame.copy_value(&app, &text, write))),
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
    fn video_pin_uses_one_checked_file_and_revalidates_after_loading() {
        let (_folder, store) = setup();
        let catalog = CatalogSession::new(store.clone());
        let _app = DesktopWorkspace::isolated(store.clone());
        let path = "movie.mp4";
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
        let frame = peek(catalog.token(), key.into_bytes()).unwrap();
        let token = frame.retain();
        let command = frame.toolbar(token, false);
        let pin = || {
            command.execute("pin", "", true, |_| {
                panic!("video pins never touch the pasteboard")
            })
        };
        let QuickEffect::Video(movie) = pin() else {
            panic!("expected a file handoff")
        };
        assert_eq!(movie.video_source(path), Some(Some(key)));
        assert_eq!(movie.video_source("another.mp4"), None);
        // Re-copying the same file only advances the timeline. Deleting the
        // row while the native decoder runs must revoke the handoff.
        assert_eq!(id, publish(2.));
        assert_eq!(movie.video_source(path), Some(Some(key)));
        CatalogSession::remove(catalog.token(), &[id]).unwrap();
        assert!(movie.video_source(path).is_none());
        assert!(matches!(pin(), QuickEffect::Stale));
        ClipboardFrame::retire(token);
    }
}
