//! Native handlers receive only the requested representations. They can
//! retain an approved render by its input position, never by a caller-supplied
//! digest, file path, original layer or database identifier.
use super::*;

pub enum Operand<'a> {
    Text(&'a str),
    RenderedImage(ImageOperand),
    Files(&'a [FileRef]),
    Video(&'a FileRef),
}

/// Only composited pixels and projected exclusion rectangles travel forward.
/// The editable document, labels and original asset stay at the source.
pub struct ImageOperand {
    content: content::Content,
    pixels: Arc<[u8]>,
    seal: Option<Arc<[u8]>>,
}
impl ImageOperand {
    fn project(frame: &media::Rendered, content: &content::Content) -> Result<Self, Error> {
        let seal = media::checked_seal(&frame.pixels, frame.markup.as_deref())?;
        Ok(Self {
            content: content.clone(),
            pixels: frame.pixels.clone(),
            seal,
        })
    }
    fn decode(&self) -> Result<(image::DynamicImage, content::Reservation), Error> {
        use image::ImageDecoder;
        let header = image::codecs::png::PngDecoder::new(std::io::Cursor::new(&self.pixels))
            .map_err(|_| Error::Invalid)?;
        let bytes = usize::try_from(header.total_bytes()).map_err(|_| Error::LargeFile)?;
        let lease = self.content.reserve_pixels(bytes)?;
        Ok((
            crate::local::decode(&self.pixels).map_err(|_| Error::Invalid)?,
            lease,
        ))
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
        let (image, _lease) = self.decode()?;
        let (w, h) = image.dimensions();
        let masks =
            crate::markup::recognition_masks(self.exclusions(), w, h).ok_or(Error::Denied)?;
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
        use andthen_core::Rect;
        let (image, _lease) = self.decode()?;
        if width == 0
            || height == 0
            || x.checked_add(width).is_none_or(|n| n > image.width())
            || y.checked_add(height).is_none_or(|n| n > image.height())
        {
            return Err(Error::Invalid);
        }
        let masks =
            crate::markup::recognition_masks(self.exclusions(), image.width(), image.height())
                .ok_or(Error::Denied)?;
        let region = Rect::new(
            x.into(),
            (image.height() - y - height).into(),
            width.into(),
            height.into(),
        );
        let projected = masks
            .iter()
            .filter_map(|r| r.intersection(region))
            .map(|rect| {
                Rect::new(
                    (rect.x - region.x) / region.width,
                    (region.top() - rect.top()) / region.height,
                    rect.width / region.width,
                    rect.height / region.height,
                )
            })
            .collect::<Vec<_>>();
        let seal = if projected.is_empty() {
            None
        } else {
            Some(Arc::from(
                crate::input::archive::encode_seal(&projected).map_err(|_| Error::Denied)?,
            ))
        };
        let mut png = std::io::Cursor::new(Vec::new());
        image
            .crop_imm(x, y, width, height)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|_| Error::Invalid)?;
        Ok(Product::Image(SafeImage {
            pixels: png.into_inner().into(),
            seal,
        }))
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    pub fn exclusions(&self) -> Option<&[u8]> {
        self.seal.as_deref().filter(|v| !v.is_empty())
    }
}

/// A new composite and its verified protection travel as one value.
pub struct SafeImage {
    pixels: Arc<[u8]>,
    seal: Option<Arc<[u8]>>,
}

pub enum Product {
    Image(SafeImage),
    Text(Arc<str>),
    RenderedImage(usize),
}

pub(crate) enum Produced {
    Text(Arc<str>),
    Image {
        input: Option<usize>,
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
    lease: &'a content::Lease,
    content: &content::Content,
) -> Result<Operand<'a>, Error> {
    let item = lease.item();
    Ok(match item.representation() {
        Representation::PlainText | Representation::FilePaths | Representation::OcrText => {
            Operand::Text(item.text().ok_or(Error::Invalid)?)
        }
        Representation::RenderedImage => Operand::RenderedImage(ImageOperand::project(
            lease.rendered().ok_or(Error::Missing)?,
            content,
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
        Self::add(&mut self.images, len, 128 * 1024 * 1024)
    }
    pub(crate) fn text(&mut self, len: usize) -> Result<(), Error> {
        Self::add(&mut self.texts, len, 16 * 1024 * 1024)
    }
}

/// Scope all leases to one execution. Retained renders take their own shared
/// reference even for library outputs, so publication failure loses no pixels.
pub(crate) fn execute(
    binding: &execution::Verified<'_>,
    content: &content::Content,
    live: &Live,
    runner: Option<&crate::script::Runner>,
    cancel: &Cancellation,
) -> Result<Vec<Produced>, Error> {
    let _handler = content.enter_handler()?;
    let mut leases = Vec::with_capacity(binding.uses().len());
    let mut budget = Budget::default();
    for index in 0..binding.uses().len() {
        if cancel.cancelled() {
            return Err(Error::Stale);
        }
        let lease = content.borrow(live, binding, index)?;
        if let Some(frame) = lease.rendered() {
            budget.image(frame.pixels.len())?;
        }
        if let Some(text) = lease.item().text() {
            budget.text(text.len())?;
        }
        leases.push(lease);
    }
    let operands = leases
        .iter()
        .map(|lease| operand(lease, content))
        .collect::<Result<Vec<_>, _>>()?;
    if cancel.cancelled() {
        return Err(Error::Stale);
    }
    let products = binding.compute(&operands, runner, cancel)?;
    if products.len() > 4096 {
        return Err(Error::OutputLimit(4096));
    }
    let mut values = Vec::with_capacity(products.len());
    let mut bytes = 0usize;
    let mut rendered_bytes = 0usize;
    for product in products {
        if cancel.cancelled() {
            return Err(Error::Stale);
        }
        let output = match product {
            Product::Image(image) => {
                let seal = media::checked_seal(&image.pixels, image.seal.as_deref())?;
                Produced::Image {
                    input: None,
                    pixels: image.pixels,
                    seal,
                }
            }
            Product::Text(text) => {
                bytes = bytes
                    .checked_add(text.len())
                    .filter(|&n| n <= 16 * 1024 * 1024)
                    .ok_or(Error::Rejected(Status::Forbidden(Reason::TooLarge)))?;
                Produced::Text(text)
            }
            Product::RenderedImage(index) => {
                let Some(Operand::RenderedImage(image)) = operands.get(index) else {
                    return Err(Error::Invalid);
                };
                Produced::Image {
                    input: Some(index),
                    seal: image.seal.clone(),
                    pixels: image.pixels.clone(),
                }
            }
        };
        if let Produced::Image { pixels, .. } = &output {
            rendered_bytes = rendered_bytes
                .checked_add(pixels.len())
                .filter(|n| *n <= 128 * 1024 * 1024)
                .ok_or(Error::Rejected(Status::Forbidden(Reason::TooLarge)))?;
        }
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
        content: Default::default(),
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
