mod steps;
mod window;
mod zoom;

use super::viewer::Viewer;
pub use super::viewer::{Source, VideoOptions};
use gpui::*;
use steps::DEFAULTS;
use uuid::Uuid;
pub use window::Handle;

actions!(pin, [ResetSize]);

/// Logical pixels from the top-left of the full display, including its menu bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub display: Uuid,
    pub origin: Point<Pixels>,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub position: Option<Position>,
    /// Percent, from 10 to 100.
    pub opacity: i32,
    /// Percent of the initial content size.
    pub zoom: i32,
    pub visible: bool,
    pub folded: bool,
    pub shadow: bool,
    pub rounded: bool,
    pub wheel_opacity: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            position: None,
            opacity: 100,
            zoom: 100,
            visible: true,
            folded: false,
            shadow: DEFAULTS.shadow,
            rounded: DEFAULTS.rounded,
            wheel_opacity: false,
        }
    }
}

/// Await the task to manage the pin, or detach it to leave the window independent.
/// A video opens from the beginning in its own player, inheriting mute and loop settings.
pub fn open(
    source: impl Into<Source>,
    options: Options,
    cx: &mut App,
) -> Task<anyhow::Result<Handle>> {
    let source = source.into();
    cx.spawn(async move |cx| {
        let viewer = source.load(options.visible && !options.folded, cx).await?;
        window::open(viewer, options, cx).await
    })
}
