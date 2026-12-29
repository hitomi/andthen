use super::*;

pub(super) async fn select(
    receiver: async_channel::Receiver<Submission>,
    cx: &mut AsyncApp,
) -> Option<Submission> {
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
                    let result = context.result.clone();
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
    #[cfg(target_os = "macos")]
    let mut previous = None;
    let submission = if windows.len() == displays.len() && !windows.is_empty() {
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
    submission
}
