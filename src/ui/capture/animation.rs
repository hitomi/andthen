use gpui::{Bounds, Pixels, Window, point};
use std::time::Instant;

type Rect = Bounds<Pixels>;

#[derive(Default)]
pub(super) struct PreviewMotion {
    target: Option<Rect>,
    drawn: Option<Rect>,
    start: Option<(Rect, Instant)>,
}

impl PreviewMotion {
    pub fn frame(&mut self, target: Option<Rect>, animate: bool, window: &Window) -> Option<Rect> {
        let Some(mut rect) = target.filter(|_| animate) else {
            *self = Self::default();
            return target;
        };
        if self.target != target {
            // A fast sweep can change targets before the previous move finishes.
            self.start = self.drawn.map(|r| (r, Instant::now()));
            self.target = target;
        }
        if let Some((from, start)) = self.start {
            let t = start.elapsed().as_secs_f32() / 0.135;
            if t < 1. {
                let remaining = (1. - t).powi(3);
                let scale = window.scale_factor();
                // Round edges independently so a fixed right or bottom edge stays still.
                let edge =
                    |a: Pixels, b: Pixels| ((b + (a - b) * remaining) * scale).round() / scale;
                rect = Bounds::from_corners(
                    point(edge(from.left(), rect.left()), edge(from.top(), rect.top())),
                    point(
                        edge(from.right(), rect.right()),
                        edge(from.bottom(), rect.bottom()),
                    ),
                );
                window.request_animation_frame();
            } else {
                self.start = None;
            }
        }
        self.drawn = Some(rect);
        Some(rect)
    }
}
