use super::*;

pub(super) struct Live {
    targets: Vec<WindowTarget>,
    pressed: Option<WindowTarget>,
    capture: Option<Task<()>>,
    #[cfg(target_os = "macos")]
    _release_fallback: Option<Task<()>>,
}

impl Live {
    pub fn handle(
        &mut self,
        event: Event,
        context: &CaptureContext,
        cx: &mut App,
    ) -> Option<State> {
        let target = match event {
            Event::Back(_) => return Some(State::Hover),
            Event::Action(Shortcut::Cancel) => {
                context.cancel();
                return None;
            }
            _ if self.capture.is_some() => return None,
            Event::Down(p, _) => {
                self.pressed = self.target(p);
                return None;
            }
            Event::Up(_) => self.pressed?,
            Event::ReleaseLive => {
                return Some(State::Refreshing(Refreshing::new(context, None, true, cx)));
            }
            _ => return None,
        };

        self.pressed = Some(target);
        let result = context.result.clone();
        self.capture = Some(cx.spawn(async move |cx| {
            let image = cx
                .background_executor()
                .spawn(capture::capture_window(target))
                .await;
            if let Some(image) = image {
                if result
                    .try_send(Completion::Image((
                        Output::Confirm,
                        Task::ready(Some(image)),
                    )))
                    .is_ok()
                {
                    #[cfg(feature = "hot-reload")]
                    log::info!("Live window snapshot submitted");
                }
            } else {
                cx.update(|cx| {
                    let next = cx.update_global::<CaptureSession, _>(|s, cx| {
                        State::Refreshing(Refreshing::new(&s.context, None, true, cx))
                    });
                    CaptureSession::transition(next, cx);
                    overlay::warn(rust_i18n::t!("capture.window_failed").into_owned(), cx);
                });
            }
        }));
        None
    }

    pub fn target(&self, p: Pos) -> Option<WindowTarget> {
        self.pressed.or_else(|| {
            self.targets
                .iter()
                .find(|target| target.bounds.contains(&p))
                .copied()
        })
    }

    pub fn new(_cx: &mut App) -> Self {
        Self {
            targets: capture::targets(),
            pressed: None,
            capture: None,
            #[cfg(target_os = "macos")]
            _release_fallback: capture::current_key().map(|key| _cx.spawn(async move |cx| {
                while capture::key_pressed(key) {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(150))
                        .await;
                }
                cx.update(|cx| {
                    if matches!(&cx.global::<CaptureSession>().state, State::Live(live) if live.capture.is_none()) {
                        #[cfg(feature = "hot-reload")]
                        log::info!("Live capture used the key release fallback");
                        CaptureSession::dispatch(Event::ReleaseLive, cx);
                    }
                });
            })),
        }
    }
}
