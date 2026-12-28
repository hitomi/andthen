use super::*;
use gpui_component::{WindowExt, notification::Notification};

pub(super) struct Refreshing {
    pub selection: Option<Selected>,
    pub pending: Option<Pending>,
    pub transparent: bool,
    _task: Task<()>,
}

impl Refreshing {
    pub fn begin(
        context: &CaptureContext,
        selection: Option<Selected>,
        transparent: bool,
        cx: &mut App,
    ) -> State {
        let ids = context.screens.iter().map(|s| s.id).collect::<Vec<_>>();
        let windows = context.windows.clone();
        let target = selection
            .as_ref()
            .and_then(|s| s.editor.clone().map(|editor| (editor, s.rect)));
        let task = cx.spawn(async move |cx| {
            let targets = capture::targets();
            let refreshed = async {
                let screens = freeze(&ids, &windows, cx).await?;
                let replacement = if let Some((editor, rect)) = target {
                    Some((editor, rect, image::edit(&screens, rect, cx).await?))
                } else {
                    None
                };
                Some((screens, replacement))
            }
            .await;
            cx.update(|cx| {
                let State::Refreshing(refresh) = &mut cx.global_mut::<CaptureSession>().state
                else {
                    return;
                };
                let pending = refresh.pending.take();
                let selection = refresh.selection.take();
                let Some((screens, replacement)) = refreshed else {
                    CaptureSession::resume(selection, None, cx);
                    let warning =
                        Notification::warning(rust_i18n::t!("capture.refresh_failed").into_owned());
                    let active = cx.active_window().map(|w| w.window_id());
                    if let Some(window) = windows
                        .iter()
                        .find(|w| Some(w.window_id()) == active)
                        .or(windows.first())
                    {
                        let _ = window.update(cx, |_, window, cx| {
                            window.push_notification(warning, cx);
                        });
                    }
                    return;
                };
                if let Some((editor, rect, image)) = replacement {
                    let old = &cx.global::<CaptureSession>().context.screens;
                    let ratio = image::density(&screens, rect) / image::density(old, rect);
                    editor.update(cx, |e, cx| {
                        e.resize_base(image, Default::default(), ratio, cx)
                    });
                }
                let context = &mut cx.global_mut::<CaptureSession>().context;
                context.frozen = targets;
                for old in std::mem::replace(&mut context.screens, screens) {
                    cx.drop_image(old.frame, None);
                }
                CaptureSession::resume(selection, pending, cx);
            });
        });
        State::Refreshing(Self {
            selection,
            pending: None,
            transparent,
            _task: task,
        })
    }
}

pub(super) async fn freeze(
    ids: &[DisplayId],
    windows: &[WindowHandle<gpui_component::Root>],
    cx: &mut AsyncApp,
) -> Option<Vec<Screen>> {
    let mut requests = Vec::new();
    for (index, &id) in ids.iter().enumerate() {
        let overlay = match windows.get(index) {
            Some(handle) => Some(
                handle
                    .update(cx, |_, window, _| capture::overlay(window))
                    .ok()??,
            ),
            None => None,
        };
        requests.push((id, overlay));
    }
    let Some(frames) = capture::freeze(&requests, cx).await else {
        eprintln!("Could not capture displays");
        return None;
    };
    let displays = cx.update(|cx| cx.displays());
    let mut screens = Vec::new();
    for (&id, frame) in ids.iter().zip(frames) {
        let bounds = capture::desktop(id);
        let display = displays.iter().find(|d| d.id() == id)?;
        screens.push(Screen {
            id,
            uuid: display.uuid().ok(),
            bounds,
            ui_scale: bounds.size.width / display.bounds().size.width,
            frame: Arc::new(RenderImage::new([::image::Frame::new(frame)])),
        });
    }
    Some(screens)
}
