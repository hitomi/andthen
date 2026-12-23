use crate::{
    content::{Permission, Selected},
    delivery::clipboard::safe_frame,
    images::vision,
    operations::execution::Admission,
    workspace::{
        jobs,
        tasks::{Error, State, Tasks},
    },
};
use std::{
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};
type Observations = Result<Vec<Arc<str>>, vision::Failure>;
pub type CodeReader =
    fn(Arc<[u8]>, Option<Arc<[u8]>>, Box<dyn FnOnce(Observations)>) -> vision::Cancel;
#[cfg(test)]
thread_local! {
    pub(crate) static AFTER_RENDER: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

fn authorized(session: &Admission) -> bool {
    !session.cancelled()
        && session.selection().allows(Permission::Process)
        && session
            .selection()
            .items()
            .iter()
            .all(Selected::recognition_allowed)
}

impl Tasks {
    pub(crate) fn start_ocr(self: &Rc<Self>, session: Admission) -> Result<(), Error> {
        self.recognize(session, None)
    }
    pub(crate) fn start_codes(self: &Rc<Self>, session: Admission) -> Result<(), Error> {
        let codes = self
            .devices
            .get()
            .and_then(|d| d.codes)
            .ok_or(Error::Denied)?;
        self.recognize(session, Some(codes))
    }
    fn recognize(
        self: &Rc<Self>,
        session: Admission,
        codes: Option<CodeReader>,
    ) -> Result<(), Error> {
        let owner = self.clone();
        let rt = jobs::runtime().ok_or(Error::Retired)?;
        let input = session.selection().clone();
        let reader = self.reader()?;
        let device = self.devices.get().ok_or(Error::Denied)?;
        if !jobs::task(async move {
            let Ok((session, verified)) = rt
                .spawn_blocking(move || {
                    let verified = session.0.verify().map(|_| ());
                    (session, verified)
                })
                .await
            else {
                owner.drain();
                return Ok(());
            };
            if let Err(e) = verified {
                let _ = owner.finish(session.fail(e));
                owner.refresh();
                return Ok(());
            }
            let image = rt
                .spawn_blocking(move || safe_frame(reader.frozen_render(&input)?))
                .await;
            #[cfg(test)]
            if let Ok(Ok(_)) = &image
                && let Some(after) = AFTER_RENDER.take()
            {
                after();
            }
            match image {
                Ok(Ok((pixels, seal)))
                    if authorized(&session) && owner.active.load(Ordering::Acquire) =>
                {
                    let id = session.id();
                    let current = owner.clone();

                    let done = move |items| current.receive_recognition(session, items);
                    let cancel = if let Some(read) = codes {
                        read(pixels.into(), seal, Box::new(done))
                    } else {
                        (device.recognize)(
                            pixels,
                            seal,
                            Box::new(move |outcome| {
                                done(outcome.map(|text| {
                                    if text.is_empty() {
                                        vec![]
                                    } else {
                                        vec![Arc::<str>::from(text.as_ref())]
                                    }
                                }))
                            }),
                        )
                    };
                    let mut entries = owner.executions.borrow_mut();
                    if let Some(entry) = entries.get_mut(&id)
                        && matches!(entry.state, State::Running)
                        && !entry.cancel.cancelled()
                    {
                        entry.device_cancel = Some(cancel);
                    } else {
                        drop(entries);
                        cancel();
                    }
                }
                Ok(Err(error)) => {
                    let _ = owner.finish(session.fail(error));
                }
                Ok(Ok(_)) => {
                    let _ = owner.finish(session.fail(Error::Denied));
                }
                Err(_) => {
                    let _ = owner.finish(session.fail(Error::Invalid));
                }
            }
            owner.refresh();
            Ok(())
        }) {
            self.drain();
            return Err(Error::Retired);
        }
        Ok(())
    }

    fn receive_recognition(self: &Rc<Self>, session: Admission, values: Observations) {
        if let Some(entry) = self.executions.borrow_mut().get_mut(&session.id()) {
            entry.device_cancel.take();
        }
        let Some(rt) = jobs::runtime() else { return };
        let owner = self.clone();
        if !authorized(&session) {
            let _ = self.finish(session.fail(Error::Denied));
            self.refresh();
            return;
        }
        jobs::task(async move {
            let result = rt
                .spawn_blocking(move || match values {
                    Ok(texts) => session.publish_texts(texts),
                    Err(_) => session.fail(Error::Invalid),
                })
                .await;
            if let Ok(completion) = result {
                let _ = owner.finish(completion);
            }
            owner.refresh();
            Ok(())
        });
    }
}
