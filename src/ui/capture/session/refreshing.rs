use super::*;

pub(super) struct Refreshing {
    pub selection: Option<Selected>,
    pub transparent: bool,
    _task: Task<()>,
}

impl Refreshing {
    pub fn handle(&self, event: Event, context: &CaptureContext) -> Option<State> {
        match event {
            Event::Back(_) => return Some(self.selection.map_or(State::Hover, State::Selected)),
            Event::Action(Shortcut::Cancel) => context.cancel(),
            _ => {}
        }
        None
    }

    pub fn begin(
        context: &CaptureContext,
        selection: Option<Selected>,
        transparent: bool,
        cx: &mut App,
    ) -> State {
        let ids = context.screens.iter().map(|s| s.id).collect::<Vec<_>>();
        let windows = context.windows.clone();
        let task = cx.spawn(async move |cx| {
            let targets = capture::targets();
            let screens = freeze(&ids, &windows, cx).await;
            cx.update(|cx| {
                if let Some(screens) = screens {
                    let context = &mut cx.global_mut::<CaptureSession>().context;
                    context.frozen = targets;
                    for old in std::mem::replace(&mut context.screens, screens) {
                        cx.drop_image(old.frame, None);
                    }
                }
                CaptureSession::transition(selection.map_or(State::Hover, State::Selected), cx);
            });
        });
        State::Refreshing(Self {
            selection,
            transparent,
            _task: task,
        })
    }
}

pub(super) async fn freeze(
    ids: &[DisplayId],
    windows: &[WindowHandle<Viewport>],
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
            bounds,
            ui_scale: bounds.size.width / display.bounds().size.width,
            frame: Arc::new(RenderImage::new([::image::Frame::new(frame)])),
        });
    }
    Some(screens)
}
