//! The same geometry maps the visible composite and its exclusion rectangles.
//! The processor chooses a transform, never a replacement raster or sidecar.
use super::*;
use andthen_core::Rect;
use image::GenericImageView;
mod limits;
pub(crate) use limits::{Allocation, Encoded, IMAGE_LIMIT, OUTPUT_LIMIT, Pool, TEXT_LIMIT};
type Sealed = (Option<Arc<[u8]>>, Option<Allocation>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Orientation {
    Left,
    Right,
    Half,
    Horizontal,
    Vertical,
    Transpose,
    Transverse,
}

impl Orientation {
    pub(crate) fn dimensions(self, w: u32, h: u32) -> (u32, u32) {
        match self {
            Self::Left | Self::Right | Self::Transpose | Self::Transverse => (h, w),
            _ => (w, h),
        }
    }
    fn inverse(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            other => other,
        }
    }
    /// Top-left coordinates. Use outer edges for rectangles, last sample
    /// indices for pixel lookups.
    pub(crate) fn project<T: Copy + std::ops::Sub<Output = T>>(
        self,
        x: T,
        y: T,
        w: T,
        h: T,
    ) -> (T, T) {
        match self {
            Self::Left => (y, w - x),
            Self::Right => (h - y, x),
            Self::Half => (w - x, h - y),
            Self::Horizontal => (w - x, y),
            Self::Vertical => (x, h - y),
            Self::Transpose => (y, x),
            Self::Transverse => (h - y, w - x),
        }
    }
}

/// A crop in top-left pixels, followed by an optional orientation and a
/// pointwise RGB transform. Alpha and the mapped exclusions are immutable.
/// Coefficients and bias are signed fixed point with a denominator of 256.
#[derive(Clone, Copy, Default)]
pub struct Transform {
    region: Option<(u32, u32, u32, u32)>,
    orientation: Option<Orientation>,
    color: Option<[[i16; 4]; 3]>,
}
impl Pool {
    pub(crate) fn masks(
        &self,
        markup: Option<&[u8]>,
        width: u32,
        height: u32,
    ) -> Result<(Vec<Rect>, Allocation), Error> {
        if markup.is_some_and(|m| m.len() > TEXT_LIMIT) {
            return Err(Error::Rejected(Status::Forbidden(Reason::TooLarge)));
        }
        let mut failure = Error::Denied;

        crate::markup::reserved_masks(markup, width, height, |size| match self.reserve(size) {
            Ok(held) => Some(held),
            Err(error) => {
                failure = error;
                None
            }
        })
        .ok_or(failure)
    }
}
impl Transform {
    pub fn crop(mut self, x: u32, y: u32, width: u32, height: u32) -> Self {
        self.region = Some((x, y, width, height));
        self
    }
    pub fn orient(mut self, orientation: Orientation) -> Self {
        self.orientation = Some(orientation);
        self
    }
    pub fn color(mut self, matrix: [[i16; 4]; 3]) -> Self {
        self.color = Some(matrix);
        self
    }
    pub fn grayscale(self) -> Self {
        self.color([[77, 150, 29, 0]; 3])
    }
    fn sample(&self, pixel: [u8; 4]) -> [u8; 4] {
        let Some(matrix) = self.color else {
            return pixel;
        };
        let [r, g, b, a] = pixel;
        let [r, g, b] = matrix.map(|[cr, cg, cb, bias]| {
            let value =
                cr as i32 * r as i32 + cg as i32 * g as i32 + cb as i32 * b as i32 + bias as i32;
            ((value + 128) >> 8).clamp(0, 255) as u8
        });
        [r, g, b, a]
    }
    fn project(&self, mask: Rect, crop: Rect, ow: u32, oh: u32) -> Option<Rect> {
        let rect = mask.intersection(crop)?;
        let (x, y) = (rect.x - crop.x, crop.top() - rect.top());
        let corner = |x: f64, y: f64| {
            self.orientation
                .map_or((x, y), |op| op.project(x, y, crop.width, crop.height))
        };
        let (x0, y0) = corner(x, y);
        let (x1, y1) = corner(x + rect.width, y + rect.height);
        Some(crate::input::archive::normalized_mask(
            Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()),
            ow.into(),
            oh.into(),
        ))
    }

    pub(crate) fn flatten(
        pool: &Pool,
        markup: Option<&[u8]>,
        width: u32,
        height: u32,
    ) -> Result<Sealed, Error> {
        let crop = Rect::new(0., 0., width.into(), height.into());
        Self::default().exclusions(pool, markup, (width, height), crop, (width, height))
    }

    fn exclusions(
        &self,
        pool: &Pool,
        markup: Option<&[u8]>,
        (width, height): (u32, u32),
        crop: Rect,
        (ow, oh): (u32, u32),
    ) -> Result<Sealed, Error> {
        let (mut masks, _rects) = pool.masks(markup, width, height)?;
        masks.retain_mut(|r| match self.project(*r, crop, ow, oh) {
            Some(projected) => {
                *r = projected;
                true
            }
            None => false,
        });
        Ok(if masks.is_empty() {
            (None, None)
        } else {
            let (seal, held) = pool.seal(&masks)?;
            (Some(seal), Some(held))
        })
    }

    pub(crate) fn render(
        &self,
        pool: &Pool,
        png: &[u8],
        markup: Option<&[u8]>,
    ) -> Result<Derived, Error> {
        let slot = pool.output()?;
        let (image, _decoded) = pool.decode(png)?;
        let (width, height) = image.dimensions();
        let (x, y, w, h) = self.region.unwrap_or((0, 0, width, height));
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|right| right > width)
            || y.checked_add(h).is_none_or(|bottom| bottom > height)
        {
            return Err(Error::Invalid);
        }
        let crop = Rect::new(x.into(), (height - y - h).into(), w.into(), h.into());
        let (ow, oh) = self.orientation.map_or((w, h), |op| op.dimensions(w, h));
        let (seal, charge) = self.exclusions(pool, markup, (width, height), crop, (ow, oh))?;
        let inverse = self.orientation.map(Orientation::inverse);
        let encoded = pool.encode(slot, ow, oh, png::ColorType::Rgba, |row, dst| {
            for (col, out) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let col = col as u32;
                let (i, j) = inverse.map_or((col, row), |op| op.project(col, row, ow - 1, oh - 1));
                out.copy_from_slice(&self.sample(image.get_pixel(x + i, y + j).0));
            }
        })?;
        Ok(Derived {
            encoded,
            seal,
            _seal: charge,
        })
    }
}

pub(crate) struct Derived {
    pub(crate) encoded: Encoded,
    pub(crate) seal: Option<Arc<[u8]>>,
    pub(crate) _seal: Option<Allocation>,
}

type Composite = (Arc<[u8]>, Option<Arc<[u8]>>);
pub(crate) fn orient(
    content: &Content,
    png: &[u8],
    markup: Option<&[u8]>,
    op: Orientation,
) -> Result<Composite, Error> {
    let _handler = content.enter_handler()?;
    let pool = Pool::new(content, Default::default());
    let _input = pool.reserve(
        png.len()
            .checked_add(markup.map_or(0, <[u8]>::len))
            .ok_or(Error::Invalid)?,
    )?;
    let image =
        Transform::default()
            .orient(op)
            .render(&pool, png, markup.filter(|m| !m.is_empty()))?;
    Ok((image.encoded.png, image.seal))
}

#[test]
fn a6_odd_dimensions_round_trip_visible_pixels_and_asymmetric_masks() {
    use Orientation::*;
    let content = Content::default();
    let pool = Pool::new(&content, Default::default());
    let src = pool
        .png(301, 199, png::ColorType::Rgba, |y, row| {
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                p.copy_from_slice(&[x as u8, y as u8, (x >> 8) as u8, 255]);
            }
        })
        .unwrap()
        .png;
    let mark = crate::input::archive::encode_seal(&[Rect::new(0.25, 0.125, 0.25, 0.125)]).unwrap();
    let masks = crate::markup::recognition_masks(Some(&mark), 301, 199).unwrap();
    assert_eq!(masks, [Rect::new(75., 149., 76., 26.)]);
    for op in [
        Left, Right, Half, Horizontal, Vertical, Transpose, Transverse,
    ] {
        let (png, seal) = orient(&content, &src, Some(&mark), op).unwrap();
        let (w, h) = op.dimensions(301, 199);
        let applied = pool.decode(&png).unwrap().0;
        assert_eq!(applied.dimensions(), (w, h));
        for y in 0..199 {
            for x in 0..301 {
                let (a, b) = op.project(x, y, 300, 198);
                assert_eq!(
                    applied.get_pixel(a, b).0,
                    [x as u8, y as u8, (x >> 8) as u8, 255]
                );
            }
        }
        let (returned, back) = orient(&content, &png, seal.as_deref(), op.inverse()).unwrap();
        assert_eq!(
            pool.decode(&returned).unwrap().0,
            pool.decode(&src).unwrap().0
        );
        assert_eq!(
            crate::markup::recognition_masks(back.as_deref(), 301, 199).unwrap(),
            masks,
            "{op:?}"
        );
    }
    assert!(orient(&content, b"not an image", Some(&mark), Left).is_err());
    assert!(orient(&content, &src, Some(b"unknown mapping"), Left).is_err());
    assert_eq!(content.loaned_bytes(), 0);
}
