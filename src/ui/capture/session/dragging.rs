use super::*;

pub(super) struct Dragging {
    pub(super) previous: Option<Selected>,
    pub drag: Drag,
    snap: Option<Rect>,
    rect: Option<Rect>,
}

impl Dragging {
    pub fn begin(
        drag: Drag,
        previous: Option<Selected>,
        snap: Option<Rect>,
        context: &CaptureContext,
    ) -> State {
        State::Dragging(Self {
            drag,
            previous,
            snap,
            rect: drag.update(context),
        })
    }

    pub fn handle(
        &mut self,
        event: Event,
        context: &CaptureContext,
        cx: &mut App,
    ) -> Option<State> {
        match event {
            Event::Back(_) => {
                return Some(self.previous.take().map_or(State::Hover, State::Selected));
            }
            Event::Move(pos) | Event::Up(pos) => {
                if self.snap.is_some()
                    && let Drag::Draw(start) = self.drag
                {
                    let delta = (pos - start) / context.ui_scale_at(start);
                    if delta.magnitude() >= 3.
                        || (delta.x.abs() >= px(2.) && delta.y.abs() >= px(2.))
                    {
                        self.snap = None;
                    }
                }
                if self.snap.is_none() {
                    self.rect = self.drag.update(context);
                }
                if matches!(event, Event::Up(_)) {
                    if let Some(rect) = self.bounds().filter(|r| context.visible(*r)) {
                        if let Some(mut previous) = self.previous.take() {
                            previous.toolbar_anchor = pos;
                            return Some(previous.resize(rect, context, cx));
                        }
                        return Some(State::Selected(Selected {
                            rect,
                            toolbar_anchor: pos,
                            editor: None,
                            paused: false,
                        }));
                    }
                    return Some(self.previous.take().map_or(State::Hover, State::Selected));
                }
            }
            Event::Action(Shortcut::Cancel) => context.cancel(),
            _ => {}
        }
        None
    }

    pub fn bounds(&self) -> Option<Rect> {
        self.snap.or(self.rect)
    }
}
