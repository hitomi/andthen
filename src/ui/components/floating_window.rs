use crate::platform::floating;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Root, WindowExt,
    notification::{Notification, NotificationDelivery},
};
use std::time::Duration;

#[derive(Default)]
pub(in crate::ui) struct FloatingWindow {
    frame: Option<Bounds<Pixels>>,
    placement: Option<Task<()>>,
}

impl FloatingWindow {
    pub(in crate::ui) async fn open<V: Render + 'static>(
        passive: bool,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
        cx: &mut AsyncApp,
    ) -> anyhow::Result<WindowHandle<Root>> {
        let options = WindowOptions {
            show: false,
            focus: false,
            kind: WindowKind::PopUp,
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            app_owns_titlebar_drag: true,
            ..Default::default()
        };
        cx.open_window(options, move |window, cx| {
            floating::configure(window, passive);
            let view = cx.new(|cx| build(window, cx));
            cx.new(|cx| Root::new(view, window, cx).bg(transparent_black()))
        })
        .await
    }

    pub(in crate::ui) fn frame(&self) -> Option<Bounds<Pixels>> {
        self.frame
    }

    // Use native desktop units, including the target display's scale.
    pub(in crate::ui) fn place(
        &mut self,
        frame: Option<Bounds<Pixels>>,
        window: &Window,
        cx: &App,
    ) -> bool {
        if self.frame == frame {
            return false;
        }
        self.frame = frame;
        self.placement = floating::place(window, frame, cx);
        true
    }
}

/// GPUI uses display-local points on macOS and scaled desktop coordinates on Windows.
pub(in crate::ui) fn pointer_display(
    cx: &App,
) -> Option<(std::rc::Rc<dyn PlatformDisplay>, Point<Pixels>)> {
    let mouse = floating::pointer();
    cx.displays().into_iter().find_map(|display| {
        let desktop = crate::platform::capture::desktop(display.id());
        if desktop.is_empty() || !desktop.contains(&mouse) {
            return None;
        }
        let logical = display.bounds();
        let scale = desktop.size.width / logical.size.width;
        Some((display, logical.origin + (mouse - desktop.origin) / scale))
    })
}

fn pointer_frame(
    extent: Size<Pixels>,
    cx: &App,
    place: impl FnOnce(Bounds<Pixels>, Point<Pixels>) -> Point<Pixels>,
) -> Option<Bounds<Pixels>> {
    let (display, mouse) = pointer_display(cx)?;
    let area = display.visible_bounds();
    let limit = area.bottom_right() - point(extent.width, extent.height);
    let origin = place(area, mouse).min(&limit).max(&area.origin);
    let desktop = crate::platform::capture::desktop(display.id());
    let logical = display.bounds();
    let scale = desktop.size.width / logical.size.width;
    Some(Bounds::new(
        desktop.origin + (origin - logical.origin) * scale,
        extent.map(|v| v * scale),
    ))
}

pub(in crate::ui) fn bottom_right(
    extent: Size<Pixels>,
    inset: Pixels,
    cx: &App,
) -> Option<Bounds<Pixels>> {
    pointer_frame(extent, cx, |area, _| {
        area.bottom_right() - point(extent.width + px(18.), extent.height + inset)
    })
}

pub(in crate::ui) fn near_pointer(extent: Size<Pixels>, cx: &App) -> Option<Bounds<Pixels>> {
    pointer_frame(extent, cx, |area, mouse| {
        let gap = px(28.);
        let y = if mouse.y + gap + extent.height <= area.bottom() {
            mouse.y + gap
        } else {
            mouse.y - gap - extent.height
        };
        point(mouse.x - extent.width / 2., y)
    })
}

// Global shortcuts also run while our regular windows are closed.
struct Notice {
    panel: FloatingWindow,
    passive: bool,
}

impl Render for Notice {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub(crate) fn warn(message: &str, cx: &App) {
    let notice = Notification::warning(message.to_owned())
        .id::<Notice>()
        .closable(false)
        .timeout(Some(Duration::from_secs(2)));
    show_notice(notice, true, cx);
}

pub(crate) fn notify(notice: Notification, cx: &App) {
    show_notice(notice, false, cx);
}

fn show_notice(notice: Notification, passive: bool, cx: &App) {
    let settings = &cx.theme().notification;
    let width = settings.width + settings.margins.left + settings.margins.right;
    // Keep brief, click-through warnings above the stack of actionable notices.
    let height = px(160.);
    let inset = if passive { height } else { px(0.) };
    let Some(frame) = bottom_right(size(width, height), inset, cx) else {
        return;
    };
    let notice = notice
        .placement(Anchor::BottomRight)
        .delivery(NotificationDelivery::InApp)
        .on_close(|window, cx| {
            if window.notifications(cx).is_empty() {
                window.remove_window();
            }
        });
    cx.spawn(async move |cx| {
        let existing = cx.update(|cx| {
            cx.windows().into_iter().find_map(|handle| {
                let root = handle.downcast::<Root>()?.read(cx).ok()?;
                let view = root.view().clone().downcast::<Notice>().ok()?;
                let notice = view.read(cx);
                (notice.passive == passive && notice.panel.frame() == Some(frame)).then_some(handle)
            })
        });
        let handle = if let Some(window) = existing {
            window
        } else {
            let Ok(window) = FloatingWindow::open(
                passive,
                move |window, cx| {
                    let mut panel = FloatingWindow::default();
                    panel.place(Some(frame), window, cx);
                    Notice { panel, passive }
                },
                cx,
            )
            .await
            else {
                return;
            };
            window.into()
        };
        let _ = handle.update(cx, |_, window, cx| {
            window.push_notification(notice, cx);
        });
    })
    .detach();
}
