//! One top-left, pixel-aligned search plan for both native and Rust decoders.
//! Full-frame observations arrive first. Tiles can add small symbols even
//! when the first pass found a large code elsewhere in the image.
use andthen_core::Rect;
mod exclusions;
pub use exclusions::Exclusions;

#[derive(Default)]
pub struct Search {
    width: u32,
    height: u32,
    pub tiles: Vec<Rect>,
    pub retry: Option<Retry>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Retry {
    pub invert: bool,
    pub magnify: bool,
}
impl Search {
    pub fn new(width: u32, height: u32, protected: bool, attempt: u32) -> Self {
        if width.min(height) < 15 || width.max(height) > 32768 {
            return Self::default();
        }
        let mut search = Self {
            width,
            height,
            tiles: Vec::new(),
            retry: (!protected).then_some(Retry {
                invert: attempt.is_multiple_of(2) && (attempt != 0 || width.max(height) <= 3200),
                magnify: width.max(height) <= 1400 && attempt != 0,
            }),
        };
        if width.max(height) > 2048 {
            let (cols, rows) = (width.div_ceil(1536), height.div_ceil(1536));
            // Leave a quiet zone on both sides of a 128 px symbol at a seam.
            for row in 0..rows {
                for col in 0..cols {
                    let x = (col * width / cols).saturating_sub(80);
                    let y = (row * height / rows).saturating_sub(80);
                    let end_x = ((col + 1) * width / cols + 80).min(width);
                    let end_y = ((row + 1) * height / rows + 80).min(height);
                    search.tiles.push(Rect::new(
                        x.into(),
                        y.into(),
                        (end_x - x).into(),
                        (end_y - y).into(),
                    ));
                }
            }
        }
        search
    }
    /// Tile IDs start at one. Zero is the whole frame including normalized
    /// retries. Reject observations cut by a synthetic border.
    pub fn accepts(&self, tile_id: usize, bounds: Rect) -> bool {
        let Some(index) = tile_id.checked_sub(1) else {
            return true;
        };
        let Some(tile) = self.tiles.get(index) else {
            return false;
        };
        let (w, h) = (f64::from(self.width), f64::from(self.height));
        let b = Rect::new(
            bounds.x * w,
            bounds.y * h,
            bounds.width * w,
            bounds.height * h,
        );
        b.width.max(b.height) <= 128.0
            && (tile.x == 0. || b.x > tile.x + 2.)
            && (tile.y == 0. || b.y > tile.y + 2.)
            && (tile.right() == w || b.right() < tile.right() - 2.)
            && (tile.top() == h || b.top() < tile.top() - 2.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlapping_regions_preserve_small_seam_symbols_and_exclude_clipped_ones() {
        let search = Search::new(3072, 1536, false, 0);
        assert_eq!(search.tiles.len(), 2);
        let centered = Rect::new(1472. / 3072., 0., 128. / 3072., 0.05);
        assert!(search.accepts(1, centered) && search.accepts(2, centered));
        let clipped = Rect::new(1590. / 3072., 0., 25. / 3072., 0.05);
        assert!(!search.accepts(1, clipped));
        assert!(search.accepts(2, clipped));
        assert!(!search.accepts(3, clipped));
        assert!(!search.accepts(2, Rect::new(0.5, 0., 0.1, 0.1)));
        assert!(search.accepts(0, Rect::new(0.5, 0., 0.1, 0.1)));
    }
    #[test]
    fn protected_frames_never_retry_transformed_pixels() {
        assert!(Search::new(1200, 800, true, 2).retry.is_none());
        assert_eq!(
            Search::new(1200, 800, false, 1).retry,
            Some(Retry {
                invert: false,
                magnify: true
            })
        );
        assert!(Search::new(u32::MAX, 3000, false, 0).tiles.is_empty());
    }
}
