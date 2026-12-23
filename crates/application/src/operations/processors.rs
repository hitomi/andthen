//! Native handlers receive only the requested representations. They can
//! retain an approved render by its input position, never by a caller-supplied
//! digest, file path, original layer or database identifier.
use super::*;
use andthen_storage::content::TransformSource;
use media::transform::{Allocation, Encoded, IMAGE_LIMIT, OUTPUT_LIMIT, Pool, TEXT_LIMIT};

/// Read-only material with its original choice and declared role. The
/// processor receives entries in use order, including repeated positions.
pub struct Input<'a> {
    pub position: usize,
    pub role: Role,
    pub value: Operand<'a>,
}
impl<'a> Input<'a> {
    pub fn text(&self) -> Result<&'a str, Error> {
        match &self.value {
            Operand::Text(text) => Ok(text),
            _ => Err(Error::Invalid),
        }
    }
    pub fn image(&self) -> Result<&ImageOperand, Error> {
        match &self.value {
            Operand::RenderedImage(image) => Ok(image),
            _ => Err(Error::Invalid),
        }
    }
}

pub enum Operand<'a> {
    Text(&'a str),
    RenderedImage(ImageOperand),
    Files(&'a [FileRef]),
    Video(&'a FileRef),
}

/// Only composited pixels and projected exclusion rectangles travel forward.
/// The editable document, labels and original asset stay at the source.
pub struct ImageOperand {
    use_index: usize,
    pool: Arc<Pool>,
    _seal: Option<Allocation>,
    pixels: Arc<[u8]>,
    seal: Option<Arc<[u8]>>,
}
impl ImageOperand {
    fn project(use_index: usize, frame: &media::Rendered, pool: &Arc<Pool>) -> Result<Self, Error> {
        let (image, _decoded) = pool.decode(&frame.pixels)?;
        let (seal, held) = Transform::flatten(
            pool,
            frame.markup.as_deref().filter(|m| !m.is_empty()),
            image.width(),
            image.height(),
        )?;
        Ok(Self {
            use_index,
            pool: pool.clone(),
            pixels: frame.pixels.clone(),
            seal,
            _seal: held,
        })
    }

    /// Visit only permitted samples in top-left pixel coordinates.
    pub fn visit_pixels(
        &self,
        cx: &Context<'_>,
        mut sample: impl FnMut(u32, u32, [u8; 4]) -> Result<(), Error>,
    ) -> Result<(u32, u32), Error> {
        use image::GenericImageView;
        if cx.cancelled() {
            return Err(Error::Stale);
        }
        let (image, _lease) = self.pool.decode(&self.pixels)?;
        let (w, h) = image.dimensions();
        let (masks, _rects) = self.pool.masks(self.exclusions(), w, h)?;
        for y in 0..h {
            if cx.cancelled() {
                return Err(Error::Stale);
            }
            for x in 0..w {
                let cell = andthen_core::Rect::new(x.into(), (h - y - 1).into(), 1., 1.);
                if !masks.iter().any(|mask| mask.intersection(cell).is_some()) {
                    sample(x, y, image.get_pixel(x, y).0)?;
                }
            }
        }
        Ok((w, h))
    }

    /// Pixel coordinates are relative to the visible top-left corner.
    /// Preserve protected intersections independently of the editor document.
    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Product, Error> {
        self.transform(Transform::default().crop(x, y, width, height))
    }

    pub fn transform(&self, transform: Transform) -> Result<Product, Error> {
        self.derive(transform, TransformSource::Single(self.use_index))
    }

    /// Use when other operands determine this transform. The entire ordered
    /// input contributes to the result, but only this image supplies pixels.
    pub fn transform_with_inputs(&self, transform: Transform) -> Result<Product, Error> {
        self.derive(transform, TransformSource::AllInputs(self.use_index))
    }

    fn derive(&self, transform: Transform, source: TransformSource) -> Result<Product, Error> {
        let derived = transform.render(&self.pool, &self.pixels, self.exclusions())?;
        Ok(Product::Image(SafeImage {
            pool: self.pool.clone(),
            source: Some(source),
            encoded: derived.encoded,
            seal: derived.seal,
            _seal: derived._seal,
        }))
    }

    pub fn unprotected_png(&self) -> Result<&[u8], Error> {
        if self.exclusions().is_some() {
            return Err(Error::Denied);
        }
        Ok(&self.pixels)
    }
    pub fn exclusions(&self) -> Option<&[u8]> {
        self.seal.as_deref().filter(|v| !v.is_empty())
    }
}

/// A new composite and its verified protection travel as one value.
pub struct SafeImage {
    pool: Arc<Pool>,
    source: Option<TransformSource>,
    encoded: Encoded,
    seal: Option<Arc<[u8]>>,
    _seal: Option<Allocation>,
}

impl Context<'_> {
    /// Only invocations whose material consists entirely of text can draw
    /// a fresh image. A protected render cannot enter this constructor.
    pub fn generate(
        &self,
        width: u32,
        height: u32,
        mut pixel: impl FnMut(u32, u32) -> [u8; 4],
    ) -> Result<Product, Error> {
        let pool = self.generator.ok_or(Error::Denied)?;
        let encoded = pool.png(width, height, png::ColorType::Rgba, |y, row| {
            for (x, cell) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                cell.copy_from_slice(&pixel(x as u32, y));
            }
        })?;
        Ok(Product::Image(SafeImage {
            pool: pool.clone(),
            source: None,
            encoded,
            seal: None,
            _seal: None,
        }))
    }
}

pub struct TextProduct {
    pool: Arc<Pool>,
    bytes: Allocation,
    slot: Reservation,
    text: Arc<str>,
}

impl Context<'_> {
    /// Charge the entire batch before copying a single byte to a result.
    pub fn text(&self, value: impl AsRef<str>) -> Result<Product, Error> {
        let value = value.as_ref();
        let slot = self.pool.output()?;
        let bytes = self.pool.text(value.len())?;
        Ok(Product::Text(TextProduct {
            pool: self.pool.clone(),
            bytes,
            slot,
            text: value.into(),
        }))
    }
    pub fn join<'a>(
        &self,
        parts: impl Iterator<Item = &'a str> + Clone,
        separator: &str,
    ) -> Result<Product, Error> {
        let mut scan = parts.clone();
        let Some(first) = scan.next() else {
            return self.text("");
        };
        let mut size = first.len();
        for piece in scan {
            self.pool.check()?;
            size = size
                .checked_add(separator.len())
                .and_then(|s| s.checked_add(piece.len()))
                .filter(|&s| s <= TEXT_LIMIT)
                .ok_or(Error::Rejected(Status::Forbidden(Reason::TooLarge)))?;
        }
        if first.len() == size {
            return self.text(first);
        }
        let slot = self.pool.output()?;
        let _scratch = self.pool.text(size)?;
        let bytes = self.pool.text(size)?;
        let mut text = String::with_capacity(size);
        for (i, part) in parts.enumerate() {
            let prefix = if i == 0 { "" } else { separator };
            if prefix.len().saturating_add(part.len()) > size - text.len() {
                return Err(Error::Invalid);
            }
            text.push_str(prefix);
            text.push_str(part);
        }
        if text.len() != size {
            return Err(Error::Invalid);
        }
        Ok(Product::Text(TextProduct {
            pool: self.pool.clone(),
            bytes,
            slot,
            text: text.into(),
        }))
    }
}

pub enum Product {
    Image(SafeImage),
    Text(TextProduct),
    RenderedImage(usize),
}

pub(crate) enum PixelSource {
    Reuse(usize),
    Transform(TransformSource),
    New,
}
pub(crate) enum Produced {
    Text(Arc<str>),
    Image {
        input: PixelSource,
        seal: Option<Arc<[u8]>>,
        pixels: Arc<[u8]>,
    },
    Files {
        files: Arc<[FileRef]>,
    },
    Video {
        file: FileRef,
    },
}
impl Produced {
    pub(crate) fn previews(values: &[Self]) -> Result<Vec<Selected>, Error> {
        values.iter().map(Self::preview).collect()
    }
    fn preview(&self) -> Result<Selected, Error> {
        let r = ContentRef::session(Uuid::new_v4())?;
        let origin = Origin::Operation;
        Ok(match self {
            Self::Text(text) => Revision::text(r, origin, Retention::Session, text.clone()),
            Self::Image { pixels, seal, .. } => Revision::session_image(
                r,
                origin,
                pixels.clone(),
                seal.clone().filter(|v| !v.is_empty()),
            )?,
            Self::Files { files } => {
                Revision::files(r, origin, Retention::Session, files.to_vec())?
            }
            Self::Video { file } => Revision::video(r, origin, Retention::Session, file.clone()),
        }
        .select())
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Text(_) => Kind::Text,
            Self::Image { .. } => Kind::Image,
            Self::Files { .. } => Kind::Files,
            Self::Video { .. } => Kind::Video,
        }
    }
}

fn operand<'a>(
    use_index: usize,
    lease: &'a content::Lease,
    pool: &Arc<Pool>,
) -> Result<Operand<'a>, Error> {
    let item = lease.item();
    Ok(match item.representation() {
        Representation::PlainText | Representation::FilePaths | Representation::OcrText => {
            Operand::Text(item.text().ok_or(Error::Invalid)?)
        }
        Representation::RenderedImage => Operand::RenderedImage(ImageOperand::project(
            use_index,
            lease.rendered().ok_or(Error::Missing)?,
            pool,
        )?),
        Representation::Files => Operand::Files(item.files().ok_or(Error::Missing)?),
        Representation::Video => {
            Operand::Video(item.files().and_then(|f| f.first()).ok_or(Error::Missing)?)
        }
        _ => return Err(Error::Denied),
    })
}

#[derive(Default)]
pub(crate) struct Budget {
    images: usize,
    texts: usize,
}
impl Budget {
    fn add(total: &mut usize, len: usize, limit: usize) -> Result<(), Error> {
        *total = total
            .checked_add(len)
            .filter(|n| *n <= limit)
            .ok_or(Error::Rejected(Status::Forbidden(Reason::TooLarge)))?;
        Ok(())
    }
    pub(crate) fn image(&mut self, len: usize) -> Result<(), Error> {
        Self::add(&mut self.images, len, IMAGE_LIMIT)
    }
    pub(crate) fn text(&mut self, len: usize) -> Result<(), Error> {
        Self::add(&mut self.texts, len, TEXT_LIMIT)
    }
}

/// Scope all leases to one execution. Retained renders take their own shared
/// reference even for library outputs, so publication failure loses no pixels.
pub(crate) fn execute(
    binding: &execution::Verified<'_>,
    content: &content::Content,
    live: &Live,
    runner: Option<&crate::script::Runner>,
    cancel: &Arc<Cancellation>,
) -> Result<Vec<Produced>, Error> {
    let _handler = content.enter_handler()?;
    let pool = Arc::new(Pool::new(content, cancel.clone()));
    let mut charges = Vec::new();
    let mut leases = Vec::with_capacity(binding.uses().len());
    for index in 0..binding.uses().len() {
        if cancel.cancelled() {
            return Err(Error::Stale);
        }
        let lease = content.borrow_for(live, binding, index, &pool)?;
        if let Some(text) = lease.item().text() {
            charges.push(pool.text_input(text.len())?);
        }
        leases.push(lease);
    }
    let operands = leases
        .iter()
        .enumerate()
        .map(|(index, lease)| {
            Ok(Input {
                position: binding.selection().source_position(index),
                role: lease.item().role(),
                value: operand(index, lease, &pool)?,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    if cancel.cancelled() {
        return Err(Error::Stale);
    }
    let generator = operands
        .iter()
        .all(|item| matches!(item.value, Operand::Text(_)))
        .then_some(&pool);
    let products = binding.compute(
        &operands,
        runner,
        &Context {
            cancellation: cancel,
            generator,
            pool: &pool,
        },
    )?;
    if products.len() > OUTPUT_LIMIT {
        return Err(Error::OutputLimit(OUTPUT_LIMIT));
    }
    let mut values = Vec::with_capacity(products.len());
    let mut retained = Vec::new();
    for product in products {
        if cancel.cancelled() {
            return Err(Error::Stale);
        }
        let output = match product {
            Product::Image(image) => {
                if !Arc::ptr_eq(&image.pool, &pool) {
                    return Err(Error::Stale);
                }
                let input = match image.source {
                    Some(source) => {
                        let index = source.pixel_use();
                        let operand = operands.get(index).ok_or(Error::Invalid)?.image()?;
                        if operand.use_index != index {
                            return Err(Error::Invalid);
                        }
                        PixelSource::Transform(source)
                    }
                    None if generator.is_some() && image.seal.is_none() => PixelSource::New,
                    None => return Err(Error::Denied),
                };
                let Encoded {
                    png,
                    _bytes,
                    _output,
                } = image.encoded;
                charges.push(_output);
                retained.push(_bytes);
                retained.extend(image._seal);
                Produced::Image {
                    input,
                    pixels: png,
                    seal: image.seal,
                }
            }
            Product::Text(text) => {
                if !Arc::ptr_eq(&text.pool, &pool) {
                    return Err(Error::Stale);
                }
                charges.push(text.slot);
                retained.push(text.bytes);
                Produced::Text(text.text)
            }
            Product::RenderedImage(index) => {
                charges.push(pool.output()?);
                let image = operands.get(index).ok_or(Error::Invalid)?.image()?;
                retained.push(pool.reserve(image.pixels.len())?);
                if let Some(seal) = &image.seal {
                    retained.push(pool.reserve(seal.len())?);
                }
                Produced::Image {
                    input: PixelSource::Reuse(index),
                    seal: image.seal.clone(),
                    pixels: image.pixels.clone(),
                }
            }
        };
        values.push(output);
    }
    Ok(values)
}

#[test]
fn crop_projects_top_left_into_bottom_left_recognition_masks() {
    use andthen_core::Rect;
    let seal = crate::input::archive::encode_seal(&[Rect::new(0.25, 0., 0.5, 0.125)]).unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(64, 64)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let input = ImageOperand {
        use_index: 0,
        pool: Arc::new(Pool::new(&Default::default(), Default::default())),
        _seal: None,
        pixels: png.into_inner().into(),
        seal: Some(seal.into()),
    };
    let Product::Image(top) = input.crop(8, 0, 48, 16).unwrap() else {
        panic!()
    };
    let masks = crate::markup::recognition_masks(top.seal.as_deref(), 48, 16).unwrap();
    assert_eq!(masks, vec![Rect::new(8., 8., 32., 8.)]);
    let Product::Image(bottom) = input.crop(8, 48, 48, 16).unwrap() else {
        panic!()
    };
    assert!(bottom.seal.is_none());
    assert!(
        ImageOperand {
            seal: Some(Arc::from([])),
            ..input
        }
        .crop(1, 1, 8, 8)
        .is_ok()
    );
}

#[test]
fn a6_text_and_image_counts_reject_cumulative_overflow() {
    let mut budget = Budget::default();
    budget.text(TEXT_LIMIT - 1).unwrap();
    budget.text(1).unwrap();
    budget.image(IMAGE_LIMIT - 1).unwrap();
    budget.image(1).unwrap();
    for extra in [1, usize::MAX] {
        assert_eq!(
            budget.text(extra),
            Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)))
        );
        assert_eq!(
            budget.image(extra),
            Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)))
        );
    }
}

#[test]
fn a6_charge_text_and_each_verified_stream_before_allocating() {
    let content = Content::default();
    let cancel = Arc::new(Cancellation::default());
    let pool = Arc::new(Pool::new(&content, cancel.clone()));
    let context = Context {
        pool: &pool,
        cancellation: &cancel,
        generator: Some(&pool),
    };
    let hold = pool.text_input(TEXT_LIMIT - 6).unwrap();
    assert!(context.join(["aa", "bb"].into_iter(), "").is_err());
    assert_eq!(content.loaned_bytes(), 0);
    let output = context.join(["a", "b"].into_iter(), "|").unwrap();
    assert_eq!(content.loaned_bytes(), 3);
    let second = context.text("123").unwrap();
    assert!(context.text("x").is_err());
    drop((second, output, hold));
    assert_eq!(content.loaned_bytes(), 0);
    let hold = pool.reserve(IMAGE_LIMIT - 4).unwrap();
    assert!(
        pool.load(|sink| {
            assert!(sink(true, b"123"));
            assert!(!sink(false, b"45"));
            Ok(true)
        })
        .is_err()
    );
    assert_eq!(content.loaned_bytes(), IMAGE_LIMIT - 4);
    drop(hold);
    let (bytes, ticket) = pool
        .load(|sink| {
            assert!(sink(true, b"partial corrupt candidate"));
            assert!(sink(true, b"new"));
            assert!(sink(false, b" image"));
            Ok(true)
        })
        .unwrap();
    assert_eq!(bytes.as_ref(), b"new image");
    assert_eq!(content.loaned_bytes(), 9);
    drop(ticket);
    assert_eq!(content.loaned_bytes(), 0);
}
