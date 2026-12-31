mod image;
mod markdown;
mod source;
mod text;
mod video;
use super::actions;
use andthen::Content;
use gpui::{prelude::*, *};
use gpui_component::native_menu::NativeMenu;
use gpui_kit_assets::IconName;
pub use image::ImageViewer;
pub(super) use markdown::preserve_breaks;
pub use source::Source;
pub(super) use text::TextDisplay;
pub use text::TextViewer;
pub use video::{Video, VideoOptions};

pub(crate) struct ViewerSize(pub Size<Pixels>);

pub(super) type Tool = (&'static str, IconName, &'static dyn Action);

pub struct ViewActions {
    pub focus: FocusHandle,
    pub follow_up: Option<(&'static str, &'static str)>,
    pub content: &'static [Tool],
    pub empty: bool,
    // Independent of the current content, e.g. running or stopping a script.
    pub trailing: Option<Tool>,
}

pub trait ViewTools {
    fn actions(&self, cx: &App) -> ViewActions;
    fn menu(&self, menu: NativeMenu, cx: &App) -> NativeMenu;
}

pub(in crate::ui) fn wheel_browses(event: &ScrollEvent, cx: &App) -> bool {
    cx.global::<crate::preferences::Preferences>()
        .library
        .wheel_browse
        != event.modifiers.alt
}

pub enum Viewer {
    Image(Entity<ImageViewer>),
    Text(TextViewer),
    Video(Entity<Video>),
    View {
        view: AnyView,
        tools: Option<Box<dyn ViewTools>>,
    },
}

impl Viewer {
    pub(crate) fn watch_size<T: 'static>(
        &self,
        window: &Window,
        cx: &mut Context<T>,
        resize: fn(&mut T, Size<Pixels>, &Window, &mut Context<T>),
    ) {
        fn watch<T: 'static, V: EventEmitter<ViewerSize> + 'static>(
            entity: &Entity<V>,
            window: &Window,
            cx: &mut Context<T>,
            resize: fn(&mut T, Size<Pixels>, &Window, &mut Context<T>),
        ) {
            cx.observe(entity, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(entity, window, move |this, _, event: &ViewerSize, w, cx| {
                resize(this, event.0, w, cx)
            })
            .detach();
        }
        match self {
            Self::Image(image) => watch(image, window, cx, resize),
            Self::Video(video) => watch(video, window, cx, resize),
            _ => {}
        }
    }

    pub(crate) fn embedded(&self, cx: &App) -> AnyElement {
        match self {
            Self::Image(image) => image.clone().into_any_element(),
            Self::Video(video) => video.clone().into_any_element(),
            Self::Text(text) => text.view(false, false, cx).into_any_element(),
            Self::View { view, .. } => view.clone().into_any_element(),
        }
    }

    pub(crate) fn initial_size(&self, cx: &App) -> Size<Pixels> {
        match self {
            Self::Image(image) => image.read(cx).size(),
            Self::Video(_) => size(px(520.), px(292.)),
            Self::Text(_) | Self::View { .. } => size(px(390.), px(320.)),
        }
    }

    pub(crate) fn free_resize(&self) -> bool {
        matches!(self, Self::Text(_) | Self::View { .. })
    }

    pub(crate) fn can_drag(&self, position: Point<Pixels>) -> bool {
        !self.free_resize() || position.y <= text::HEADER
    }

    pub(crate) fn set_suspended(&self, folded: bool, cx: &mut App) {
        if let Self::Video(video) = self {
            video.update(cx, |video, _| video.set_suspended(folded));
        }
    }

    pub(super) fn actions(&self, focus: &FocusHandle, folded: bool, cx: &App) -> ViewActions {
        let (mime, content): (_, &'static [Tool]) = match self {
            Self::Image(_) => (
                Some("image/png"),
                &[
                    ("global.copy", IconName::Copy, &image::ImageAction::Copy),
                    ("image.edit", IconName::Pencil, &image::ImageAction::Edit),
                ],
            ),
            Self::Text(_) => (
                Some(Content::PLAIN_TEXT_MIME),
                &[("viewer.copy_source", IconName::Copy, &text::CopyText)],
            ),
            Self::View {
                tools: Some(tools), ..
            } if !folded => return tools.actions(cx),
            _ => (None, &[]),
        };
        ViewActions {
            focus: focus.clone(),
            follow_up: mime
                .filter(|mime| actions::available(mime, cx))
                .map(|mime| ("actions.title", mime)),
            content,
            empty: false,
            trailing: None,
        }
    }

    pub(super) fn menu(&self, menu: NativeMenu, folded: bool, cx: &App) -> NativeMenu {
        match self {
            Self::Video(video) if !folded => video.read(cx).menu(menu),
            Self::View {
                tools: Some(tools), ..
            } if !folded => tools.menu(menu, cx),
            _ => menu,
        }
    }

    pub(crate) fn frame(
        &self,
        folded: bool,
        content: Size<Pixels>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> impl FnOnce(Corners<Pixels>, f32) -> Div + use<> {
        let focus = focus.clone();
        let body: Box<dyn FnOnce(Corners<Pixels>, f32) -> Div> = match self {
            Self::View { view, .. } => {
                let card = text::card(!folded, cx);
                let body = if folded {
                    use gpui_component::{ActiveTheme, Icon};
                    card.items_center()
                        .justify_center()
                        .text_color(cx.theme().sidebar_primary)
                        .child(Icon::new(IconName::AppWindow).size(crate::ui::theme::ICON))
                } else {
                    card.child(view.clone())
                };
                Box::new(move |_, _| body)
            }
            Self::Image(image) => {
                Box::new(image.update(cx, |image, cx| image.pin(content, folded, window, cx)))
            }
            Self::Text(text) => {
                let body = text.view(folded, true, cx);
                Box::new(move |_, _| body)
            }
            Self::Video(video) => {
                let mode = if folded {
                    video::Presentation::Tile
                } else {
                    video::Presentation::Pin
                };
                Box::new(video.update(cx, |video, cx| video.view(mode, window, cx)))
            }
        };
        move |corners, opacity| {
            body(corners, opacity)
                .rounded_t(corners.top_left)
                .rounded_b(corners.bottom_left)
                .track_focus(&focus)
        }
    }
}
