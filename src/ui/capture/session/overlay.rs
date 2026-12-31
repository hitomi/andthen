use super::super::{desktop_point, toolbar::Toolbar};
use super::*;
use crate::ui::components::floating_window::FloatingWindow;
use gpui_component::{WindowExt, notification::Notification};
use loupe::LoupeWindow;

pub(super) fn picked(color: Option<String>, cx: &mut App) {
    cx.defer(move |cx| {
        let notification = match color {
            Some(color) => Notification::success(
                rust_i18n::t!("capture.copied_color", color = color).into_owned(),
            ),
            None => Notification::warning(rust_i18n::t!("capture.pick_failed").into_owned()),
        };
        notify(notification, cx);
    });
}

pub(super) fn warn(message: String, cx: &mut App) {
    notify(Notification::warning(message), cx);
}

fn notify(notification: Notification, cx: &mut App) {
    let Some(session) = cx.try_global::<CaptureSession>() else {
        return;
    };
    let context = &session.context;
    let index = context
        .screens
        .iter()
        .position(|s| s.bounds.contains(&context.pointer.get()))
        .unwrap_or_default();
    if let Some(window) = context.windows.get(index).copied() {
        let _ = window.update(cx, |_, window, cx| {
            window.push_notification(notification, cx);
        });
    }
}

pub(super) async fn select(
    receiver: async_channel::Receiver<Completion>,
    cx: &mut AsyncApp,
) -> Option<Completion> {
    #[cfg(target_os = "macos")]
    if !cx.update(|cx| capture::request_access(cx)) {
        return None;
    }
    let displays = cx.update(|cx| cx.displays());
    let ids = displays.iter().map(|d| d.id()).collect::<Vec<_>>();
    let frozen = capture::targets();
    let Some(screens) = super::super::freeze(&ids, &[], cx).await else {
        cx.update(|cx| crate::ui::warn(&rust_i18n::t!("capture.start_failed"), cx));
        return None;
    };
    cx.update(|cx| {
        let context = &mut cx.global_mut::<CaptureSession>().context;
        context.screens = screens;
        context.frozen = frozen;
    });
    let mut windows = Vec::new();
    for (index, display) in displays.iter().enumerate() {
        let id = display.id();
        let bounds = display.bounds();
        let options = WindowOptions {
            display_id: Some(id),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            inactive_frame_interval: None,
            // The frozen image fills the panel, but apps behind it must keep rendering for F5.
            window_background: WindowBackgroundAppearance::Transparent,
            titlebar: None,
            is_movable: false,
            is_resizable: false,
            ..Default::default()
        };
        let opened = cx
            .open_window(options, move |window, cx| {
                capture::place(window, id);
                let view = cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    let session = cx.global_mut::<CaptureSession>();
                    let p = window.mouse_position();
                    if Rect::new(Pos::default(), window.viewport_size()).contains(&p) {
                        let pointer =
                            desktop_point(session.context.screens[index].bounds, p, window);
                        session.context.pointer.set(pointer);
                        session.refresh_target();
                    }
                    let result = session.context.result.clone();
                    let mut last_preview = None;
                    cx.observe_global::<CaptureSession>(move |_, cx| {
                        let Some(session) = cx.try_global::<CaptureSession>() else {
                            return;
                        };
                        #[cfg(windows)]
                        let preview = session.screen_preview(index);
                        #[cfg(target_os = "macos")]
                        let preview = session
                            .preview()
                            .filter(|r| r.intersects(&session.context.screens[index].bounds));
                        let editor = session.selected().and_then(Selected::active_editor);
                        let key = (
                            std::mem::discriminant(&session.state),
                            session.context.display_mode,
                            session.confirming(),
                            session.transparent_refresh(),
                            preview,
                            session.picking(),
                            editor.map(|e| e.entity_id()),
                            session.cursor(index),
                        );
                        if last_preview.replace(key) != Some(key) {
                            cx.notify();
                        }
                    })
                    .detach();
                    cx.on_release(move |_view: &mut Viewport, _| {
                        #[cfg(windows)]
                        _view.show_camera(false);
                        result.close();
                    })
                    .detach();
                    Viewport {
                        motion: Default::default(),
                        #[cfg(windows)]
                        camera_visible: false,
                        index,
                        focus,
                    }
                });
                cx.new(|cx| gpui_component::Root::new(view, window, cx).bg(transparent_black()))
            })
            .await;
        match opened {
            Ok(handle) => windows.push(handle),
            Err(error) => {
                eprintln!("Could not open screenshot window: {error}");
                break;
            }
        }
    }
    let ready = windows.len() == displays.len() && !windows.is_empty();
    if ready {
        for panel in [
            FloatingWindow::open(false, Toolbar::new, cx).await,
            FloatingWindow::open(true, LoupeWindow::new, cx).await,
        ] {
            match panel {
                Ok(handle) => windows.push(handle),
                Err(error) => eprintln!("Could not open screenshot panel: {error}"),
            }
        }
    }
    #[cfg(target_os = "macos")]
    let mut previous = None;
    let result = if ready {
        cx.update(|cx| {
            cx.global_mut::<CaptureSession>().context.windows = windows.clone();
        });
        #[cfg(target_os = "macos")]
        {
            previous = cx.update(|cx| capture::activate_capture(cx));
        }
        receiver.recv().await.ok()
    } else {
        cx.update(|cx| crate::ui::warn(&rust_i18n::t!("capture.start_failed"), cx));
        None
    };
    for handle in windows.into_iter().rev() {
        let _ = handle.update(cx, |_, window, _| {
            #[cfg(target_os = "macos")]
            capture::live_cursor(window, false, false);
            window.remove_window();
        });
    }
    #[cfg(target_os = "macos")]
    if !matches!(result, Some(Completion::EditorOpened))
        && let Some(app) = previous
    {
        capture::restore_focus(app);
    }
    result
}
