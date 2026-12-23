use super::*;
use crate::{
    delivery,
    input::{monitor::NativeSnapshot, output::Write},
    workspace::{Application, DesktopWorkspace},
};

fn outcome(result: Write) -> Outcome {
    match result {
        Write::Published { .. } => Outcome::Confirmed,
        Write::Unknown(_) => Outcome::Unknown,
        _ => Outcome::Failed,
    }
}

impl Tasks {
    /// An explicit copy or paste owns a live writer (and, for paste, a
    /// captured target). Apply the same representation and device rules to
    /// history, capture, library, shortcuts and authorized incoming content.
    fn writer_capabilities(&self, operation: Builtin, source: &Selection) -> Capabilities {
        let mut caps = self.capabilities();
        caps.clipboard_write = self
            .devices
            .get()
            .is_none_or(|d| d.clipboard_layout.supports(source));
        caps.paste_target = operation == Builtin::Paste;
        caps
    }

    pub(crate) fn reserve_clipboard(
        &self,
        intent: Uuid,
        operation: Builtin,
        source: Selection,
    ) -> Result<Batch, Error> {
        if !matches!(operation, Builtin::Copy | Builtin::Paste) {
            return Err(Error::Denied);
        }
        let caps = self.writer_capabilities(operation, &source);
        let choice = self
            .choice_for(OperationId::Builtin(operation), &source, |_| caps)
            .ok_or(Error::Denied)?;
        let batch = self.begin_delivery(intent, &choice, source, &caps)?;
        self.release(batch.id());
        Ok(batch)
    }

    pub(crate) async fn prepare_copy(&self, input: Selection) -> Result<Transfer, Error> {
        let batch = self.reserve_clipboard(Uuid::new_v4(), Builtin::Copy, input)?;
        jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || batch.prepare(0))
            .await
            .map_err(|_| Error::Retired)?
    }

    pub(crate) fn copy_batch(self: &Rc<Self>, batch: Batch) -> Result<(), Error> {
        let device = self.devices.get().ok_or(Error::Denied)?;
        let intent = (device.copy_intent)();
        let access = self.history_access();
        let reader = self.reader()?;
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        let owner = self.clone();
        if !jobs::task(async move {
            let ready = rt
                .spawn_blocking(move || {
                    let transfer = batch.prepare(0)?;
                    let items = reader.native_items(transfer.materials())?;
                    let recordable = transfer.recordable();
                    Ok::<_, Error>((transfer, items, recordable))
                })
                .await;
            if let Ok(Ok((transfer, items, recordable))) = ready
                && let Some(app) = DesktopWorkspace::application()
                && Rc::ptr_eq(&app.tasks, &owner)
                && let Ok((_, report)) = transfer.dispatch_many(|_, selected| {
                    let result = app.copy_materials(recordable, access, selected, items, |items| {
                        (device.write)(&app, intent, items)
                    });
                    ((), outcome(result))
                })
            {
                let _ = rt.spawn_blocking(move || report.settle()).await;
            }
            owner.drain();
            owner.refresh();
            Ok(())
        }) {
            self.drain();
            return Err(Error::Retired);
        }
        Ok(())
    }
}
impl Reader {
    /// Resolve exactly the ordered representations admitted for one board
    /// operation. A replay has the same aggregate budget as a new copy.
    pub(crate) fn native_items(&self, selection: &Selection) -> Result<Vec<NativeSnapshot>, Error> {
        let mut budget = processors::Budget::default();
        let mut items = Vec::new();
        for selected in selection.items() {
            if let Some(text) = selected.text() {
                budget.text(text.len())?;
            }
            if let Some(rich) = selected.rich() {
                budget.text(rich.len())?;
            }
            let material = native(self, selected)?;
            match &material {
                NativeSnapshot::Image { data, .. } => budget.image(data.len())?,
                NativeSnapshot::Files { paths, .. } => {
                    for path in paths {
                        budget.text(path.len())?
                    }
                }
                NativeSnapshot::Group(_) => return Err(Error::Invalid),
                NativeSnapshot::Text { .. } => (),
            }
            items.push(material);
        }
        Ok(items)
    }
}

type SafeFrame = (Vec<u8>, Option<Arc<[u8]>>);
pub(crate) fn safe_frame(frame: media::Rendered) -> Result<SafeFrame, Error> {
    let masks =
        media::checked_seal(&frame.pixels, frame.markup.as_deref())?.filter(|m| !m.is_empty());
    Ok((frame.pixels.to_vec(), masks))
}
fn native(reader: &Reader, item: &Selected) -> Result<NativeSnapshot, Error> {
    Ok(match item.representation() {
        Representation::PlainText | Representation::FilePaths | Representation::OcrText => {
            NativeSnapshot::plain(item.text().ok_or(Error::Invalid)?.into())
        }
        Representation::RichText => {
            let formats =
                plist::Value::from_reader(std::io::Cursor::new(item.rich().ok_or(Error::Invalid)?))
                    .ok()
                    .and_then(plist::Value::into_dictionary)
                    .ok_or(Error::Invalid)?;
            let bytes = |key: &str| {
                formats
                    .get(key)
                    .and_then(|data| data.as_data())
                    .map(Vec::from)
            };
            NativeSnapshot::Text {
                text: item.text().ok_or(Error::Invalid)?.into(),
                rtf: bytes("public.rtf"),
                html: bytes("public.html"),
            }
        }
        Representation::RenderedImage => {
            let (pixels, _) = safe_frame(reader.frozen_render(&item.clone().into())?)?;
            NativeSnapshot::image(Arc::new(pixels), crate::local::preview_bytes)
        }
        Representation::Files | Representation::Video => NativeSnapshot::Files {
            paths: item
                .files()
                .ok_or(Error::Invalid)?
                .iter()
                .map(|f| f.path.to_str().map(String::from).ok_or(Error::Invalid))
                .collect::<Result<Vec<_>, _>>()?,
            describe: |_| None,
        },
        _ => return Err(Error::Denied),
    })
}

pub(crate) struct CaptureCopy {
    transfer: delivery::Transfer,
    snapshot: NativeSnapshot,
    access: WriteSnapshot,
}
impl Tasks {
    /// A pending publication and a saved revision both own a copy intent.
    pub(crate) fn capture_batch(
        &self,
        source: Selection,
        intent: Uuid,
        retry: bool,
    ) -> Result<Batch, Error> {
        if source
            .single()
            .is_none_or(|s| s.representation() != Representation::RenderedImage)
        {
            return Err(Error::Invalid);
        }
        let batch = if retry {
            let pending = self
                .pending()
                .into_iter()
                .find(|item| {
                    item.delivery(self)
                        .is_ok_and(|(key, _)| key.intent == intent)
                })
                .ok_or(Error::Stale)?;
            self.retry_delivery(pending, &self.writer_capabilities(Builtin::Copy, &source))?
        } else {
            self.reserve_clipboard(intent, Builtin::Copy, source)?
        };
        Ok(batch)
    }
}

impl Batch {
    pub(crate) async fn prepare_capture(
        self,
        access: WriteSnapshot,
        pixels: Arc<[u8]>,
        preview: impl Fn(&[u8]) -> Option<(String, Vec<u8>)> + Send + Sync + 'static,
    ) -> Result<CaptureCopy, Error> {
        jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || {
                let transfer = self.prepare_with(0, Some(&pixels))?;
                if !transfer.recordable() {
                    return Err(Error::Denied);
                }
                Ok(CaptureCopy {
                    transfer,
                    snapshot: NativeSnapshot::image(Arc::new(pixels.to_vec()), preview),
                    access,
                })
            })
            .await
            .map_err(|_| Error::Retired)?
    }
}
impl CaptureCopy {
    pub(crate) fn send(
        self,
        write: impl FnOnce(&Application, crate::input::output::ClipboardWrite<'_>) -> Write,
    ) -> Result<(delivery::Outcome, delivery::Report), Error> {
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        self.transfer.dispatch_many(|_, items| {
            let result =
                app.copy_materials(true, self.access, items, vec![self.snapshot], |snapshots| {
                    write(&app, snapshots)
                });
            let fact = outcome(result);
            (fact, fact)
        })
    }
}
