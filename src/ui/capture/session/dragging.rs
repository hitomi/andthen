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
            rect: drag.update(context.pointer.get(), &context.screens),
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
                    self.rect = self.drag.update(context.pointer.get(), &context.screens);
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

    // Use the moving handle, not the grab point. Choose the actual snapped
    // edge even after the pointer has crossed the opposite side.
    pub(super) fn guides(&self, pointer: Pos) -> Option<(Pos, Option<Pixels>, Option<Pixels>)> {
        use ResizeEdge::*;
        if self.snap.is_some() {
            return None;
        }
        let rect = self.rect?;
        let (anchor, vertical, horizontal) = match self.drag {
            Drag::Draw(_) => (pointer, true, true),
            Drag::Move(..) => return None,
            Drag::Resize(original, start, edge) => {
                let (_, origin) = super::super::selection::handles(original)
                    .into_iter()
                    .find(|(e, _)| *e == edge)?;
                (
                    origin + (pointer - start),
                    !matches!(edge, Top | Bottom),
                    !matches!(edge, Left | Right),
                )
            }
        };
        let mid = rect.center();
        let x = vertical.then_some(if anchor.x < mid.x {
            rect.left()
        } else {
            rect.right()
        });
        let y = horizontal.then_some(if anchor.y < mid.y {
            rect.top()
        } else {
            rect.bottom()
        });
        // Bias the sample into the selected pixel, including at a display seam.
        let inside = |edge: Pixels, mid: Pixels| edge + (mid - edge).clamp(px(-0.25), px(0.25));
        let center = point(
            x.map_or(pointer.x, |x| inside(x, mid.x)),
            y.map_or(pointer.y, |y| inside(y, mid.y)),
        );
        Some((center, x, y))
    }

    pub fn bounds(&self) -> Option<Rect> {
        self.snap.or(self.rect)
    }
}
