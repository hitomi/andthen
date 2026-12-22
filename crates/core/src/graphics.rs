//! Shared geometry for captures, markup, recording previews and reference windows.
//! Application rasterization consumes these rules and platform font metrics.
use crate::{Point, Rect};

pub mod desktop;
pub mod history;
pub mod keyboard;
pub mod layout;
pub mod markup;
pub mod note;
pub mod output;
pub mod paint;
pub mod recognition;
pub mod selection;
pub mod session;
pub mod style;

fn center(r: Rect) -> Point {
    Point::new(r.x + r.width / 2., r.y + r.height / 2.)
}

fn expanded(r: Rect, amount: f64) -> Rect {
    Rect::new(
        r.x - amount,
        r.y - amount,
        r.width + 2. * amount,
        r.height + 2. * amount,
    )
}

// SAFETY contract at each ABI entry point: nonempty buffers are borrowed
// arrays of the declared type and count for the duration of the call.
