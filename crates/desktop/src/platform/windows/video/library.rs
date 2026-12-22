pub(crate) use super::super::recording::movie::frame;
use super::*;

use crate::playback;
use andthen_application::recording::media::playback::Access;
use std::{cell::RefCell, path::Path};

pub(crate) use super::Bound;
pub(in crate::platform::windows) use playback::close;
pub(crate) fn plane() -> Option<Entity<Plane>> {
    playback::plane()
}
#[derive(Default)]
pub(crate) struct Output(RefCell<Option<Engine>>);
impl Output {
    pub(crate) fn plane(&self) -> Option<Entity<Plane>> {
        self.0.borrow().as_ref().map(Engine::plane)
    }
    pub(crate) fn snapshot(&self) -> Sample {
        self.sample()
    }
    pub(crate) fn sample(&self) -> Sample {
        self.0
            .borrow()
            .as_ref()
            .map(Engine::sample)
            .unwrap_or_default()
    }
    pub(crate) fn open(
        &self,
        source: Bound,
        autoplay: bool,
        cx: &mut AsyncApp,
        event: impl FnMut(Result<Sample>, &mut AsyncApp) + 'static,
    ) -> Result<()> {
        self.0.replace(Some(Engine::open(
            source,
            Head::default(),
            autoplay,
            cx,
            event,
        )?));
        Ok(())
    }
    pub(crate) fn control(&self, action: Action) {
        if let Some(e) = self.0.borrow().as_ref() {
            e.control(action)
        }
    }
    pub(crate) fn stop(&self) {
        self.0.take();
    }
}
pub(crate) async fn review(job: Job, cx: &mut AsyncApp) -> Result<Checked> {
    inspect(job, cx).await
}
pub(crate) async fn bind(job: Job, cx: &mut AsyncApp) -> Result<Bound> {
    check(job, cx).await
}
pub(crate) fn deliver(destination: Access, file: File, cx: &mut AsyncApp) {
    let path = Path::new(file.path());
    if destination == Access::Reveal {
        cx.update(|cx| cx.reveal_path(path))
    } else if supported(file.path()) {
        cx.update(|cx| cx.open_with_system(path))
    } else {
        cx.update(|cx| crate::feedback::show(unavailable().into(), cx))
    }
}
pub(crate) struct Picked {
    pub path: String,
}
pub(crate) async fn pick(_: bool, _: &mut AsyncApp) -> Result<Option<Picked>> {
    let Some(file) = rfd::AsyncFileDialog::new()
        .add_filter(label("视频", "Video"), TYPES)
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let path = file
        .path()
        .to_str()
        .filter(|p| supported(p))
        .ok_or_else(unavailable)?;
    Ok(Some(Picked {
        path: path.to_string(),
    }))
}
const TYPES: &[&str] = &["mp4", "mov", "m4v", "avi", "mkv", "wmv", "webm"];
pub(crate) fn supported(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| TYPES.iter().any(|ext| ext.eq_ignore_ascii_case(s)))
}
