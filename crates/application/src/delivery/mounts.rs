//! The window owns its recovery copy. Delivery settles just the first frame.
//! A recovery write can be retried without access to another mount ticket.
use super::*;
use crate::{
    pins::registry::managed::Payload,
    recording::media::playback::{File, Head},
    workspace::{DesktopWorkspace, jobs},
};
use std::rc::Rc;

// Keep the reviewed decoder identity and playhead for a failed mount's
// explicit retry. Only the delivery owner may carry this across attempts.
pub(super) struct PinContext {
    file: File,
    head: Head,
    source: Option<Uuid>,
    preview: Option<u64>,
}
impl PinContext {
    fn current(&self) -> bool {
        self.file.on_page()
            && self
                .preview
                .is_none_or(crate::input::ClipboardFrame::is_current)
    }

    fn payload(&self, selection: &Selection) -> Result<Payload, Error> {
        let [file] = selection
            .single()
            .and_then(Selected::files)
            .ok_or(Error::Invalid)?
        else {
            return Err(Error::Invalid);
        };
        if !self.file.matches(file) {
            return Err(Error::Stale);
        }
        Ok(Payload::Video(self.file.movie(self.head), self.file.size()))
    }
}
impl Reader {
    fn pin_value(
        &self,
        input: &Selection,
        video: Option<crate::recording::media::playback::FrameReader>,
    ) -> Result<(Payload, Option<Uuid>), Error> {
        let item = input.single().ok_or(Error::Invalid)?;
        let value = match item.representation() {
            Representation::PlainText | Representation::FilePaths | Representation::OcrText => {
                let text = item.text().ok_or(Error::Invalid)?;
                processors::Budget::default().text(text.len())?;
                Payload::Text(text.into())
            }
            Representation::RenderedImage => {
                let frame = self.frozen_render(input)?;
                let seal = media::checked_seal(&frame.pixels, frame.markup.as_deref())?
                    .filter(|m| !m.is_empty());
                Payload::Image(frame.pixels, seal)
            }
            Representation::Video => Payload::video(
                item.files()
                    .and_then(|files| files.first())
                    .ok_or(Error::Missing)?,
                video.ok_or(Error::Denied)?,
            )?,
            _ => return Err(Error::Invalid),
        };
        let source = (item.retention() == Retention::Library).then(|| item.reference().id());
        Ok((value, source))
    }
}

impl Tasks {
    pub(crate) fn pin_at(
        self: &Rc<Self>,
        selection: Selection,
        anchor: Option<andthen_core::Rect>,
    ) -> Result<Subscription, Error> {
        self.start_pin(selection, anchor, None, None)
    }
    pub(crate) fn pin_library(
        self: &Rc<Self>,
        selection: Selection,
        details: Option<crate::pages::delivery::LibraryPin>,
    ) -> Result<Subscription, Error> {
        self.start_pin(selection, None, details, None)
    }
    pub(crate) fn pin_reviewed(
        self: &Rc<Self>,
        selection: Selection,
        file: File,
        head: Head,
        source: Option<Uuid>,
        preview: Option<u64>,
    ) -> Result<Subscription, Error> {
        let context = Arc::new(PinContext {
            file,
            head,
            source,
            preview,
        });
        if !context.current() || !head.seconds.is_finite() || head.seconds < 0. {
            return Err(Error::Stale);
        }
        let selected = selection
            .single()
            .ok_or(Error::Invalid)?
            .clone()
            .restrict(Representation::Video)?;
        let selection = Selection::bound(vec![selected], vec![selection.source_position(0)])?;
        self.start_pin(selection, None, None, Some(context))
    }
    fn start_pin(
        self: &Rc<Self>,
        selection: Selection,
        anchor: Option<andthen_core::Rect>,
        details: Option<crate::pages::delivery::LibraryPin>,
        context: Option<Arc<PinContext>>,
    ) -> Result<Subscription, Error> {
        let source = self.bind(selection)?;
        let choice = self
            .menu(&source)
            .into_iter()
            .find(|c| c.offer.id == OperationId::Builtin(Builtin::Pin))
            .ok_or(Error::Missing)?;
        let batch = self.begin_delivery(Uuid::new_v4(), &choice, source, &self.capabilities())?;
        let subscription = self.subscribe(batch.id())?;
        self.mount_batch(batch, anchor, details, context)?;
        Ok(subscription)
    }
    pub(crate) fn pin_batch(self: &Rc<Self>, batch: Batch) -> Result<(), Error> {
        self.mount_batch(batch, None, None, None)
    }
    fn mount_batch(
        self: &Rc<Self>,
        batch: Batch,
        anchor: Option<andthen_core::Rect>,
        details: Option<crate::pages::delivery::LibraryPin>,
        context: Option<Arc<PinContext>>,
    ) -> Result<(), Error> {
        enum Mount {
            Selection(Payload, Option<Uuid>),
            Editable(crate::pages::delivery::Editable),
        }
        self.check_open()?;
        if batch.len() != 1 {
            return Err(Error::Invalid);
        }
        let (context, first_attempt) = {
            let plan = batch.plans[0].borrow();
            let (ticket, _) = plan.as_ref().ok_or(Error::Stale)?;
            let mut ledger = self.deliveries.borrow_mut();
            let item = ledger.items.get_mut(&ticket.key).ok_or(Error::Stale)?;
            if ticket.attempt == 1 && context.is_some() {
                item.mount = context;
            }
            (item.mount.clone(), ticket.attempt == 1)
        };
        let reader = self.reader()?;
        let video = self.devices.get().and_then(|d| d.video);
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        let owner = self.clone();
        if !jobs::task(async move {
            let verified = context.clone();
            let ready = rt
                .spawn_blocking(move || {
                    let transfer = batch.prepare(0)?;
                    let value = if let Some(verified) = verified {
                        verified
                            .payload(transfer.materials())
                            .map(|value| Mount::Selection(value, verified.source))
                    } else if let Some(details) = details {
                        details
                            .authorized(transfer.materials())
                            .map(Mount::Editable)
                            .map_err(|_| Error::Stale)
                    } else {
                        reader
                            .pin_value(transfer.materials(), video)
                            .map(|(value, source)| Mount::Selection(value, source))
                    };
                    Ok::<_, Error>((transfer, value))
                })
                .await;
            if let Ok(Ok((transfer, value))) = ready {
                let report = match value {
                    Ok(value)
                        if DesktopWorkspace::application()
                            .is_some_and(|app| Rc::ptr_eq(&app.tasks, &owner))
                            && (!first_attempt || context.as_ref().is_none_or(|c| c.current())) =>
                    {
                        transfer
                            .mount(move |ack| match value {
                                Mount::Selection(value, source) => value.mount(source, anchor, ack),
                                Mount::Editable(pin) => pin.mount(ack),
                            })
                            .await
                    }
                    // Preparation already recorded a durable intent. Rejecting
                    // before opening a window is a known, recordable failure.
                    _ => Ok(transfer.abandon()),
                };
                if let Ok(report) = report {
                    let _ = rt.spawn_blocking(move || report.settle()).await;
                }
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

#[cfg(test)]
mod tests;
