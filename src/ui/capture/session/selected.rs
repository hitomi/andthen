use super::*;
use crate::preferences::Preferences;

#[derive(Clone)]
pub(in crate::ui::capture) struct Selected {
    pub(in crate::ui::capture) rect: Rect,
    pub(in crate::ui::capture) editor: Option<Entity<Editor>>,
    pub(in crate::ui::capture) paused: bool,
    pub(in crate::ui::capture) toolbar_anchor: Pos,
}

impl Selected {
    // Pausing only affects input. The same layers still render, sample and export.
    pub fn active_editor(&self) -> Option<&Entity<Editor>> {
        self.editor.as_ref().filter(|_| !self.paused)
    }

    pub fn toolbar_screen<'a>(&self, context: &'a CaptureContext) -> Option<&'a Screen> {
        context
            .at(self.toolbar_anchor)
            .filter(|screen| screen.bounds.intersects(&self.rect))
            .or_else(|| context.screen_for(self.rect))
    }

    pub fn pin_output(&self, context: &CaptureContext) -> Output {
        let target = context
            .screen_for(self.rect)
            .and_then(|screen| Some((screen.uuid?, screen.local_rect(self.rect))));
        Output::Pin(target)
    }

    pub(super) fn resize(mut self, rect: Rect, context: &CaptureContext, cx: &App) -> State {
        if rect == self.rect || self.editor.is_none() {
            self.rect = rect;
            return State::Selected(self);
        }
        self.prepare(rect, None, context, cx)
    }

    fn prepare(
        self,
        rect: Rect,
        pending: Option<Event>,
        context: &CaptureContext,
        cx: &App,
    ) -> State {
        let image = (self.editor.is_none() || rect != self.rect)
            .then(|| image::edit(&context.screens, rect, cx));
        let result = context.result.clone();
        let task = cx.spawn(async move |cx| {
            let image = match image {
                Some(task) => task.await,
                None => None,
            };
            let open = cx.update(|cx| {
                let session = cx.global::<CaptureSession>();
                let State::Preparing {
                    ref selection,
                    rect: target,
                    pending,
                    ..
                } = session.state
                else {
                    return None;
                };
                let mut next = selection.clone();
                // Coalesce nudges that arrived during composition. Never publish a stale crop.
                if target != rect {
                    let state = next.prepare(target, pending, &session.context, cx);
                    CaptureSession::transition(state, cx);
                    return None;
                }
                let editor = match (&next.editor, image) {
                    (Some(editor), _) if rect == next.rect => editor.clone(),
                    (Some(editor), Some(image)) => {
                        let screens = &session.context.screens;
                        let scale = image::density(screens, rect);
                        let ratio = scale / image::density(screens, next.rect);
                        let shift = (next.rect.origin - rect.origin) * scale;
                        let delta = skia_safe::Point::new(shift.x.into(), shift.y.into());
                        editor.update(cx, |e, cx| e.resize_base(image, delta, ratio, cx));
                        editor.clone()
                    }
                    (None, Some(image)) => Editor::new(image, cx),
                    (_, None) => {
                        CaptureSession::transition(State::Selected(next), cx);
                        overlay::warn(rust_i18n::t!("editor.render_failed").into_owned(), cx);
                        return None;
                    }
                };
                next.rect = rect;
                // Only inline editing attaches a new editor to the capture.
                if matches!(pending, Some(Event::OpenEditor)) {
                    return Some((editor, next));
                }
                next.editor = Some(editor);
                CaptureSession::resume(State::Selected(next), pending, cx);
                None
            });
            let Some((editor, selection)) = open else {
                return;
            };
            if crate::ui::editor::open_existing(editor, cx).await.is_ok() {
                let _ = result.try_send(Completion::EditorOpened);
            } else {
                cx.update(|cx| {
                    CaptureSession::transition(State::Selected(selection), cx);
                    overlay::warn(rust_i18n::t!("editor.open_failed").into_owned(), cx);
                });
            }
        });
        State::Preparing {
            selection: self,
            rect,
            pending,
            _task: task,
        }
    }

    pub(super) fn handle(
        &mut self,
        event: Event,
        context: &CaptureContext,
        cx: &mut App,
    ) -> Option<State> {
        match event {
            Event::Tool(tool) if self.editor.is_some() => {
                self.paused = false;
                self.editor
                    .as_ref()?
                    .update(cx, |e, cx| e.activate(tool, cx));
            }
            Event::Tool(_) | Event::OpenEditor => {
                return Some(self.clone().prepare(self.rect, Some(event), context, cx));
            }
            Event::Back(_) if self.active_editor().is_some() => self.paused = true,
            Event::Back(_) => return Some(State::Hover),
            Event::Action(Shortcut::Cancel)
                if self.active_editor().is_some_and(|e| e.read(cx).unchanged()) =>
            {
                self.paused = true;
            }
            Event::Action(Shortcut::Cancel) => context.cancel(),
            Event::Resize(p, edge) => {
                return Some(Dragging::begin(
                    Drag::Resize(self.rect, p, edge),
                    Some(self.clone()),
                    None,
                    context,
                ));
            }
            Event::Down(p, clicks) => {
                let drag = Drag::begin(self.rect, p, context.ui_scale_at(p));
                if clicks == 2 && matches!(drag, Drag::Move(..)) {
                    let output = if cx.global::<Preferences>().screenshots.pin_on_double_click {
                        self.pin_output(context)
                    } else {
                        Output::Confirm
                    };
                    return self.handle(Event::Action(Shortcut::Submit(output)), context, cx);
                }
                return Some(Dragging::begin(drag, Some(self.clone()), None, context));
            }
            Event::Action(Shortcut::Refresh) => {
                return Some(State::Refreshing(Refreshing::new(
                    context,
                    Some(self.clone()),
                    false,
                    cx,
                )));
            }
            Event::Action(Shortcut::Submit(output)) => {
                if let Some(editor) = &self.editor {
                    let image = editor.update(cx, |e, cx| e.render_image(cx));
                    let _ = context.result.try_send(Completion::Image((output, image)));
                } else {
                    context.submit(self.rect, output, cx);
                }
            }
            Event::Action(_) | Event::Repeat(_) => {
                let rect = event.nudge(self.rect, context)?;
                return Some(self.clone().resize(rect, context, cx));
            }
            _ => {}
        }
        None
    }
}

impl Event {
    pub(super) fn nudge(self, rect: Rect, context: &CaptureContext) -> Option<Rect> {
        let key = match self {
            Self::Action(key) | Self::Repeat(key) => key,
            _ => return None,
        };
        let (x, y) = match key {
            Shortcut::MoveLeft => (-1., 0.),
            Shortcut::MoveRight => (1., 0.),
            Shortcut::MoveUp => (0., -1.),
            Shortcut::MoveDown => (0., 1.),
            _ => return None,
        };
        let step = px(1. / image::density(&context.screens, rect));
        let moved =
            crate::ui::capture::selection::moved(rect, point(step * x, step * y), context.bounds());
        context.visible(moved).then_some(moved)
    }
}
