use super::*;

impl Surface<'_> {
    // Sample only the untouched source with projected exclusions already
    // flattened. Out-of-bounds and transparent samples have a neutral backing.
    pub(super) fn lens(
        &mut self,
        source: &[u8],
        a: Point,
        b: Point,
        r: f64,
        zoom: f64,
    ) -> Option<()> {
        let Some(clip) = self.clip(Rect::new(b.x - r, b.y - r, 2. * r, 2. * r)) else {
            return Some(());
        };
        let (width, height) = (self.width as usize, self.height as usize);
        let offset = self.origin;
        let source = source.as_chunks::<4>().0;
        let pixels = self.pixels().as_chunks_mut::<4>().0;
        for y in clip.y..clip.y + clip.h {
            let dy = height as f64 - y as f64 - 0.5 + offset.y - b.y;
            let sy = (height as f64 - (a.y + dy / zoom - offset.y)).floor() as isize;
            for x in clip.x..clip.x + clip.w {
                let dx = x as f64 + 0.5 + offset.x - b.x;
                let d2 = dx * dx + dy * dy;
                if d2 >= (r + 0.5) * (r + 0.5) {
                    continue;
                }
                let sx = (a.x + dx / zoom - offset.x).floor() as isize;
                let mut tone = [51, 51, 51, 255];
                if (sx as usize) < width && (sy as usize) < height {
                    let p = source[sy as usize * width + sx as usize];
                    let gray = ((255 - u16::from(p[3])) * 51 / 255) as u8;
                    for i in 0..3 {
                        tone[i] = p[i].saturating_add(gray);
                    }
                }
                let dest = &mut pixels[y * width + x];
                if d2 <= (r - 0.5) * (r - 0.5) {
                    *dest = tone;
                } else {
                    let blend = (r + 0.5 - d2.sqrt()).clamp(0., 1.);
                    for c in 0..4 {
                        dest[c] = ((1. - blend) * f64::from(dest[c]) + blend * f64::from(tone[c]))
                            .round() as u8;
                    }
                }
            }
        }
        Some(())
    }
}

impl Clip {
    // Select a deterministic jittered sample per cell, clamped to the
    // redaction itself. Blur smooths the coarse grid, never the source.
    // Memory is O(cells), with no whole-screen intermediate for a filter.
    pub(super) fn filter(self, pixels: &mut [u8], stride: usize, mark: &Shape) {
        const SIDE: usize = 64;
        let mut noise = [0; SIDE * SIDE * 2];
        let seed = paint::noise(mark.id, mark.style.strength, &mut noise);
        let step = seed.block as usize;
        let (ox, oy) = (seed.center.x as usize, seed.center.y as usize);
        let (cols, rows) = ((self.w + ox).div_ceil(step), (self.h + oy).div_ceil(step));
        let pixels = pixels.as_chunks_mut::<4>().0;
        let stride = stride / 4;
        let mut grid = Vec::with_capacity(cols * rows);
        let sample = |pos: usize, offset: usize, n: u8, limit: usize| {
            (pos * step + (step * usize::from(n) / 256))
                .saturating_sub(offset)
                .min(limit - 1)
        };
        for y in 0..rows {
            for x in 0..cols {
                let j = ((y % SIDE) * SIDE + x % SIDE) * 2;
                let px = self.x + sample(x, ox, noise[j], self.w);
                let py = self.y + sample(y, oy, noise[j + 1], self.h);
                grid.push(pixels[py * stride + px]);
            }
        }
        if mark.tool == MOSAIC {
            for y in 0..self.h {
                let row = &grid[((y + oy) / step) * cols..];
                let start = (self.y + y) * stride + self.x;
                for (x, p) in pixels[start..start + self.w].iter_mut().enumerate() {
                    *p = row[(x + ox) / step];
                }
            }
            return;
        }
        // Separable [1, 2, 1] twice gives a Gaussian-like kernel. Reconstruct
        // the blurred grid with bilinear weights in premultiplied space.
        let mut scratch = vec![[0; 4]; cols.max(rows)];
        for _ in 0..2 {
            for (lines, len, jump, advance) in [(rows, cols, 1, cols), (cols, rows, cols, 1)] {
                for i in 0..lines {
                    let start = i * advance;
                    for j in 0..len {
                        scratch[j] = grid[start + j * jump];
                    }
                    for j in 0..len {
                        grid[start + j * jump] = mix(
                            mix(
                                scratch[j.saturating_sub(1)],
                                scratch[(j + 1).min(len - 1)],
                                128,
                            ),
                            scratch[j],
                            128,
                        );
                    }
                }
            }
        }
        let axis = |offset: usize, len: usize| {
            let n = ((offset * 256 + 128) / step).saturating_sub(128);
            (
                (n / 256).min(len - 1),
                (n / 256 + 1).min(len - 1),
                (n % 256) as u16,
            )
        };
        let columns: Vec<_> = (0..self.w).map(|x| axis(x + ox, cols)).collect();
        for y in 0..self.h {
            let (a, b, t) = axis(y + oy, rows);
            for j in 0..cols {
                scratch[j] = mix(grid[a * cols + j], grid[b * cols + j], t);
            }
            let start = (self.y + y) * stride + self.x;
            for (dst, &(a, b, t)) in pixels[start..start + self.w].iter_mut().zip(&columns) {
                *dst = mix(scratch[a], scratch[b], t);
            }
        }
    }
}
#[inline]
fn mix(a: Pixel, b: Pixel, t: u16) -> Pixel {
    std::array::from_fn(|i| ((u16::from(a[i]) * (256 - t) + u16::from(b[i]) * t + 128) >> 8) as u8)
}
