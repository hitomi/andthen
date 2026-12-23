use crate::{
    content::{Permission, Pick, Representation, Selected, Selection},
    operations::{Reason, Status, execution::Admission},
    workspace::tasks::{Error, Tasks},
};
use std::rc::Rc;
impl Tasks {
    /// A file becomes an explicit video input only after the decoder has
    /// read a frame from the exact file behind this pick. Keep its issued
    /// event, member and use restrictions for subsequent operations.
    pub fn review_video(
        &self,
        positions: &[Pick],
        index: usize,
    ) -> Result<impl FnOnce() -> Result<Selection, Error> + Send + use<>, Error> {
        let reader = self.reader()?;
        let read = self
            .devices
            .get()
            .and_then(|d| d.video)
            .ok_or(Error::Rejected(Status::Unavailable(Reason::Video)))?;
        let input = self.pick(positions)?;
        Ok(move || {
            let item = input.items().get(index).ok_or(Error::Invalid)?;
            if item.restriction() != Some(Representation::Video) {
                return Err(Error::Invalid);
            }
            let [file] = item.files().ok_or(Error::Invalid)? else {
                return Err(Error::Invalid);
            };
            let check = || {
                reader.check()?;
                reader.content.check(&reader.live, &input)?;
                if !item.current() || !item.allows(Permission::Process) {
                    return Err(Error::Denied);
                }
                Ok(())
            };
            check()?;
            super::media::playback::frame(file, 0., |path, seconds, remaining| {
                (item.current() && item.allows(Permission::Process) && reader.check().is_ok())
                    .then(|| read(path, seconds, remaining))
                    .flatten()
            })?;
            check()?;
            Ok(input)
        })
    }

    pub(crate) fn extract_frame(self: &Rc<Self>, session: Admission) -> Result<(), Error> {
        let read = self
            .devices
            .get()
            .and_then(|devices| devices.video)
            .ok_or(Error::Denied)?;
        self.generate(session, move |job, pool| {
            let seconds = job
                .parameter("seconds")?
                .parse::<f64>()
                .map_err(|_| Error::Invalid)?;
            if !seconds.is_finite() || seconds < 0. {
                return Err(Error::Invalid);
            }
            let [file] = job
                .selection()
                .single()
                .and_then(Selected::files)
                .ok_or(Error::Invalid)?
            else {
                return Err(Error::Invalid);
            };
            let (pixels, actual) =
                crate::recording::media::playback::extract_frame(file, seconds, read)?;
            Ok((pool.video_frame(pixels)?, Some(actual)))
        })
    }
}
