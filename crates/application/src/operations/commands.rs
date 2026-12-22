//! The two desktop surfaces issue the same commands. Capability discovery,
//! attachment of session handlers and consumption of tickets are local here.
use super::*;
use crate::{
    images::vision,
    input::{
        monitor::NativeSnapshot,
        output::{CopyIntent, Write},
    },
    workspace::{Application, jobs},
};
use std::rc::Rc;

use crate::images::recognition::CodeReader;
#[derive(Clone, Copy)]
pub struct Devices {
    pub video: Option<crate::recording::media::playback::FrameReader>,
    pub clipboard_layout: crate::input::output::Layout,
    pub codes: Option<CodeReader>,
    pub recognize: vision::Reader,
    pub copy_intent: fn() -> CopyIntent,
    pub write: fn(&Application, CopyIntent, &[NativeSnapshot]) -> Write,
}

impl Tasks {
    pub fn connect(&self, devices: Devices) {
        self.devices.set(Some(devices))
    }
    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            scripts: self.worker.borrow().is_some(),
            library: self.writes.snapshot().valid(),
            barcode: self.devices.get().is_some_and(|d| d.codes.is_some())
                && self.recognition_grant().valid(),
            ocr: self.devices.get().is_some() && self.recognition_grant().valid(),
            clipboard_write: self.devices.get().is_some(),
            plain_text_only: self.devices.get().is_some_and(|device| {
                device.clipboard_layout == crate::input::output::Layout::Windows
            }),
            clipboard_read: self.devices.get().is_some(),
            editor: self.editor.get().is_some(),
            export_target: self.devices.get().is_some(),
            video: self.devices.get().and_then(|d| d.video).is_some(),
            pin: crate::pins::registry::managed::available(),
            ..Default::default()
        }
    }

    fn capabilities_for(&self, selection: &Selection) -> impl Fn(&Operation) -> Capabilities {
        let mut base = self.capabilities();
        base.clipboard_write = self
            .devices
            .get()
            .is_some_and(|device| device.clipboard_layout.supports(selection));
        crate::ai::actions::capabilities(base)
    }
    pub fn menu(&self, selection: &Selection) -> Vec<Choice> {
        self.offers(selection, self.capabilities_for(selection))
    }
    pub fn invoke(
        self: &Rc<Self>,
        intent: Uuid,
        choice: &Choice,
        values: HashMap<String, String>,
    ) -> Result<Subscription, Error> {
        self.invoke_at(intent, choice, values, None)
    }
    pub fn invoke_at(
        self: &Rc<Self>,
        intent: Uuid,
        choice: &Choice,
        values: HashMap<String, String>,
        folder: Option<crate::delivery::ExportFolder>,
    ) -> Result<Subscription, Error> {
        use catalog::Implementation;
        if choice.needs_folder() != folder.is_some() {
            return Err(Error::Denied);
        }
        if !choice.applies_to(&choice.selection) {
            return Err(Error::Stale);
        }
        if choice.uses().is_none() {
            return Err(Error::Rejected(choice.offer.status.clone()));
        }
        let caps = self.capabilities_for(&choice.selection)(&choice.definition.operation);
        match self.submit(intent, choice, choice.selection.clone(), values, &caps)? {
            Submission::Compute(task) => self.queue(task, self.worker.borrow().clone()),
            Submission::Delivery(batch) => {
                let subscription = self.subscribe(batch.id())?;
                match choice.definition.implementation {
                    Implementation::Delivery(Delivery::Copy) => self.copy_batch(batch)?,
                    Implementation::Delivery(Delivery::Pin) => self.pin_batch(batch)?,
                    Implementation::Delivery(Delivery::Export) => {
                        self.export_batch(batch, folder.ok_or(Error::Denied)?)?
                    }
                    _ => return Err(Error::Denied),
                }
                Ok(subscription)
            }
            Submission::Interactive(session) => {
                let Implementation::Interactive(start) = choice.definition.implementation else {
                    return Err(Error::Invalid);
                };
                let subscription = self.subscribe(session.id())?;
                start(self, session)?;
                Ok(subscription)
            }
        }
    }
    pub fn resume(self: &Rc<Self>, item: Pending) -> Result<Option<Subscription>, Error> {
        self.resume_at(item, None)
    }
    pub fn resume_at(
        self: &Rc<Self>,
        item: Pending,
        folder: Option<crate::delivery::ExportFolder>,
    ) -> Result<Option<Subscription>, Error> {
        if item.needs_folder() != folder.is_some() {
            return Err(Error::Denied);
        }
        match item.kind() {
            PendingKind::Delivery(Delivery::Export) => {
                let batch = self.retry_delivery(item, &self.capabilities())?;
                self.export_batch(batch, folder.ok_or(Error::Denied)?)?;
                Ok(None)
            }
            PendingKind::Delivery(Delivery::Pin) => {
                let batch = self.retry_delivery(item, &self.capabilities())?;
                self.pin_batch(batch)?;
                Ok(None)
            }
            PendingKind::Delivery(Delivery::Copy) => {
                if self.devices.get().is_none() {
                    return Err(Error::Denied);
                }
                let batch = self.retry_delivery(item, &self.capabilities())?;
                self.copy_batch(batch)?;
                Ok(None)
            }
            _ => self.retry(item),
        }
    }
    pub(crate) fn generate(
        self: &Rc<Self>,
        mut session: Admission,
        render: impl FnOnce(&Admission) -> Result<(Arc<[u8]>, Option<f64>), Error> + Send + 'static,
    ) -> Result<(), Error> {
        let owner = self.clone();
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        jobs::task(async move {
            if let Ok(done) = rt
                .spawn_blocking(move || {
                    let rendered = session.0.verify().and_then(|_| render(&session)).and_then(
                        |(pixels, time)| {
                            media::checked_seal(&pixels, None)?;
                            Ok((pixels, time))
                        },
                    );
                    match rendered {
                        Ok((pixels, time)) => {
                            session.0.frame_seconds = time;
                            session.0.evaluate(
                                None,
                                Some(vec![processors::Produced::Image {
                                    input: None,
                                    seal: None,
                                    pixels,
                                }]),
                            )
                        }
                        Err(e) => session.fail(e),
                    }
                })
                .await
            {
                let _ = owner.finish(done);
            }
            owner.drain();
            owner.refresh();
            Ok(())
        })
        .then_some(())
        .ok_or(Error::Retired)
    }
}
