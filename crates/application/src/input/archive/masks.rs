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
    let value = Sealed {
        version: 1,
        marks: vec![],
        sealed_masks: rects
            .iter()
            .map(|r| [[r.x, r.y], [r.width, r.height]])
            .collect(),
    };
    let mut result = Vec::new();
    plist::to_writer_binary(&mut result, &value).map_err(|_| super::INVALID)?;
    Ok(result)
}
