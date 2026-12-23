//! Editing a retained composite starts a fresh document. The only base
//! material in this session is the visible image and its projected masks.
use super::*;
use crate::{
    markup::{
        Artwork,
        portable::{Restored, StampFn},
    },
    workspace::jobs,
};
use andthen_core::{Point, Rect};
use andthen_storage::content::TransformSource;
use std::rc::Rc;

pub struct Edit {
    owner: Rc<Tasks>,
    request: Option<Admission>,
    document: Artwork,
    base: image::RgbaImage,
}

#[derive(Clone, Copy)]
pub struct EditorPort {
    pub measure: fn(&str, Point, f64, bool) -> Rect,
    pub open: fn(Edit) -> bool,
}
impl Tasks {
    pub fn install_editor(&self, editor: EditorPort) {
        self.editor.set(Some(editor))
    }
    pub(crate) async fn edit_render(
        self: &Rc<Self>,
        session: Admission,
        measure: fn(&str, Point, f64, bool) -> Rect,
    ) -> Result<Edit, Error> {
        let reader = self.reader()?;
        let (request, base, restored) = jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || {
                let proof = session.0.verify()?;
                let frame = reader.content.borrow(&reader.live, &proof, 0)?;
                let frame = frame.rendered().ok_or(Error::Invalid)?;
                let seal =
                    checked_seal(&frame.pixels, frame.markup.as_deref())?.filter(|s| !s.is_empty());
                let base = crate::local::decode(&frame.pixels)
                    .map_err(|_| Error::Invalid)?
                    .into_rgba8();
                let restored = Restored::decode(base.width(), base.height(), seal.as_deref())
                    .ok_or(Error::Denied)?;
                Ok::<_, Error>((session, base, restored))
            })
            .await
            .map_err(|_| Error::Invalid)??;
        if request.cancelled() || !request.selection().valid() {
            return Err(Error::Stale);
        }
        Ok(Edit {
            owner: self.clone(),
            request: Some(request),
            document: restored.artwork(measure),
            base,
        })
    }
}
impl Edit {
    /// Move the approved edit into the shared desktop document. A cancelled
    /// or dropped editor returns its one outstanding session to the workspace.
    pub fn into_editor(
        mut self,
    ) -> Option<(crate::capture::edit::Edit, Artwork, Arc<image::RgbaImage>)> {
        let request = Request {
            owner: self.owner.clone(),
            admission: self.request.take(),
        };
        if !request.selection().valid() || request.authorization().cancelled() {
            return None;
        }
        let editor = crate::capture::delivery::admitted_edit(request);
        Some((
            editor,
            self.document.clone(),
            Arc::new(std::mem::take(&mut self.base)),
        ))
    }
    pub fn document(&self) -> &Artwork {
        &self.document
    }
    pub fn base(&self) -> &image::RgbaImage {
        &self.base
    }
    pub fn confirm(mut self, draw: StampFn) -> Result<Subscription, Error> {
        let snapshot = self.document.snapshot(false, false).ok_or(Error::Invalid)?;
        let session = self.request.take().ok_or(Error::Stale)?;
        let owner = self.owner.clone();
        let watch = owner.subscribe(session.id())?;
        let base = std::mem::take(&mut self.base);
        let runtime = jobs::runtime().ok_or(Error::Retired)?;
        if !jobs::task(async move {
            let completion = runtime
                .spawn_blocking(move || {
                    if !session.selection().valid() || session.cancelled() {
                        return session.fail(Error::Stale);
                    }
                    let Some((pixels, layers)) = snapshot.composite(base, draw) else {
                        return session.fail(Error::Invalid);
                    };
                    let seal = match checked_seal(&pixels, layers.as_deref()) {
                        Ok(s) => s.filter(|m| !m.is_empty()),
                        Err(e) => return session.fail(e),
                    };
                    session.0.evaluate(
                        None,
                        Some(vec![processors::Produced::Image {
                            input: processors::PixelSource::Transform(TransformSource::Single(0)),
                            pixels: pixels.into(),
                            seal,
                        }]),
                    )
                })
                .await;
            if let Ok(result) = completion {
                let _ = owner.finish(result);
            }
            owner.drain();
            owner.refresh();
            Ok(())
        }) {
            return Err(Error::Retired);
        }
        Ok(watch)
    }
}
impl Drop for Edit {
    fn drop(&mut self) {
        if let Some(session) = self.request.take() {
            self.owner.cancel(session.id());
            let _ = self.owner.finish(session.fail(Error::Stale));
        }
    }
}

impl Tasks {
    pub(crate) fn start_edit(self: &Rc<Self>, session: Admission) -> Result<(), Error> {
        let owner = self.clone();
        let editor = self.editor.get().ok_or(Error::Denied)?;
        jobs::task(async move {
            if let Ok(edit) = owner.edit_render(session, editor.measure).await {
                (editor.open)(edit);
            }
            owner.drain();
            owner.refresh();
            Ok(())
        })
        .then_some(())
        .ok_or(Error::Retired)
    }
}
