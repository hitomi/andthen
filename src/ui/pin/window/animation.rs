use super::*;

impl Pin {
    pub(super) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(display) = window.display(cx) else {
            return;
        };
        self.drag = None;
        self.feedback = None;
        let current = window.bounds();
        self.folded = !self.folded;
        window.focus(&self.focus, cx);
        self.viewer.set_suspended(self.folded || self.hidden, cx);

        // The native surface must contain both endpoints, even for a thin strip.
        let area = expanded_area(display.as_ref(), self.toolbar);
        let expanded = if self.folded {
            current.size
        } else {
            fit_frame(&self.zoom, area.size, self.toolbar)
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
        if frame != window.bounds() {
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
            fit_frame(&self.zoom, viewport, self.toolbar)
        } else {
            self.settle_size.unwrap_or(viewport)
        };
        let side = self.tile;
        let settling = self.settle_size.is_some();
        let toolbar =
            (self.toolbar && (!folded || settling)).then(|| self.toolbar(expanded.width, cx));
        let mut content = content_size(expanded, self.toolbar);
        if self.toolbar && content.width <= toolbar::width(1) {
            content = fit_size(self.zoom.size, content);
        }
        let target = if folded { size(side, side) } else { content };
        let body = self.viewer.frame(folded, target, &self.focus, window, cx);
        let opacity = self.opacity as f32 / 100.;
        let rounded = self.rounded;
        let shadow = self.shadow;
        let motion = SpringAnimation::new(theme::PIN_SPRING).to(self.folded);
        let pin = cx.weak_entity();
        let tile = self
            .tile_offset
            .min(&point(viewport.width - side, viewport.height - side))
            .max(&Point::default());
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
            let reveal = phase.interpolate_clamped(1., 0.);
            let toolbar = toolbar.filter(|_| reveal > 0.);
            let bar_height = toolbar::HEIGHT * reveal;
            let mut corners = Corners::all(radius);
            if toolbar.is_some() {
                corners.bottom_left = (radius - bar_height).max(px(0.));
                corners.bottom_right = corners.bottom_left;
            }
            let opacity = phase.interpolate(opacity, 1.);
            let contents = div()
                .size_full()
                .rounded(radius)
                .overflow_hidden()
                .when(toolbar.is_some(), |card| {
                    card.flex().flex_col().items_center()
                })
                .child(body(corners, opacity).when(toolbar.is_some(), |body| {
                    body.flex_1()
                        .min_h_0()
                        .max_w(phase.interpolate(content.width, side))
                }))
                .when_some(toolbar, |card, bar| {
                    card.child(
                        bar.h(bar_height)
                            .overflow_hidden()
                            .opacity(reveal)
                            .when(settling, |bar| {
                                bar.child(div().absolute().inset_0().occlude())
                            }),
                    )
                });
            card.absolute()
                .left(tile.x * t)
                .top(tile.y * t)
                .w(width)
                .h(height)
                .opacity(opacity)
                .when(shadow, |card| card.child(outer_shadow(radius, opacity)))
                .child(contents)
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
        let origin = window.bounds().origin;
        let Some(size) = self.settle_size.take() else {
            return;
        };
        cx.notify();
        let Some(display) = window.display(cx) else {
            return;
        };
        let offset = if self.folded { tile } else { Point::default() };
        let area = expanded_area(display.as_ref(), self.toolbar && !self.folded);
        let target = fit(area, origin + offset, size);
        let current = window.bounds();
        let scale = window.scale_factor();
        if current.origin != target.origin
            || current.size.to_device_pixels(scale) != target.size.to_device_pixels(scale)
        {
            native::set_bounds(window, display.as_ref(), target, cx);
        }
    }
}
