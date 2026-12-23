//! The two desktop surfaces issue the same commands. Capability discovery,
//! attachment of session handlers and consumption of tickets are local here.
use super::*;
use crate::{
    images::vision,
    input::output::{ClipboardWrite, CopyIntent, Write},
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
    pub write: fn(&Application, CopyIntent, ClipboardWrite<'_>) -> Write,
}

impl Tasks {
    pub fn connect(&self, devices: Devices) {
        self.devices.set(Some(devices))
    }
    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            scripts: self.worker.borrow().is_some(),
            library: self.writes.snapshot().valid(),
            barcode: self.devices.get().is_some_and(|d| d.codes.is_some()),
            ocr: self.devices.get().is_some(),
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
    /// Resolve a known command without building the list for a menu.
    pub fn action(&self, id: OperationId, input: &Selection) -> Option<Choice> {
        self.choice_for(id, input, self.capabilities_for(input))
    }
    pub fn preflight_choice(&self, choice: &Choice, values: &HashMap<String, String>) -> Status {
        let caps = self.capabilities_for(&choice.selection)(&choice.definition.operation);
        match self.bind_choice(choice, &choice.selection, values, &caps) {
            Ok(_) => Status::Ready,
            Err(Error::Rejected(status)) => status,
            Err(_) => Status::Forbidden(Reason::Stale),
        }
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
        let caps = self.capabilities_for(&choice.selection)(&choice.definition.operation);
        match self.submit(intent, choice, choice.selection.clone(), values, &caps)? {
            Submission::Compute(task) => self.queue(task, self.worker.borrow().clone()),
            Submission::Delivery(batch) => {
                let subscription = self.subscribe(batch.id())?;
                match choice.definition.implementation {
                    Implementation::Delivery(Delivery::Copy) => self.copy_batch(batch)?,
                    Implementation::Delivery(Delivery::Pin) => {
                        self.pin_batch(batch, &choice.selection)?
                    }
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
    pub(crate) fn generate(
        self: &Rc<Self>,
        mut session: Admission,
        render: impl FnOnce(
            &Admission,
            &media::transform::Pool,
        ) -> Result<(media::transform::Encoded, Option<f64>), Error>
        + Send
        + 'static,
    ) -> Result<(), Error> {
        let owner = self.clone();
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        jobs::task(async move {
            if let Ok(done) = rt
                .spawn_blocking(move || {
                    let pool =
                        media::transform::Pool::new(&session.0.content, session.0.cancel.clone());
                    let rendered = session.0.verify().and_then(|binding| {
                        let _handler = session.0.content.enter_handler()?;
                        let [item] = binding.selection().items() else {
                            return Err(Error::Invalid);
                        };
                        if !TEXT.contains(&item.representation())
                            && item.representation() != Representation::Video
                        {
                            return Err(Error::Denied);
                        }
                        let _loan = session
                            .0
                            .content
                            .reserve_pixels(item.text().map_or(0, str::len))?;
                        render(&session, &pool)
                    });
                    match rendered {
                        Ok((encoded, time)) => {
                            let pixels = encoded.png;
                            session.0.frame_seconds = time;
                            session.0.evaluate(
                                None,
                                Some(vec![processors::Produced::Image {
                                    input: processors::PixelSource::New,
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
