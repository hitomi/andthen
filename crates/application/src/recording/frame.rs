use crate::{
    content::Selected,
    operations::execution::Admission,
    workspace::tasks::{Error, Tasks},
};
use std::rc::Rc;
impl Tasks {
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
