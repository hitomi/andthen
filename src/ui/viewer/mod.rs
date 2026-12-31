mod image;
mod markdown;
mod source;
mod text;
mod video;
use super::actions;
use gpui::{prelude::*, *};
use gpui_component::native_menu::NativeMenu;
pub use image::ImageViewer;
pub(super) use markdown::preserve_breaks;
pub use source::Source;
pub(super) use text::TextDisplay;
pub use text::TextViewer;
pub use video::{Video, VideoOptions};

pub(crate) struct ViewerSize(pub Size<Pixels>);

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
    View(AnyView),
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
            Self::View(view) => view.clone().into_any_element(),
        }
    }

    pub(crate) fn initial_size(&self, cx: &App) -> Size<Pixels> {
        match self {
            Self::Image(image) => image.read(cx).size(),
            Self::Video(_) => size(px(520.), px(292.)),
            Self::Text(_) | Self::View(_) => size(px(390.), px(320.)),
        }
    }

    pub(crate) fn free_resize(&self) -> bool {
        matches!(self, Self::Text(_) | Self::View(_))
    }

    pub(crate) fn can_drag(&self, position: Point<Pixels>) -> bool {
        match self {
            Self::Text(text) => text.can_drag(position),
            Self::View(_) => position.y <= crate::ui::theme::CONTROL_HEIGHT,
            _ => true,
        }
    }

    pub(crate) fn set_suspended(&self, folded: bool, cx: &mut App) {
        if let Self::Video(video) = self {
            video.update(cx, |video, _| video.set_suspended(folded));
        }
    }

    pub(crate) fn menu(&self, menu: NativeMenu, folded: bool, cx: &App) -> NativeMenu {
        let (menu, mime) = match self {
            Self::Image(_) => (image::menu(menu), "image/png"),
            Self::Text(text) => (text.menu(menu), "text/plain"),
            Self::Video(video) if !folded => return video.read(cx).menu(menu),
            _ => return menu,
        };
        let next = actions::native_menu(mime, cx, |action| Box::new(action));
        if next.is_empty() {
            menu
        } else {
            menu.submenu(rust_i18n::t!("actions.title").into_owned(), next)
        }
    }

    pub(crate) fn frame(
        &self,
        folded: bool,
        content: Size<Pixels>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> impl FnOnce(Pixels, f32) -> Div + use<> {
        let focus = focus.clone();
        let body: Box<dyn FnOnce(Pixels, f32) -> Div> = match self {
            Self::View(_) if folded => {
                use gpui_component::{ActiveTheme, Icon};
                let background = cx.theme().background;
                let foreground = cx.theme().sidebar_primary;
                Box::new(move |radius, _| {
                    div()
                        .size_full()
                        .rounded(radius)
                        .bg(background)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(foreground)
                        .child(
                            Icon::new(gpui_kit_assets::IconName::AppWindow)
                                .size(crate::ui::theme::ICON),
                        )
                })
            }
            Self::View(view) => {
                let view = view.clone();
                Box::new(move |_, _| div().size_full().child(view))
            }
            Self::Image(image) => {
                Box::new(image.update(cx, |image, cx| image.pin(content, folded, window, cx)))
            }
            Self::Text(text) => {
                let body = text.view(folded, true, cx);
                Box::new(move |radius, _| body.rounded(radius))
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
        move |radius, opacity| body(radius, opacity).track_focus(&focus)
    }
}
