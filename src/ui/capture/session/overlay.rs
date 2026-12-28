use super::*;
use crate::ui::editor;

#[cfg(target_os = "macos")]
pub(super) fn pick_image(owner: AnyWindowHandle, cx: &mut App) -> Task<Option<skia_safe::Image>> {
    cx.spawn(async move |cx| {
        let path = capture::pick_file(owner, &rust_i18n::t!("editor.pick"), cx).await?;
        editor::load_image(path, Some(owner), cx).await
    })
}

#[cfg(windows)]
pub(super) fn pick_image(owner: AnyWindowHandle, cx: &mut App) -> Task<Option<skia_safe::Image>> {
    use std::rc::Rc;

    let mut app = cx.to_async();
    let context = &mut cx.global_mut::<CaptureSession>().context;
    let windows = context.windows.clone();
    let raise = move |top, cx: &mut AsyncApp| {
        for handle in &windows {
            let _ = handle.update(cx, |_, window, _| capture::raise(window, top));
        }
    };
    // A replacement picker can start before GPUI drops the cancelled task.
    let restore = context.restore_overlays.upgrade().unwrap_or_else(|| {
        let raise = raise.clone();
        let restore = Rc::new(Subscription::new(move || raise(true, &mut app)));
        context.restore_overlays = Rc::downgrade(&restore);
        restore
    });
    cx.spawn(async move |cx| {
        raise(false, cx);
        let selected = cx.update(editor::pick_path).await;
        drop(restore);
        let _ = owner.update(cx, |_, window, _| window.activate_window());
        editor::load_image(selected?, Some(owner), cx).await
    })
}

pub(super) async fn select(
    receiver: async_channel::Receiver<Task<Option<RgbaImage>>>,
    cx: &mut AsyncApp,
) -> Option<RgbaImage> {
    #[cfg(target_os = "macos")]
    if !cx.update(|cx| capture::request_access(cx)) {
        return None;
    }
    let displays = cx.update(|cx| cx.displays());
    let ids = displays.iter().map(|d| d.id()).collect::<Vec<_>>();
    let frozen = capture::targets();
    let screens = refreshing::freeze(&ids, &[], cx).await?;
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
                    let context = &mut cx.global_mut::<CaptureSession>().context;
                    let p = window.mouse_position();
                    if Rect::new(Pos::default(), window.viewport_size()).contains(&p) {
                        context.pointer =
                            context.screens[index].desktop_point(p, window.viewport_size());
                    }
                    let mut last_preview = None;
                    cx.observe_global::<CaptureSession>(move |_, cx| {
                        let Some(session) = cx.try_global::<CaptureSession>() else {
                            return;
                        };
                        if matches!(session.state, State::Hover | State::Live(_)) {
                            #[cfg(windows)]
                            let preview = session.screen_preview(index);
                            #[cfg(target_os = "macos")]
                            let preview = session
                                .preview()
                                .filter(|r| r.intersects(&session.context.screens[index].bounds));
                            let key = (session.is_live(), session.context.display_mode, preview);
                            if last_preview.replace(key) == Some(key) {
                                return;
                            }
                        } else {
                            last_preview = None;
                        }
                        cx.notify();
                    })
                    .detach();
                    cx.on_release(|_view: &mut Viewport, cx| {
                        #[cfg(windows)]
                        _view.show_camera(false);
                        if let Some(session) = cx.try_global::<CaptureSession>() {
                            session.context.cancel();
                        }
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
    #[cfg(target_os = "macos")]
    let mut previous = None;
    let image = if windows.len() == displays.len() && !windows.is_empty() {
        cx.update(|cx| {
            cx.global_mut::<CaptureSession>().context.windows = windows.clone();
        });
        #[cfg(target_os = "macos")]
        {
            previous = cx.update(|cx| capture::activate_capture(cx));
        }
        receiver.recv().await.ok()
    } else {
        None
    };
    for handle in windows {
        let _ = handle.update(cx, |_, window, _| {
            #[cfg(target_os = "macos")]
            capture::live_cursor(window, false, false);
            window.remove_window();
        });
    }
    #[cfg(target_os = "macos")]
    if let Some(app) = previous {
        capture::restore_focus(app);
    }
    let result = image?.await;
    if result.is_none() {
        crate::platform::show_warning(&rust_i18n::t!("editor.render_failed"));
    }
    result
}
