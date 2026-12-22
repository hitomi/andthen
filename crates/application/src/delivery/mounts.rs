//! The window owns its recovery copy. Delivery settles just the first frame.
//! A recovery write can be retried without access to another mount ticket.
use super::*;
use crate::{
    pins::registry::managed::Payload,
    workspace::{DesktopWorkspace, jobs},
};
use std::rc::Rc;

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
    pub(crate) fn pin_batch(self: &Rc<Self>, batch: Batch) -> Result<(), Error> {
        self.check_open()?;
        if batch.len() != 1 {
            return Err(Error::Invalid);
        }
        let reader = self.reader()?;
        let video = self.devices.get().and_then(|d| d.video);
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        let owner = self.clone();
        if !jobs::task(async move {
            let ready = rt
                .spawn_blocking(move || {
                    let transfer = batch.prepare(0)?;
                    let (value, source) = reader.pin_value(transfer.materials(), video)?;
                    Ok::<_, Error>((transfer, value, source))
                })
                .await;
            if let Ok(Ok((transfer, value, source))) = ready
                && DesktopWorkspace::application().is_some_and(|app| Rc::ptr_eq(&app.tasks, &owner))
                && let Ok(report) = transfer.mount(move |ack| value.mount(source, ack)).await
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

#[cfg(test)]
mod tests;
