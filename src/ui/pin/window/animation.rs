use super::*;

impl Pin {
    pub(super) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(display) = window.display(cx) else {
            return;
        };
        self.drag = None;
        self.feedback = None;
        self.folded = !self.folded;
        window.focus(&self.focus, cx);
        self.viewer.set_suspended(self.folded || self.hidden, cx);

        // The native surface must contain both endpoints, even for a thin strip.
        let current = window.bounds();
        let area = display.visible_bounds();
        let expanded = if self.folded {
            current.size
        } else {
            self.zoom.fit(area.size)
        };
        let side = self.tile;
        let envelope = size(expanded.width.max(side), expanded.height.max(side));
        let (frame, target) = if self.folded {
            let tile = fit(area, current.origin + self.tile_offset, size(side, side));
            self.tile_offset = tile.origin - current.origin;
            (Bounds::new(current.origin, envelope), tile.size)
        } else {
            let frame = fit(area, current.origin, envelope);
            if self.settle_size.is_none() {
                self.tile_offset = current.origin - frame.origin;
            }
            (frame, expanded)
        };
        // The native resize is asynchronous. Keep the target through the last spring frame.
        self.settle_size = Some(target);
        if frame != current {
            native::set_bounds(window, display.as_ref(), frame, cx);
        }
        cx.notify();
    }

    pub(super) fn card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let viewport = window.viewport_size();
        let folded = self.folded;
        let expanded = if folded {
            self.zoom.size()
        } else {
            self.settle_size.unwrap_or(viewport)
        };
        let side = self.tile;
        let content = if folded { size(side, side) } else { expanded };
        let body = self.viewer.frame(folded, content, &self.focus, window, cx);
        let opacity = self.opacity as f32 / 100.;
        let rounded = self.rounded;
        let motion = SpringAnimation::new(theme::PIN_SPRING).to(self.folded);
        let pin = cx.weak_entity();
        let tile = self
            .tile_offset
            .min(&point(viewport.width - side, viewport.height - side))
            .max(&Point::default());
        let settling = self.settle_size.is_some();
        let end = if folded { 1. } else { 0. };

        div().with_spring("fold", motion, move |card, phase| {
            let t = phase.0;
            let width = phase.interpolate(expanded.width, side);
            let height = phase.interpolate(expanded.height, side);
            let radius = if rounded {
                phase.interpolate_between_clamped(
                    0.0..=0.8,
                    theme::PIN_RADIUS,
                    theme::FOLDED_PIN_RADIUS,
                )
            } else {
                px(0.)
            };
            card.absolute()
                .left(tile.x * t)
                .top(tile.y * t)
                .w(width)
                .h(height)
                .rounded(radius)
                .opacity(phase.interpolate(opacity, 1.))
                .overflow_hidden()
                .child(body(radius, phase.interpolate(opacity, 1.)))
                .when(settling && t == end, |card| {
                    card.child(
                        canvas(
                            |_, _, _| (),
                            move |_, _, window, _| {
                                window.on_next_frame(move |window, cx| {
                                    let _ = pin.update(cx, |pin, cx| {
                                        if pin.folded == folded {
                                            pin.finish_fold(tile, window, cx);
                                        }
                                    });
                                });
                            },
                        )
                        .absolute(),
                    )
                })
        })
    }

    fn finish_fold(&mut self, tile: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let Some(size) = self.settle_size.take() else {
            return;
        };
        let current = window.bounds();
        let Some(display) = window.display(cx) else {
            return;
        };
        let offset = if self.folded { tile } else { Point::default() };
        let target = fit(display.visible_bounds(), current.origin + offset, size);
        let scale = window.scale_factor();
        if current.origin != target.origin
            || current.size.to_device_pixels(scale) != target.size.to_device_pixels(scale)
        {
            native::set_bounds(window, display.as_ref(), target, cx);
        }
    }
}
