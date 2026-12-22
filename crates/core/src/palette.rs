//! Dominant colors from straight-alpha sRGB rows. The platform passes a
//! clipped, already masked region, excluding any unused row padding.
use std::{cmp::Reverse, collections::HashMap};

type Pixel = [u8; 4];
type Row<'a> = &'a [Pixel];

#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
pub struct Color {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
}

impl Color {
    fn distance(self, other: Self) -> f64 {
        let r = self.red - other.red;
        let g = self.green - other.green;
        let b = self.blue - other.blue;
        r * r + g * g + b * b
    }

    fn similar(self, other: Self) -> bool {
        (self.red - other.red).abs() < 1.5 / 255.0
            && (self.green - other.green).abs() < 1.5 / 255.0
            && (self.blue - other.blue).abs() < 1.5 / 255.0
    }
}

#[derive(Clone, Copy, Default)]
struct Group {
    sum: Color,
    count: usize,
}

impl Group {
    fn add(&mut self, color: Color, n: usize) {
        self.count += n;
        self.sum.red += color.red * n as f64;
        self.sum.green += color.green * n as f64;
        self.sum.blue += color.blue * n as f64;
    }

    fn average(self) -> Color {
        let n = self.count.max(1) as f64;
        Color {
            red: self.sum.red / n,
            green: self.sum.green / n,
            blue: self.sum.blue / n,
        }
    }
}

#[derive(Default)]
struct Histogram {
    bins: HashMap<u32, Group>,
    quantized: bool,
}

impl Histogram {
    fn bin(&mut self, c: Color, weight: usize) {
        let key =
            ((c.red * 31.0) as u32) << 10 | ((c.green * 31.0) as u32) << 5 | (c.blue * 31.0) as u32;
        self.bins.entry(key).or_default().add(c, weight);
    }

    fn add(&mut self, rgb: u32, weight: usize, limit: usize) {
        let [r, g, b, _] = rgb.to_le_bytes();
        const SCALE: f64 = 1.0 / 255.0;
        let c = Color {
            red: r as f64 * SCALE,
            green: g as f64 * SCALE,
            blue: b as f64 * SCALE,
        };
        if self.quantized {
            return self.bin(c, weight);
        }
        let key = u32::from_be_bytes([0, r, g, b]);
        self.bins.entry(key).or_default().add(c, weight);
        if self.bins.len() > limit.max(64) {
            self.quantized = true;
            let mut groups: Vec<_> = self.bins.drain().collect();
            groups.sort_unstable_by_key(|x| x.0);
            for (_, g) in groups {
                self.bin(g.average(), g.count);
            }
        }
    }

    // Combine identical rows, then runs of equal visible RGB. A hash
    // collision flushes the previous color with its full weight.
    fn runs(
        &mut self,
        rows: &[Row<'_>],
        limit: usize,
        bounded: bool,
        cancelled: &impl Fn() -> bool,
    ) -> bool {
        let mut cache = [(u32::MAX, 0usize); 256];
        let mut y = 0;
        while y < rows.len() {
            if cancelled() {
                return false;
            }
            let first = y;
            let row = rows[y];
            y += 1;
            while y < rows.len() && rows[y] == row {
                if y % 64 == 0 && cancelled() {
                    return false;
                }
                y += 1;
            }
            let mut x = 0;
            while x < row.len() {
                let start = x;
                let rgb = key(row[x]);
                x += 1;
                while x < row.len() && key(row[x]) == rgb {
                    x += 1;
                }
                if rgb == u32::MAX {
                    continue;
                }
                let weight = (y - first) * (x - start);
                let slot = (rgb.wrapping_mul(2_654_435_761) >> 24) as usize;
                let (old, n) = cache[slot];
                if old == rgb {
                    cache[slot].1 += weight;
                } else {
                    if n > 0 {
                        self.add(old, n, limit);
                        if bounded && self.quantized {
                            return false;
                        }
                    }
                    cache[slot] = (rgb, weight);
                }
            }
        }
        for (rgb, n) in cache {
            if n > 0 {
                self.add(rgb, n, limit);
                if bounded && self.quantized {
                    return false;
                }
            }
        }
        true
    }

    fn colors(self, limit: usize, cancelled: &impl Fn() -> bool) -> Vec<Color> {
        let mut bins: Vec<_> = self.bins.into_iter().collect();
        bins.sort_unstable_by_key(|(key, g)| (Reverse(g.count), *key));
        let bins: Vec<_> = bins
            .into_iter()
            .map(|(_, g)| (g.average(), g.count))
            .collect();
        if !self.quantized {
            // Preserve the most common actual sample when ColorSync dithers
            // a solid fill by one level per channel.
            let mut exact: Vec<(Color, usize)> = Vec::new();
            for &(color, n) in &bins {
                if let Some(entry) = exact.iter_mut().find(|(c, _)| c.similar(color)) {
                    entry.1 += n;
                } else {
                    exact.push((color, n));
                }
            }
            if exact.len() <= limit {
                exact.sort_by_key(|x| Reverse(x.1));
                return exact.into_iter().map(|x| x.0).collect();
            }
        }

        // Seed weighted k-means with the most frequent bin, then the
        // highest-scoring distance from the existing centers.
        let mut centers = vec![bins[0].0];
        let mut nearest = vec![f64::INFINITY; bins.len()];
        while centers.len() < limit.min(bins.len()) {
            if cancelled() {
                return vec![];
            }
            let last = centers[centers.len() - 1];
            let mut best = 0.0;
            let mut next = None;
            for (&(color, n), minimum) in bins.iter().zip(nearest.iter_mut()) {
                *minimum = minimum.min(color.distance(last));
                let score = *minimum * (n as f64).sqrt();
                if score > best {
                    best = score;
                    next = Some(color);
                }
            }
            let Some(color) = next else { break };
            centers.push(color);
        }
        let mut groups = Vec::new();
        for _ in 0..5 {
            if cancelled() {
                return vec![];
            }
            groups = vec![Group::default(); centers.len()];
            for &(color, n) in &bins {
                let mut nearest = 0;
                let mut best = f64::INFINITY;
                for (i, c) in centers.iter().enumerate() {
                    let d = color.distance(*c);
                    if d < best {
                        nearest = i;
                        best = d;
                    }
                }
                groups[nearest].add(color, n);
            }
            groups.retain(|g| g.count > 0);
            let updated: Vec<_> = groups.iter().map(|g| g.average()).collect();
            if updated == centers {
                break;
            }
            centers = updated;
        }
        groups.sort_by_key(|g| Reverse(g.count));
        groups.into_iter().map(Group::average).collect()
    }
}

fn key(pixel: Pixel) -> u32 {
    if pixel[3] == 0 {
        u32::MAX
    } else {
        u32::from_le_bytes(pixel) & 0x00ff_ffff
    }
}

pub fn palette(rows: &[Row<'_>], limit: usize, cancelled: impl Fn() -> bool) -> Vec<Color> {
    let width = rows.first().map_or(0, |row| row.len());
    if width == 0 || limit == 0 || rows.iter().any(|row| row.len() != width) {
        return vec![];
    }
    let Some(count) = width.checked_mul(rows.len()) else {
        return vec![];
    };
    let samples = count.min(25_000);
    let mut histogram = Histogram::default();
    if !histogram.runs(rows, limit, count > samples, &cancelled) {
        if cancelled() {
            return vec![];
        }
        histogram = Histogram::default();
        // A deterministic sample per equal-area interval avoids aliasing
        // periodic patterns. Sparse crops fall back to a full scan.
        let mut seed = 173u32;
        let mut visible = 0;
        let boundary = |i: usize| (i as u128 * count as u128 / samples as u128) as usize;
        for i in 0..samples {
            if i % 512 == 0 && cancelled() {
                return vec![];
            }
            let first = boundary(i);
            let span = boundary(i + 1) - first;
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let index = first + ((seed as u128 * span as u128) >> 32) as usize;
            let rgb = key(rows[index / width][index % width]);
            if rgb != u32::MAX {
                histogram.add(rgb, span, limit);
                visible += 1;
            }
        }
        if visible < 64 {
            histogram = Histogram::default();
            if !histogram.runs(rows, limit, false, &cancelled) {
                return vec![];
            }
        }
    }
    histogram.colors(limit, &cancelled)
}
