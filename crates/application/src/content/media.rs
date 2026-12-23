//! The raster and its exclusions travel together. Original layers are only
//! resolved by the editor. Recognition and sharing use the visible composite.
use super::*;
mod editor;
pub use editor::{Edit, EditorPort};
pub(crate) mod transform;
pub(crate) use transform::orient;
pub use transform::{Orientation, Transform};

pub(crate) fn checked_seal(
    pixels: &[u8],
    markup: Option<&[u8]>,
) -> Result<Option<Arc<[u8]>>, Error> {
    if pixels.len() > 64 * 1024 * 1024 || markup.is_some_and(|m| m.len() > 16 * 1024 * 1024) {
        return Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)));
    }
    let decoded = crate::local::decode(pixels).map_err(|_| Error::Invalid)?;
    seal(markup, decoded.width(), decoded.height())
}

fn seal(markup: Option<&[u8]>, width: u32, height: u32) -> Result<Option<Arc<[u8]>>, Error> {
    markup
        .map(|m| {
            crate::markup::flattened(m, width, height)
                .map(Arc::from)
                .ok_or(Error::Denied)
        })
        .transpose()
}

/// Match an in-memory composite to a selection without opening the image volume.
pub(crate) fn matches_render(item: &Selected, pixels: &[u8]) -> Result<bool, Error> {
    if item.representation() != Representation::RenderedImage {
        return Err(Error::Invalid);
    }
    Ok(if let Some(frame) = item.session_image() {
        std::ptr::eq(&*frame.pixels, pixels) || frame.pixels.as_ref() == pixels
    } else {
        let asset = item.asset().ok_or(Error::Invalid)?;
        asset.bytes.is_none_or(|len| len == pixels.len())
            && andthen_storage::media::Layers::new(pixels, pixels)?.image() == asset.digest
    })
}

#[derive(Clone)]
pub struct Rendered {
    pub reference: ContentRef,
    pub pixels: Arc<[u8]>,
    pub markup: Option<Arc<[u8]>>,
    pub ocr: Option<String>,
}

impl Reader {
    /// A panel may preview only the permitted composite. Charge its read
    /// and decode to the same pool used by ordinary image operations.
    pub fn thumbnail(&self, selection: &Selection) -> Result<Arc<[u8]>, Error> {
        use image::GenericImageView;
        let check = || {
            self.check()?;
            if !self.content.owns(selection) {
                return Err(Error::Denied);
            }
            self.content.check(&self.live, selection)
        };
        check()?;
        let item = selection.single().ok_or(Error::Invalid)?;
        let pool = transform::Pool::new(&self.content, Default::default());
        let mut held = Vec::new();
        let frame = render_with(&self.live, item, Some(&pool), &mut held)?;
        let (image, _decoded) = pool.decode(&frame.pixels)?;
        let _buffer = pool.reserve(320 * 320 * image.color().bytes_per_pixel() as usize)?;
        let thumb = image.thumbnail(320, 320);
        let encoded = pool.png(
            thumb.width(),
            thumb.height(),
            png::ColorType::Rgba,
            |y, row| {
                for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    *pixel = thumb.get_pixel(x as u32, y).0;
                }
            },
        )?;
        check()?;
        Ok(encoded.png)
    }

    /// Run off the event loop. An offline volume cannot substitute a preview.
    pub fn rendered(&self, selection: &Selection) -> Result<Rendered, Error> {
        self.check()?;
        if !self.content.owns(selection) {
            return Err(Error::Retired);
        }
        self.frozen_render(selection)
    }
    pub(crate) fn frozen_render(&self, selection: &Selection) -> Result<Rendered, Error> {
        self.check()?;
        let item = selection.single().ok_or(Error::Invalid)?;
        self.content.check(&self.live, selection)?;
        let frame = rendered(&self.live, item)?;
        self.content.check(&self.live, selection)?;
        self.check()?;
        Ok(frame)
    }

    /// Forward an unchanged input with its identity. A new composition
    /// exposes only the visible PNG and the exclusions needed by OCR.
    pub(crate) fn picture_input(
        &self,
        photo: &crate::markup::portable::Picture,
        input: Option<Selection>,
        origin: Origin,
    ) -> Result<Selection, Error> {
        self.check()?;
        if let Some(source) = input {
            self.content.check(&self.live, &source)?;
            let item = source.single().ok_or(Error::Invalid)?;
            if matches_render(item, &photo.png)? {
                let same_marks = if let Some(frame) = item.session_image() {
                    frame.markup == photo.markup
                } else {
                    self.live.read(|db, _| {
                        Ok(db
                            .read_revision(item.reference())?
                            .is_some_and(|r| r.markup.as_deref() == photo.markup.as_deref()))
                    })?
                };
                if same_marks {
                    return Ok(source);
                }
            }
        }
        let masks = seal(photo.markup.as_deref(), photo.width, photo.height)?;
        self.session_image(photo.png.clone(), masks, origin)
    }

    /// The encoder has already checked the image dimensions and budget.
    pub(crate) fn generated_image(&self, image: transform::Encoded) -> Result<Selection, Error> {
        self.check()?;
        self.session_image(image.png, None, Origin::Operation)
    }

    pub fn temporary_image(
        &self,
        pixels: Arc<[u8]>,
        markup: Option<Arc<[u8]>>,
        origin: Origin,
    ) -> Result<Selection, Error> {
        self.check()?;
        let masks = checked_seal(&pixels, markup.as_deref())?;
        self.session_image(pixels, masks, origin)
    }

    fn session_image(
        &self,
        pixels: Arc<[u8]>,
        masks: Option<Arc<[u8]>>,
        origin: Origin,
    ) -> Result<Selection, Error> {
        let reference = ContentRef::session(Uuid::new_v4())?;
        let image =
            Revision::session_image(reference, origin, pixels, masks.filter(|m| !m.is_empty()))?;
        self.content.accept(Selection::one(image))
    }
}

impl Tasks {
    pub(crate) fn published_render(
        &self,
        publication: &crate::images::publication::Publication,
    ) -> Result<Selection, Error> {
        self.check_open()?;
        if self.live.get().ok_or(Error::Retired)?.generation() != publication.generation {
            return Err(Error::Retired);
        }
        let selection = publication.selection();
        let item = selection.single().ok_or(Error::Invalid)?;
        if item.kind() != Kind::Image
            || item.reference().id().to_string().to_uppercase() != publication.record.id
        {
            return Err(Error::Invalid);
        }
        self.content.certified(item.clone())
    }
    /// Resolve the current definition on the foreground thread. The
    /// admission, rather than the view, travels with the background work.
    pub(crate) fn admit_media(
        &self,
        intent: Uuid,
        operation: Builtin,
        input: &Selection,
        caps: &Capabilities,
    ) -> Result<Admission, Error> {
        let choice = self
            .choice_for(OperationId::Builtin(operation), input, |_| *caps)
            .ok_or(Error::Stale)?;
        if !matches!(
            choice.definition.implementation,
            catalog::Implementation::Interactive(_)
        ) {
            return Err(Error::Invalid);
        }
        match self.submit(intent, &choice, input.clone(), HashMap::new(), caps)? {
            Submission::Interactive(admission) => Ok(admission),
            _ => Err(Error::Invalid),
        }
    }
}

impl Admission {
    pub(crate) fn derivation(&self) -> Option<andthen_storage::content::Derivation> {
        (self.selection().retention() == Retention::Library).then(|| {
            andthen_storage::content::Derivation {
                key: Uuid::new_v4(),
                execution: self.id().uuid(),
                operation: self.operation().id().key(),
                definition: self.operation().revision(),
                inputs: self.selection().clone(),
            }
        })
    }
}

/// Closing the editor retires an unsubmitted operation.
pub(crate) struct Request {
    owner: std::rc::Rc<Tasks>,
    admission: Option<Admission>,
}
impl Request {
    pub(crate) fn start(
        owner: std::rc::Rc<Tasks>,
        action: Builtin,
        input: &Selection,
    ) -> Result<Self, Error> {
        let mut caps = owner.capabilities();
        // An existing editor already owns this interaction. Opening another
        // editor is never a prerequisite to finishing its own transaction.
        caps.editor |= action == Builtin::EditImage;
        let admission = owner.admit_media(Uuid::new_v4(), action, input, &caps)?;
        Ok(Self {
            owner,
            admission: Some(admission),
        })
    }
    pub(crate) fn selection(&self) -> &Selection {
        self.authorization().selection()
    }
    pub(crate) fn derivation(&self) -> Option<andthen_storage::content::Derivation> {
        self.authorization().derivation()
    }
    fn authorization(&self) -> &Admission {
        self.admission.as_ref().expect("open media operation")
    }
    pub(crate) fn published(
        self,
        result: &crate::images::publication::Publication,
    ) -> Result<Selection, Error> {
        if let Some(derivation) = result.record.derivation.as_ref()
            && derivation.execution != self.authorization().id().uuid()
        {
            return Err(Error::Stale);
        }
        let image = self.owner.published_render(result)?;
        self.settle(|admission| admission.finish_image(image))
    }
    fn settle(mut self, receipt: impl FnOnce(Admission) -> Completion) -> Result<Selection, Error> {
        let admission = self.admission.take().ok_or(Error::Stale)?;
        let id = admission.id();
        let state = self.owner.finish(receipt(admission));
        self.owner.release(id);
        match state? {
            State::Complete(output) => Ok(output.select(&[0])?),
            State::Failed(error) => Err(error),
            _ => Err(Error::Stale),
        }
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        if let Some(admission) = self.admission.take() {
            let id = admission.id();
            self.owner.cancel(id);
            let _ = self.owner.finish(admission.fail(Error::Stale));
            self.owner.release(id);
        }
    }
}

pub(crate) fn rendered(live: &Live, item: &Selected) -> Result<Rendered, Error> {
    render_with(live, item, None, &mut Vec::new())
}

pub(super) fn render_with(
    live: &Live,
    item: &Selected,
    pool: Option<&transform::Pool>,
    held: &mut Vec<transform::Allocation>,
) -> Result<Rendered, Error> {
    if item.representation() != Representation::RenderedImage {
        return Err(Error::Invalid);
    }
    let reference = item.reference();
    if item.reference().version().is_none() {
        let frame = item.session_image().ok_or(Error::Missing)?;
        if let Some(pool) = pool {
            held.push(pool.reserve(frame.pixels.len())?);
            if let Some(markup) = &frame.markup {
                held.push(pool.reserve(markup.len())?)
            }
        }
        return Ok(Rendered {
            reference,
            pixels: frame.pixels.clone(),
            markup: frame.markup.clone(),
            ocr: None,
        });
    }
    let digest = &item.asset().ok_or(Error::Invalid)?.digest;
    let frame = live
        .read(|db, reserved| {
            db.validate_input(item)?;
            let revision = db
                .read_revision(reference)?
                .ok_or(andthen_storage::VOLUME_STALE)?;
            let mut ocr = None;
            if revision.current {
                let id = reference.id().to_string().to_uppercase();
                db.browse(&[id], false, |_, row| {
                    #[derive(serde::Deserialize)]
                    struct Body {
                        #[serde(rename = "imageID")]
                        digest: String,
                        version: u64,
                        ocr: Option<String>,
                    }
                    let body: Body = serde_json::from_slice(row.body)
                        .map_err(|_| andthen_storage::VOLUME_STALE)?;
                    if Some(body.version) != reference.version()
                        || body.digest != *digest
                        || revision.markup.as_deref() != row.markup
                    {
                        return Err(andthen_storage::VOLUME_STALE);
                    }
                    ocr = body.ocr;
                    Ok(())
                })?;
            }
            if let Some(pool) = pool {
                let result: Result<Rendered, Error> = (|| {
                    if let Some(markup) = &revision.markup {
                        held.push(pool.reserve(markup.len())?);
                    }
                    let (pixels, charge) = pool.load(|sink| {
                        db.stream_original(live.root(), digest, reserved, sink)
                            .map_err(Error::Storage)
                    })?;
                    held.push(charge);
                    Ok(Rendered {
                        reference,
                        pixels,
                        markup: revision.markup.map(Into::into),
                        ocr,
                    })
                })();
                Ok(Some(result))
            } else {
                let bytes = db.original_for_paste(live.root(), digest, reserved)?;
                Ok(bytes.map(|bytes| {
                    Ok(Rendered {
                        reference,
                        pixels: bytes.into(),
                        markup: revision.markup.map(Into::into),
                        ocr,
                    })
                }))
            }
        })
        .map_err(|e| {
            if e == andthen_storage::VOLUME_STALE {
                Error::Stale
            } else {
                Error::Storage(e)
            }
        })?
        .ok_or(Error::Missing)??;
    Ok(frame)
}
