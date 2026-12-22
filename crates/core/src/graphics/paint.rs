//! The renderer and hit tester use the same stacking order. Core Graphics
//! and other backends retain their own text metrics and filter primitives.
use super::{Point, markup::*};

#[derive(Default, Copy, Clone, Debug)]
#[repr(C)]
pub struct Order {
    pub ordinary: usize,
    pub filters: usize,
    pub protect_lens: bool,
}

/// Ordinary layers, then filters, then solid redactions. Before a filter reads
/// its input, solid masks must already hide the underlying pixels.
pub fn order(tools: &[u8], indices: &mut [usize]) -> Order {
    let mut plan = Order::default();
    for tool in tools {
        match *tool {
            MASK => (),
            MOSAIC | BLUR => plan.filters += 1,
            _ => {
                plan.ordinary += 1;
                plan.protect_lens |= *tool == LENS;
            }
        }
    }
    let mut positions = [0, plan.ordinary, plan.ordinary + plan.filters];
    for (i, &tool) in tools.iter().enumerate() {
        let group = match tool {
            MASK => 2,
            MOSAIC | BLUR => 1,
            _ => 0,
        };
        indices[positions[group]] = i;
        positions[group] += 1;
    }
    plan
}

#[repr(C)]
pub struct Noise {
    pub block: f64,
    pub center: Point,
}

/// Stable per-mark displacement across preview, undo and later edits.
/// This is a visual effect. Only an opaque mask entirely covers a region.
pub fn noise(id: [u8; 16], strength: f64, out: &mut [u8]) -> Noise {
    let block = strength.round().max(2.);
    let offset = |n: u8| (f64::from(n) * block / 256.).floor();
    let mut seed = id
        .iter()
        .fold(0_u32, |s, &v| s.wrapping_mul(16_777_619) ^ u32::from(v));
    for byte in out {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (seed >> 24) as u8;
    }
    Noise {
        block,
        center: Point::new(offset(id[0]), offset(id[1])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_precede_solids_and_lenses_always_require_protected_input() {
        let mut indices = [0; 6];
        let plan = order(&[MASK, NUMBER, LENS, BLUR, MASK, MOSAIC], &mut indices);
        assert_eq!(indices, [1, 2, 3, 5, 0, 4]);
        assert_eq!(
            (plan.ordinary, plan.filters, plan.protect_lens),
            (2, 2, true)
        );
    }
    #[test]
    fn sampling_reproduces_the_saved_mark_pattern() {
        let mut bytes = [0; 4];
        let pattern = noise([0; 16], 14., &mut bytes);
        assert_eq!(pattern.center, Point::default());
        assert_eq!(bytes, [60, 71, 209, 170]);
        let first = bytes;
        noise([7; 16], 14., &mut bytes);
        assert_ne!(bytes, first);
    }
}
