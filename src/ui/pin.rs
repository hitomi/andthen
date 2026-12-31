mod steps;
mod window;
mod zoom;

use super::viewer::Viewer;
pub use super::viewer::{Source, VideoOptions};
pub(super) use crate::platform::pin::set_on_top;
use andthen::Content;
use gpui::*;
pub use steps::Steps;
use uuid::Uuid;
pub use window::Handle;

actions!(pin, [ResetSize]);

/// Logical pixels from the top-left of the full display, including its menu bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub display: Uuid,
    pub origin: Point<Pixels>,
}

impl Position {
    pub(super) fn from_window(window: &Window, cx: &App) -> anyhow::Result<Self> {
        let display = window
            .display(cx)
            .ok_or_else(|| anyhow::anyhow!("No display available"))?;
        Ok(Self {
            display: display.uuid()?,
            origin: window.bounds().origin - display.bounds().origin,
        })
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    #[serde(skip)]
    pub position: Option<Position>,
    /// Explicit logical size at 100%, independent of the default longest edge.
    #[serde(skip)]
    pub initial_size: Option<Size<Pixels>>,
    /// Percent, from 10 to 100.
    pub opacity: i32,
    /// Percent of the initial content size.
    pub zoom: i32,
    #[serde(skip)]
    pub visible: bool,
    pub folded: bool,
    pub toolbar: bool,
    pub original_image_size: bool,
    pub shadow: bool,
    pub rounded: bool,
    pub wheel_opacity: bool,
    pub max_initial_size: i32,
    pub folded_size: i32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            position: None,
            initial_size: None,
            opacity: 100,
            zoom: 100,
            visible: true,
            folded: false,
            toolbar: false,
            original_image_size: false,
            shadow: true,
            rounded: true,
            wheel_opacity: false,
            max_initial_size: 520,
            folded_size: 48,
        }
    }
}

pub(super) fn label(mime: &str) -> Option<&'static str> {
    match mime {
        Content::PLAIN_TEXT_MIME => Some("pin.text"),
        _ if Content::is_markdown(mime) => Some("pin.note"),
        _ if mime.starts_with("image/") => Some("image.pin"),
        _ if mime.starts_with("video/") => Some("pin.video"),
        _ => None,
    }
}

/// Await the task to manage the pin, or detach it to leave the window independent.
/// A video opens from the beginning in its own player, inheriting mute and loop settings.
pub fn open(
    source: impl Into<Source>,
    mut options: Options,
    cx: &mut App,
) -> Task<anyhow::Result<Handle>> {
    // Remember the trigger location before loading the image or video.
    if options.position.is_none()
        && let Some((display, mouse)) = super::components::floating_window::pointer_display(cx)
        && let Ok(id) = display.uuid()
    {
        let offset = point(px(18.), px(18.));
        options.position = Some(Position {
            display: id,
            origin: (mouse - display.bounds().origin - offset).max(&Point::default()),
        });
    }
    let source = source.into();
    cx.spawn(async move |cx| {
        let viewer = source.load(options.visible && !options.folded, cx).await?;
        window::open(viewer, options, cx).await
    })
}
