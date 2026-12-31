use super::{
    Content, Editor, Object,
    document::contains,
    text::TextInput,
    tools::{self, Gesture, preset},
};
use gpui::{AppContext, Context, Entity, KeyDownEvent, Window};
use skia_safe::{IRect, Point, RoundOut};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) enum Interaction {
    Idle,
    Draw,
    Polygon,
    Crop(tools::Crop),
    Transform {
        start: Point,
        original: Arc<Object>,
        handle: Option<(Point, Point)>,
    },
    Text {
        input: Entity<TextInput>,
        selecting: bool,
    },
}

impl Editor {
    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        if !matches!(self.interaction, Interaction::Idle) {
            self.end_edit();
            self.restore(self.history.current().unwrap().clone(), cx);
        } else if self.pending_image.is_some()
            || self.selected.is_some()
            || self.preset.tool.gesture != Gesture::Select
        {
            self.choose(&preset::SELECT, cx);
        } else {
            return false;
        }
        true
    }

    // The surface is about to stop receiving events. Keep multi-click drafts editable.
    pub(in crate::ui) fn pause_input(&mut self, cx: &mut Context<Self>) {
        match &mut self.interaction {
            Interaction::Draw | Interaction::Transform { .. } => self.finish(cx),
            Interaction::Text { selecting, .. } => *selecting = false,
            _ => {}
        }
    }

    pub(super) fn finish(&mut self, cx: &mut Context<Self>) {
        self.end_edit();
        match std::mem::replace(&mut self.interaction, Interaction::Idle) {
            Interaction::Idle => return,
            Interaction::Crop(selection) => {
                self.preset = &preset::SELECT;
                let Some(crop) =
                    IRect::intersect(&selection.rect.round_out(), &self.state.page.crop)
                else {
                    cx.notify();
                    return;
                };
                if crop.width() < 2 || crop.height() < 2 {
                    cx.notify();
                    return;
                }
                if self.state.page.crop != crop {
                    self.state.page.crop = crop;
                    self.preview.read(cx).invalidate();
                }
            }
            Interaction::Text { input, .. } => {
                let text = input.read(cx);
                self.sync_text(text, cx);
                if text.value().is_empty() {
                    self.state.page.layers.remove(self.selected.take().unwrap());
                }
            }
            Interaction::Draw | Interaction::Polygon => {
                let o = self.state.layer_mut(self.selected.unwrap());
                if o.tool.gesture == Gesture::Polygon {
                    o.points.pop(); // Discard the point that tracks the pointer.
                    o.points.dedup();
                    self.preview.read(cx).invalidate();
                }
                if !o.valid_drawing() {
                    self.restore(self.history.current().unwrap().clone(), cx);
                    return;
                }
            }
            Interaction::Transform { .. } => {}
        }
        self.commit();
        cx.notify();
    }

    fn sync_text(&mut self, input: &TextInput, cx: &gpui::App) {
        let layer = &mut self.state.page.layers[self.selected.unwrap()];
        let changed = layer.text() != input.value();
        if !changed && (layer.style.font, layer.style.color) == input.style() {
            return;
        }
        let layer = Arc::make_mut(layer);
        if changed {
            layer.content = Content::Text(input.value().to_owned());
        }
        (layer.style.font, layer.style.color) = input.style();
        self.preview.read(cx).invalidate();
    }

    fn start_text(&mut self, click: Option<Point>, cx: &mut Context<Self>) {
        let o = self.selected().unwrap();
        let input = cx.new(|_| TextInput::new(o.text().to_owned(), o.style.font, o.style.color));
        if let Some(p) = click {
            input.update(cx, |text, cx| text.click(p - o.a, false, cx));
        }
        cx.observe(&input, |editor, input, cx| {
            if let Interaction::Text { input: active, .. } = &editor.interaction
                && *active == input
            {
                editor.sync_text(input.read(cx), cx);
                cx.notify();
            }
        })
        .detach();
        self.interaction = Interaction::Text {
            input,
            selecting: click.is_some(),
        };
        cx.notify();
    }

    pub(super) fn down(
        &mut self,
        p: Point,
        tolerance: f32,
        clicks: usize,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let crop = self.state.page.crop.into();
        if let Interaction::Text { input, selecting } = &mut self.interaction {
            let o = &self.state.page.layers[self.selected.unwrap()];
            if contains(o.bounds(crop), p, tolerance) {
                input.update(cx, |text, cx| text.click(p - o.a, shift, cx));
                *selecting = true;
                return;
            }
            self.finish(cx);
        }
        if matches!(self.interaction, Interaction::Polygon) {
            let o = self.state.layer_mut(self.selected.unwrap());
            if clicks >= 2 || (o.points.len() >= 4 && Point::distance(p, o.a) < tolerance) {
                self.finish(cx);
            } else {
                *o.points.last_mut().unwrap() = p;
                o.points.push(p);
                self.repaint(cx);
            }
            return;
        }
        if let Interaction::Crop(crop) = &mut self.interaction {
            if clicks >= 2 {
                self.finish(cx);
            } else {
                crop.down(p, tolerance);
            }
            return;
        }
        self.end_edit();
        let gesture = self.preset.tool.gesture;
        if gesture == Gesture::Select || gesture == Gesture::Text {
            let handle = self
                .selected()
                .and_then(|o| tools::nearest(o.handles(crop), p, tolerance));
            if handle.is_none() {
                self.selected = self.state.page.layers.iter().rposition(|o| {
                    (gesture == Gesture::Select || o.tool.gesture == Gesture::Text)
                        && (o.tool.hit)(o, p, tolerance, crop)
                });
            }
            if let Some(i) = self.selected {
                // A press on empty space can start a capture drag or double-click submit.
                self.pending_image = None;
                let original = self.state.page.layers[i].clone();
                if original.tool.gesture == Gesture::Text
                    && (clicks >= 2 || gesture == Gesture::Text)
                {
                    self.start_text(Some(p), cx);
                } else {
                    self.interaction = Interaction::Transform {
                        start: p,
                        original,
                        handle,
                    };
                }
                cx.notify();
                return;
            }
            if gesture == Gesture::Select {
                cx.notify();
                return;
            }
        }
        self.selected = None;
        if gesture == Gesture::Crop {
            self.interaction = Interaction::Crop(tools::Crop::new(p));
            cx.notify();
            return;
        }
        let mut o = Object::new(self.preset.tool, p, self.style());
        if gesture == Gesture::Freehand {
            o.points.push(p);
        }
        if gesture == Gesture::Polygon {
            o.points.extend([p, p]);
        }
        if gesture == Gesture::Stamp {
            return self.place(o, cx);
        }
        self.push(o);
        match gesture {
            Gesture::Text => return self.start_text(None, cx),
            Gesture::Polygon => self.interaction = Interaction::Polygon,
            _ => self.interaction = Interaction::Draw,
        }
        if gesture == Gesture::Freehand {
            self.preview.read(cx).invalidate();
        }
        cx.notify();
    }

    pub(super) fn polygon_preview(&mut self, p: Point, cx: &mut Context<Self>) {
        if matches!(self.interaction, Interaction::Polygon) {
            let o = self.state.layer_mut(self.selected.unwrap());
            let last = o.points.last_mut().unwrap();
            if *last != p {
                *last = p;
                self.redraw_gesture(cx);
            }
        }
    }

    pub(super) fn motion(&mut self, mut p: Point, shift: bool, end: bool, cx: &mut Context<Self>) {
        let changed = match &mut self.interaction {
            Interaction::Idle | Interaction::Polygon => return,
            Interaction::Text { input, selecting } => {
                if *selecting {
                    let start = self.state.page.layers[self.selected.unwrap()].a;
                    input.update(cx, |text, cx| text.click(p - start, true, cx));
                    *selecting = !end;
                }
                return;
            }
            Interaction::Crop(crop) => {
                let before = crop.rect;
                crop.motion(p, end, self.state.page.crop);
                if crop.rect != before {
                    cx.notify();
                }
                return;
            }
            Interaction::Draw => {
                let layer = &mut self.state.page.layers[self.selected.unwrap()];
                let o = layer.as_ref();
                let freehand = o.tool.gesture == Gesture::Freehand;
                if shift && !freehand {
                    let d = p - o.a;
                    let r = d.x.abs().max(d.y.abs());
                    p = o.a
                        + if o.tool.gesture == Gesture::Shape {
                            Point::new(r * d.x.signum(), r * d.y.signum())
                        } else {
                            let step = std::f32::consts::FRAC_PI_4;
                            let angle = (d.y.atan2(d.x) / step).round() * step;
                            Point::new(angle.cos() * d.length(), angle.sin() * d.length())
                        };
                }
                // Keep b at the last sampled point so small movements accumulate.
                let changed = p != o.b && (!freehand || end || Point::distance(p, o.b) >= 0.5);
                if changed {
                    let o = Arc::make_mut(layer);
                    if freehand {
                        o.points.push(p);
                    }
                    o.b = p;
                }
                changed
            }
            Interaction::Transform {
                start,
                original,
                handle,
            } => {
                let layer = &mut self.state.page.layers[self.selected.unwrap()];
                let next = if *start == p {
                    original.clone()
                } else {
                    let mut moved = (**original).clone();
                    if let Some(pair) = *handle {
                        moved.resize(pair, p - *start);
                    } else {
                        moved.transform(|v| v + (p - *start));
                    }
                    Arc::new(moved)
                };
                let changed = *layer != next;
                if changed {
                    *layer = next;
                }
                changed
            }
        };
        if changed {
            self.redraw_gesture(cx);
        }
        if end {
            self.finish(cx);
        }
    }

    // Only the canvas and its samplers need intermediate drawing positions.
    fn redraw_gesture(&self, cx: &mut gpui::App) {
        self.preview.read(cx).invalidate();
        cx.notify(self.preview.entity_id());
    }

    pub(super) fn wheel(&mut self, change: f32, cx: &mut Context<Self>) -> bool {
        let Some(field) = self.properties().iter().find_map(|p| match p {
            tools::properties::Property::Number(n) if n.wheel => Some(*n),
            _ => None,
        }) else {
            return false;
        };
        let now = Instant::now();
        if self
            .last_scroll
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(350))
        {
            self.end_edit();
        }
        self.set_number(field, field.step(self.number(field), change), cx);
        self.last_scroll = Some(now);
        true
    }

    // Return false only for keys the host should handle, including confirm and cancel.
    pub(in crate::ui) fn key(
        &mut self,
        action: Option<&str>,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Leave character input to GPUI's text handler, including during IME composition.
        if self.typing(event, cx) {
            return true;
        }
        match (action, &self.interaction) {
            (Some("cancel"), _) => {
                if !event.is_held && !self.cancel(cx) {
                    return false;
                }
            }
            (Some("undo" | "redo"), _) => self.change_history(action == Some("redo"), window, cx),
            (Some("finish-text"), Interaction::Text { .. }) => self.finish(cx),
            (_, Interaction::Text { input, .. }) => {
                input.update(cx, |text, cx| text.key(event, window, cx));
                return true;
            }
            // Holding Enter after finishing a shape must not also confirm the host.
            (Some("confirm"), _) if event.is_held => {}
            (Some("confirm"), Interaction::Polygon | Interaction::Crop(_)) => self.finish(cx),
            (Some("delete"), _) => self.delete(cx),
            (Some(direction), interaction) => {
                let delta = if event.keystroke.modifiers.shift {
                    10.
                } else {
                    1.
                };
                let (x, y) = match direction {
                    "move-left" => (-delta, 0.),
                    "move-right" => (delta, 0.),
                    "move-up" => (0., -delta),
                    "move-down" => (0., delta),
                    _ => return false,
                };
                // Only an idle editor without a selection yields arrows to the host.
                if matches!(interaction, Interaction::Idle) {
                    let Some(i) = self.selected else { return false };
                    if !event.is_held {
                        self.end_edit();
                    }
                    self.command(Some("nudge"), cx, |s| {
                        s.layer_mut(i).transform(|p| p + Point::new(x, y))
                    });
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }
}

impl Object {
    pub fn handles(&self, crop: skia_safe::Rect) -> impl Iterator<Item = (Point, Point)> {
        let (ends, corners) = match self.tool.gesture {
            Gesture::Text | Gesture::Stamp => (None, None),
            Gesture::Segment => (Some([(self.a, self.b), (self.b, self.a)]), None),
            _ => (None, Some(tools::corners(self.bounds(crop)))),
        };
        ends.into_iter()
            .flatten()
            .chain(corners.into_iter().flatten())
    }

    fn resize(&mut self, (handle, anchor): (Point, Point), delta: Point) {
        let p = handle + delta;
        if self.tool.gesture == Gesture::Segment {
            let mut offset = p - anchor;
            if offset.length() < 1. && !offset.set_length(1.) {
                offset = handle - anchor;
                offset.set_length(1.);
            }
            let endpoint = if handle == self.a {
                &mut self.a
            } else {
                &mut self.b
            };
            *endpoint = anchor + offset;
            return;
        }
        let size = handle - anchor;
        let delta = p - anchor;
        let scale = |size: f32, distance: f32| {
            if size.abs() < 0.01 {
                return 1.;
            }
            distance.abs().max(1.).copysign(distance) / size
        };
        let sx = scale(size.x, delta.x);
        let sy = scale(size.y, delta.y);
        self.transform(|v| anchor + Point::new((v.x - anchor.x) * sx, (v.y - anchor.y) * sy));
    }
}
