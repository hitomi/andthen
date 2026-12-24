use super::*;

#[derive(Clone, Copy)]
pub(in crate::ui::capture) struct Selected {
    pub(super) rect: Rect,
    pub(super) toolbar_anchor: Pos,
}

impl Selected {
    pub fn toolbar_screen(&self, context: &CaptureContext) -> Option<DisplayId> {
        context
            .at(self.toolbar_anchor)
            .filter(|screen| screen.bounds.intersects(&self.rect))
            .map(|screen| screen.id)
            .or_else(|| context.label_screen(self.rect))
    }

    pub(super) fn handle(
        &mut self,
        event: Event,
        context: &CaptureContext,
        cx: &mut App,
    ) -> Option<State> {
        match event {
            Event::Back(_) => return Some(State::Hover),
            Event::Down(p, clicks) => {
                let drag = Drag::begin(self.rect, p, context.ui_scale_at(p));
                if clicks == 2 && matches!(drag, Drag::Move(..)) {
                    context.confirm(self.rect, cx);
                } else {
                    return Some(Dragging::begin(drag, Some(*self), None, context));
                }
            }
            Event::Action(Shortcut::Cancel) => context.cancel(),
            Event::Action(Shortcut::Refresh) => {
                return Some(Refreshing::begin(context, Some(*self), false, cx));
            }
            Event::Action(Shortcut::Confirm) => context.confirm(self.rect, cx),
            Event::Action(key) | Event::Repeat(key) => {
                let (x, y) = match key {
                    Shortcut::MoveLeft => (-1., 0.),
                    Shortcut::MoveRight => (1., 0.),
                    Shortcut::MoveUp => (0., -1.),
                    Shortcut::MoveDown => (0., 1.),
                    _ => return None,
                };
                let step = px(1. / context.density(self.rect));
                let moved = crate::ui::capture::selection::moved(
                    self.rect,
                    point(step * x, step * y),
                    context.bounds(),
                );
                if context.visible(moved) {
                    self.rect = moved;
                }
            }
            _ => {}
        }
        None
    }
}
