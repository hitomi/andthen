use super::*;

pub(super) struct Refreshing {
    pub selection: Option<Selected>,
    pub moved: Option<Rect>,
    pub pending: Option<Event>,
    pub transparent: bool,
    _task: Task<()>,
}

impl Refreshing {
    pub fn new(
        context: &CaptureContext,
        selection: Option<Selected>,
        transparent: bool,
        cx: &mut App,
    ) -> Self {
        let ids = context.screens.iter().map(|s| s.id).collect::<Vec<_>>();
        let windows = context.windows.clone();
        let target = selection
            .as_ref()
            .and_then(|s| s.editor.clone().map(|editor| (editor, s.rect)));
        let task = cx.spawn(async move |cx| {
            let targets = capture::targets();
            let refreshed = async {
                let screens = super::super::freeze(&ids, &windows, cx).await?;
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
                let moved = refresh.moved;
                let selection = refresh.selection.take();
                let Some((screens, replacement)) = refreshed else {
                    // Editing can continue on the previous frame. Never export it implicitly.
                    CaptureSession::resume(
                        selection.map_or(State::Hover, State::Selected),
                        pending.filter(|e| matches!(e, Event::OpenEditor)),
                        cx,
                    );
                    overlay::warn(rust_i18n::t!("capture.refresh_failed").into_owned(), cx);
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
                let next = match (selection, moved) {
                    (Some(s), Some(rect)) => {
                        s.resize(rect, &cx.global::<CaptureSession>().context, cx)
                    }
                    (Some(s), None) => State::Selected(s),
                    (None, _) => State::Hover,
                };
                CaptureSession::resume(next, pending, cx);
            });
        });
        Self {
            selection,
            moved: None,
            pending: None,
            transparent,
            _task: task,
        }
    }
}
