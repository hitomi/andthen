//! Portable AndThen rules. No UI, platform hooks or storage access.
pub mod actions;
pub mod browse;
pub mod canvas;
mod clipboard;
pub mod completion;
pub mod content;
mod geometry;
pub mod graphics;
pub mod input;
pub mod intelligence;
pub mod operation;
pub mod palette;
pub mod pins;
pub mod recording;
pub mod redaction;
pub mod search;
pub mod storage;
pub mod volume;
pub use geometry::{Point, Rect};
mod parameters;

pub use clipboard::{ClipboardCategory, ClipboardFilter};
pub use parameters::{ActionParameter, DefaultSource, ParameterIssue, ParameterKind};

use serde::{Deserialize, Serialize};

/// Keep an explicit text copy across subsequent edits and failed copy attempts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CaptureDelivery {
    #[default]
    CopyImage,
    SaveOnly,
}

impl CaptureDelivery {
    pub fn after_text_copy(self, succeeded: bool) -> Self {
        if succeeded { Self::SaveOnly } else { self }
    }
}

// Foundation's whitespacesAndNewlines also includes ZERO WIDTH SPACE.
fn whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{200b}'
}
