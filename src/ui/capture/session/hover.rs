use super::*;

impl CaptureContext {
    pub fn hover(&self, pointer: Pos) -> Option<Rect> {
        if self.display_mode {
            return self.at(pointer).map(|s| s.bounds);
        }
        let target = self.frozen.iter().find(|t| t.bounds.contains(&pointer))?;
        Some(target.bounds.intersect(&self.bounds()))
    }
}

pub(super) fn handle(event: Event, context: &mut CaptureContext, cx: &mut App) -> Option<State> {
    match event {
        Event::Back(_) | Event::Action(Shortcut::Cancel) => context.cancel(),
        Event::Down(p, _) => {
            return Some(Dragging::begin(
                Drag::Draw(p),
                None,
                context.target,
                context,
            ));
        }
        Event::Action(Shortcut::ToggleDisplay) => {
            context.display_mode = !context.display_mode;
            return Some(State::Hover);
        }
        Event::Action(Shortcut::LiveWindow) => return Some(State::Live(Live::new(cx))),
        Event::Action(Shortcut::Submit(output)) if context.display_mode => {
            context.submit(context.target?, output, cx)
        }
        Event::Action(Shortcut::Refresh) => {
            return Some(State::Refreshing(Refreshing::new(context, None, false, cx)));
        }
        _ => {}
    }
    None
}
