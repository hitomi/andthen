//! Only the flattened image's normalized sealed rectangles may be persisted
//! on a clipboard record. Never copy editable source objects into this slot.
use andthen_core::Rect;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Sealed {
    version: i64,
    marks: Vec<()>,
    sealed_masks: Vec<[[f64; 2]; 2]>,
}

fn read(bytes: &[u8]) -> Result<Vec<Rect>, i32> {
    let value: Sealed = plist::from_bytes(bytes).map_err(|_| super::INVALID)?;
    if value.version != 1 || !value.marks.is_empty() {
        return Err(super::INVALID);
    }
    value
        .sealed_masks
        .into_iter()
        .map(|[[x, y], [w, h]]| {
            let rect = Rect::new(x, y, w, h);
            if !(w > 0.
                && h > 0.
                && x >= -1e-9
                && y >= -1e-9
                && rect.right() <= 1. + 1e-9
                && rect.top() <= 1. + 1e-9)
            {
                return Err(super::INVALID);
            }
            Ok(rect)
        })
        .collect()
}

pub(crate) fn validate(data: &[u8]) -> Result<(), i32> {
    read(data).map(drop)
}

pub(crate) fn encode(rects: &[Rect]) -> Result<Vec<u8>, i32> {
    let mut result = Vec::new();
    write_seal(rects, &mut result)?;
    Ok(result)
}

pub(crate) fn write_seal(rects: &[Rect], writer: impl std::io::Write) -> Result<(), i32> {
    let value = Sealed {
        version: 1,
        marks: vec![],
        sealed_masks: rects
            .iter()
            .map(|r| [[r.x, r.y], [r.width, r.height]])
            .collect(),
    };
    plist::to_writer_binary(writer, &value).map_err(|_| super::INVALID)
}

/// Convert a top-left pixel rectangle only after covering every touched cell.
/// Reading a seal projects it back into bottom-left pixels and rounds outwards.
/// On odd-sized rasters a division followed by that projection can land just
/// outside an integer edge. In that case, encode edges a few ulps inside the
/// covered cells so outward rounding returns exactly the same cells, repeatedly.
pub(crate) fn normalized_mask(rect: Rect, width: f64, height: f64) -> Rect {
    let (left, top) = (rect.x.floor(), rect.y.floor());
    let (right, bottom) = (rect.right().ceil(), rect.top().ceil());
    let result = Rect::new(
        left / width,
        top / height,
        (right - left) / width,
        (bottom - top) / height,
    );
    let x = result.x * width;
    let y = (1. - result.top()) * height;
    if x >= left
        && x + result.width * width <= right
        && y >= height - bottom
        && y + result.height * height <= height - top
    {
        return result;
    }
    let delta = 8. * f64::EPSILON;
    Rect::new(
        result.x + delta,
        result.y + delta,
        result.width - 2. * delta,
        result.height - 2. * delta,
    )
}
