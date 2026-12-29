//! Incremental vertical stitching of equally sized screen captures.
use image::{
    ImageError, ImageResult, RgbaImage,
    error::{ParameterError, ParameterErrorKind},
};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Extended,
    Unchanged,
    NoMatch,
}

type Row = Box<[u8]>;

pub struct Stitch {
    width: u32,
    frame_height: usize,
    rows: VecDeque<Row>,
    // Position of the last matched viewport within the stitched image.
    top: usize,
    undo: Option<Undo>,
}

// Only the seam (e.g. a fixed footer) needs a backup, not the whole frame.
struct Undo {
    top: usize,
    front: bool,
    added: usize,
    removed: Vec<Row>,
}

fn invalid_size() -> ImageError {
    ImageError::Parameter(ParameterError::from_kind(
        ParameterErrorKind::DimensionMismatch,
    ))
}

impl Stitch {
    pub fn new(frame: &RgbaImage) -> ImageResult<Self> {
        let (width, height) = frame.dimensions();
        if width == 0 || height == 0 {
            return Err(invalid_size());
        }
        super::check_rgba(width, height)?;
        Ok(Self {
            width,
            frame_height: height as usize,
            rows: frame
                .chunks_exact(width as usize * 4)
                .take(height as usize)
                .map(Box::from)
                .collect(),
            top: 0,
            undo: None,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.rows.len() as u32)
    }

    /// Unmatched frames and size errors leave the last good result intact.
    pub fn push(&mut self, frame: &RgbaImage) -> ImageResult<Step> {
        let h = self.frame_height;
        if frame.dimensions() != (self.width, h as u32) {
            return Err(invalid_size());
        }
        let rows = frame
            .chunks_exact(self.width as usize * 4)
            .take(h)
            .collect::<Vec<_>>();
        if self
            .rows
            .range(self.top..self.top + h)
            .zip(&rows)
            .all(|(a, b)| a.as_ref() == *b)
        {
            return Ok(Step::Unchanged);
        }
        let Some(top) = self.locate(&rows) else {
            return Ok(Step::NoMatch);
        };
        let front = top < 0;
        let extra = if front {
            top.unsigned_abs()
        } else {
            (top as usize + h).saturating_sub(self.rows.len())
        };
        if extra == 0 {
            self.top = top as usize;
            return Ok(Step::Unchanged);
        }
        super::check_rgba(self.width, (self.rows.len() + extra) as u32)?;

        // Split the overlap in half, keeping only the outermost header and footer.
        let cut = (h - extra) / 2;
        let added = extra + cut;
        let removed = if front {
            let removed = self.rows.drain(..cut).collect();
            for &row in rows[..added].iter().rev() {
                self.rows.push_front(row.into());
            }
            removed
        } else {
            let removed = self.rows.drain(self.rows.len() - cut..).collect();
            self.rows
                .extend(rows[h - added..].iter().copied().map(Box::from));
            removed
        };
        self.undo = Some(Undo {
            top: self.top,
            front,
            added,
            removed,
        });
        self.top = top.max(0) as usize;
        Ok(Step::Extended)
    }

    pub fn can_undo(&self) -> bool {
        self.undo.is_some()
    }

    /// Revert the most recent extension, including any replaced edge rows.
    pub fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.take() else {
            return false;
        };
        if edit.front {
            self.rows.drain(..edit.added);
            for row in edit.removed.into_iter().rev() {
                self.rows.push_front(row);
            }
        } else {
            self.rows.truncate(self.rows.len() - edit.added);
            self.rows.extend(edit.removed);
        }
        self.top = edit.top;
        true
    }

    pub fn finish(self) -> RgbaImage {
        let (width, height) = self.dimensions();
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for row in self.rows {
            pixels.extend_from_slice(&row);
        }
        RgbaImage::from_raw(width, height, pixels).unwrap()
    }

    // Search near the previous viewport, even when scrolling back over existing rows.
    fn locate(&self, frame: &[&[u8]]) -> Option<isize> {
        let h = self.frame_height;
        let start = self.top.saturating_sub(h);
        let end = (self.top + 2 * h).min(self.rows.len());
        let mut index = HashMap::with_capacity((end - start) * 4);
        for (y, row) in (start..end).zip(self.rows.range(start..end)) {
            for key in features(row) {
                // Blank lines and repeated table rules provide no position information.
                index
                    .entry(key)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(y));
            }
        }

        // Navigation bars can change height, fade or stay fixed as the page moves.
        // Vote only in the middle third of each candidate overlap, around the seam.
        let interior = |top: isize| {
            let start = (-top).max(0) as usize;
            let end = h.min(self.rows.len().saturating_add_signed(-top));
            if (end - start) * 5 < h {
                return 0..0;
            }
            let margin = (end - start) / 3;
            start + margin..end - margin
        };
        let mut votes = HashMap::new();
        for (y, row) in frame.iter().enumerate() {
            for key in features(row) {
                if let Some(&Some(old)) = index.get(&key) {
                    let top = old as isize - y as isize;
                    if interior(top).contains(&y) {
                        *votes.entry(top).or_insert(0) += 1;
                    }
                }
            }
        }
        let (&top, &count) = votes.iter().max_by_key(|(_, n)| *n)?;
        if count < 6 || votes.iter().any(|(&pos, &n)| pos != top && n * 2 >= count) {
            return None;
        }
        // Background pixels dominate a code editor or sparse table. Require support
        // from the distinctive parts of the overlap, not just matching whitespace.
        let region = interior(top);
        let old_start = region.start.checked_add_signed(top)?;
        let overlap = &frame[region];
        let covered = old_start..old_start + overlap.len();
        let available = index
            .values()
            .flatten()
            .filter(|row| covered.contains(row))
            .count();
        if count * 2 < available {
            return None;
        }
        let matches = self
            .rows
            .range(covered)
            .zip(overlap)
            .filter(|(old, new)| similar(old, new))
            .count();
        (matches * 3 >= overlap.len() * 2).then_some(top)
    }
}

// Independent horizontal bands let a local animation change without spoiling a row.
fn features(row: &[u8]) -> impl Iterator<Item = (usize, u64)> {
    let pixels = row.as_chunks::<4>().0;
    pixels
        .chunks(pixels.len().div_ceil(4))
        .enumerate()
        .map(|(band, part)| {
            let hash = part
                .iter()
                .step_by((part.len() / 64).max(1))
                .fold(0u64, |h, &p| {
                    (h ^ u32::from_ne_bytes(p) as u64).wrapping_mul(0x100_0000_01b3)
                });
            (band, hash)
        })
}

fn similar(a: &[u8], b: &[u8]) -> bool {
    let pairs = a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .step_by(13);
    let total = pairs.len();
    pairs.filter(|(a, b)| a == b).count() * 5 >= total * 4
}
