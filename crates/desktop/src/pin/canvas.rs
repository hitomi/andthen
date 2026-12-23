use super::*;

pub(super) enum Grip {
    Region(Sample),
    Point(Point<f32>),
}

#[derive(Clone, Copy)]
struct Mapping {
    width: f32,
    height: f32,
    sx: f32,
    sy: f32,
}

impl Mapping {
    fn new(s: &Snapshot, w: &Window) -> Self {
        let width = f32::from(w.viewport_size().width).max(1.);
        let height = f32::from(w.viewport_size().height).max(1.);
        Self {
            width,
            height,
            sx: width / s.width.max(1) as f32,
            sy: height / s.height.max(1) as f32,
        }
    }

    fn anchor(self, p: Point<f32>) -> andthen_core::Point {
        andthen_core::Point::new(
            (p.x / self.width).clamp(0., 1.).into(),
            (p.y / self.height).clamp(0., 1.).into(),
        )
    }

    fn in_text(self, p: Point<f32>) -> bool {
        p.x >= 15. && p.y >= 15. && p.x < self.width - 15. && p.y < self.height - 15.
    }

    fn center(self, p: Sample) -> Point<f32> {
        point((p.x as f32 + 0.5) * self.sx, (p.y as f32 + 0.5) * self.sy)
    }

    fn pixel(self, p: Point<f32>, s: &Snapshot) -> Sample {
        Sample {
            x: ((p.x / self.sx).floor() as i32).clamp(0, (s.width - 1).max(0)),
            y: ((p.y / self.sy).floor() as i32).clamp(0, (s.height - 1).max(0)),
        }
    }

    fn hit(self, at: Point<f32>, s: &Snapshot) -> Option<(usize, Point<f32>)> {
        let mut closest = None;
        let mut best = 100.;
        for (i, p) in s.points.iter().enumerate().rev() {
            let offset = self.center(*p) - at;
            let d = offset.x * offset.x + offset.y * offset.y;
            if d < best || (d == best && (closest.is_none() || i == s.selected)) {
                closest = Some((i, offset));
                best = d;
            }
        }
        closest
    }
}

fn local(p: Point<Pixels>) -> Point<f32> {
    point(f32::from(p.x), f32::from(p.y))
}
fn coords(p: Sample) -> String {
    format!("[{},{}]", p.x, p.y)
}

impl Pin {
    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let s = &self.data;
        if e.button == MouseButton::Left && !e.modifiers.control {
            // A single click opens a folded pin. Ignore the second half
            // of a double click even when animations are disabled.
            if e.click_count == 2 && self.clicked_icon {
                self.clicked_icon = false;
                return;
            }
            self.clicked_icon = s.folded;
        }
        if self.transition.is_some() {
            return;
        }
        let map = Mapping::new(s, w);
        let p = local(e.position);
        let resize = !s.folded
            && (!s.sampling || e.modifiers.alt)
            && p.x > map.width - 23.
            && p.y > map.height - 23.;
        if !s.folded
            && !resize
            && s.kind == Kind::Text
            && (s.editing || (e.button == MouseButton::Left && !e.modifiers.control))
            && map.in_text(p)
        {
            return;
        }
        if e.button == MouseButton::Right || e.modifiers.control {
            managed::context_menu(self.token, map.anchor(p));
        } else if resize {
            send(self.token, "drag", "resize", "");
        } else if !s.folded && s.sampling && !e.modifiers.alt {
            if !s.ready {
                return;
            }
            w.focus(&self.focus, cx);
            let sample = map.pixel(p, s);
            self.grip = if s.choosing {
                send(
                    self.token,
                    "range",
                    "",
                    &format!("[{},{},{},{}]", sample.x, sample.y, sample.x, sample.y),
                );
                Some(Grip::Region(sample))
            } else if let Some((i, offset)) = map.hit(p, s) {
                send(self.token, "pick", &i.to_string(), &coords(s.points[i]));
                Some(Grip::Point(offset))
            } else {
                send(self.token, "pick", "", &coords(sample));
                Some(Grip::Point(point(0., 0.)))
            };
        } else if s.folded || s.kind != Kind::Video || s.issue.is_empty() || p.y < 22. {
            send(
                self.token,
                "drag",
                if e.click_count == 2 { "double" } else { "move" },
                "",
            );
        }
    }

    fn scroll(&mut self, e: &ScrollEvent, w: &mut Window, cx: &mut Context<Self>) {
        let s = &self.data;
        let map = Mapping::new(s, w);
        let p = local(e.position);
        if self.transition.is_some()
            || s.folded
            || s.sampling
            || s.editing
            || (s.kind == Kind::Text && map.in_text(p))
        {
            return;
        }
        let delta = e.delta.pixel_delta(px(30.));
        if delta.y == px(0.) || delta.x.abs() > delta.y.abs() {
            return;
        }
        let steps = (f64::from(f32::from(delta.y)) / 30.).clamp(-3., 3.);
        if managed::scroll(self.token, map.anchor(p), steps) {
            cx.stop_propagation();
        }
    }

    fn track(&mut self, position: Point<Pixels>, release: bool, w: &Window) {
        #[cfg(windows)]
        if managed::drag_pointer(self.token) {
            return;
        }
        let s = &self.data;
        if !s.ready || self.transition.is_some() || s.folded {
            return;
        }
        let map = Mapping::new(s, w);
        let p = local(position);
        match self.grip {
            Some(Grip::Region(start)) => {
                let end = map.pixel(p, s);
                send(
                    self.token,
                    if release { "rangeEnd" } else { "range" },
                    "",
                    &format!("[{},{},{},{}]", start.x, start.y, end.x, end.y),
                );
            }
            Some(Grip::Point(offset)) => {
                let sample = map.pixel(p + offset, s);
                send(
                    self.token,
                    if release { "release" } else { "move" },
                    "",
                    &coords(sample),
                );
                self.lens = Some(sample);
            }
            None if !release && !s.choosing && !w.modifiers().alt => {
                let sample = map.pixel(p, s);
                if self.lens != Some(sample) {
                    send(self.token, "lens", "", &coords(sample));
                    self.lens = Some(sample)
                }
            }
            _ => {}
        }
        if release {
            self.grip = None
        }
    }

    fn markers(&self, w: &Window, cx: &App) -> Div {
        let s = &self.data;
        let map = Mapping::new(s, w);
        let mut layer = div().absolute().inset_0().overflow_hidden();
        if let [x, y, width, height] = s.area.as_slice() {
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(*x as f32 * map.sx))
                    .top(px(*y as f32 * map.sy))
                    .w(px(*width as f32 * map.sx))
                    .h(px(*height as f32 * map.sy))
                    .border_1()
                    .border_color(white())
                    .bg(cx.theme().primary.opacity(0.12))
                    .shadow(style::lift(cx, true)),
            );
        }
        let mut labels: Vec<(f32, f32)> = vec![];
        let mut numbered = Vec::new();
        for (i, p) in s.points.iter().enumerate() {
            let center = map.center(*p);
            let x = center.x.round();
            let y = center.y.round();
            let active = i == s.selected;
            let ring = row()
                .absolute()
                .left(px(x - 8.))
                .top(px(y - 8.))
                .size(px(16.))
                .rounded_full()
                .p(px(1.))
                .border_2()
                .border_color(if active {
                    cx.theme().primary
                } else {
                    black().opacity(0.85)
                })
                .child(
                    div()
                        .rounded_full()
                        .size_full()
                        .border_2()
                        .border_color(white()),
                );
            if active {
                numbered.push(ring)
            } else {
                layer = layer.child(ring)
            }
            // Leave the center pixel clear and move labels around nearby
            // markers. The selected ring is painted last.
            for (dx, dy) in [(13., -13.), (-13., -13.), (13., 13.), (-13., 13.)] {
                let (a, b) = (x + dx, y + dy);
                if a < 9.
                    || b < 9.
                    || a > map.width - 9.
                    || b > map.height - 9.
                    || labels
                        .iter()
                        .any(|(u, v)| (u - a).abs() < 18. && (v - b).abs() < 17.)
                    || s.points.iter().any(|p| {
                        let q = map.center(*p);
                        (q.x - a).abs() < 11. && (q.y - b).abs() < 11.
                    })
                {
                    continue;
                }
                labels.push((a, b));
                layer = layer.child(
                    row()
                        .absolute()
                        .left(px(a - 9.))
                        .top(px(b - 8.))
                        .min_w(px(18.))
                        .h(px(16.))
                        .rounded_full()
                        .justify_center()
                        .text_size(px(10.))
                        .text_color(white())
                        .bg(if active {
                            cx.theme().primary
                        } else {
                            black().opacity(0.74)
                        })
                        .child((i + 1).to_string()),
                );
                break;
            }
        }
        layer.children(numbered)
    }

    // The same texture and crop are used right up to the 48pt tile. A
    // second image fading in here causes a visible double exposure.
    fn picture(image: &Arc<RenderImage>, folded: f32, cx: &App) -> Div {
        let image = image.clone();
        div()
            .relative()
            .size_full()
            .rounded(px(14. * folded))
            .bg(style::paper(cx).opacity(folded))
            .child(
                // Only the card sets the clip. An img element's intrinsic
                // aspect ratio can stretch its layout past the bottom inset.
                canvas(
                    |_, _, _| (),
                    move |clip, _, w, _| {
                        let target = if folded == 0. {
                            clip
                        } else {
                            ObjectFit::Cover.get_bounds(clip, image.size(0))
                        };
                        let radii = Corners::all(px(10. * folded));
                        let _ = w.paint_image(clip, target, radii, image, 0, false);
                    },
                )
                .absolute()
                .inset(px(4. * folded)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(14. * folded))
                    .border_1()
                    .border_color(style::edge(cx).opacity(folded)),
            )
    }

    fn tile(&self, cx: &App) -> Div {
        if let Some(image) = &self.texture {
            return Self::picture(image, 1., cx).cursor_pointer();
        }
        let s = &self.data;
        let tile = row()
            .size_full()
            .rounded(px(14.))
            .bg(style::paper(cx))
            .border_1()
            .border_color(style::edge(cx))
            .justify_center()
            .cursor_pointer()
            .text_color(cx.theme().primary);
        if s.kind == Kind::Text
            && let Some(note) = &self.note
            && !note.preview.is_empty()
        {
            return tile.child(
                stack()
                    .w(px(34.))
                    .h(px(35.))
                    .gap(px(3.))
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(13.))
                            .h(px(2.))
                            .rounded_full()
                            .bg(cx.theme().primary),
                    )
                    .child(
                        div()
                            .text_size(px(8.))
                            .line_height(px(10.))
                            .line_clamp(3)
                            .text_color(cx.theme().foreground)
                            .child(note.preview.clone()),
                    ),
            );
        }
        let icon = match s.kind {
            Kind::Image => IconName::Image,
            Kind::Video => IconName::Video,
            _ if s.note.is_empty() => IconName::FileText,
            _ => IconName::NotebookPen,
        };
        tile.child(Icon::new(icon).size(px(19.)))
    }

    fn media(&self) -> Div {
        let s = &self.data;
        // Leave ready video transparent for the native player underneath.
        // GPUI still draws controls and owns the entire pointer hit area.
        if s.issue.is_empty() && s.duration > 0. {
            #[cfg(windows)]
            return div()
                .size_full()
                .bg(black())
                .children(super::managed::video_plane(self.token));
            #[cfg(target_os = "macos")]
            return div().size_full();
        }
        let view = stack()
            .size_full()
            .items_center()
            .justify_center()
            .bg(black())
            .rounded(px(10.))
            .text_color(white());
        if !s.issue.is_empty() {
            view.gap(px(6.))
                .p(px(10.))
                .child(
                    div()
                        .text_size(px(12.))
                        .overflow_hidden()
                        .child(s.issue.clone()),
                )
                .child(self.command(
                    Button::new("retry").small().label(label("重试", "Retry")),
                    "retry",
                    "",
                ))
        } else {
            view.child(Spinner::new())
        }
    }

    fn expanded(&self, w: &Window, cx: &App) -> Div {
        match self.data.kind {
            Kind::Text => self.text(cx),
            Kind::Video => self.media(),
            _ => {
                let mut view = div().relative().size_full().overflow_hidden();
                if let Some(image) = &self.texture {
                    view = view.child(Self::picture(image, 0., cx));
                } else if !self.data.issue.is_empty() {
                    view = view
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(style::paper(cx))
                        .child(
                            div()
                                .text_size(px(11.))
                                .p(px(6.))
                                .child(self.data.issue.clone()),
                        );
                } else {
                    view = view
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Spinner::new());
                }
                view.when(self.data.ready, |v| v.child(self.markers(w, cx)))
            }
        }
    }

    fn contents(&self, w: &mut Window, cx: &App) -> Div {
        let s = &self.data;
        let Some(animation) = self.transition else {
            return if s.folded {
                self.tile(cx)
            } else {
                self.expanded(w, cx)
            };
        };
        let fold = animation.fold;
        let progress = if cx.reduce_motion() {
            f64::from(fold.collapsing)
        } else {
            fold.progress(animation.started.elapsed().as_secs_f64())
        };
        if progress == f64::from(fold.collapsing) && s.folded == fold.collapsing {
            // Native resize must not beat the final frame. The owner checks
            // the animation stamp in case a display change supersedes us.
            let token = self.token;
            w.on_next_frame(move |_, _| managed::finish_fold(token, animation.started));
        } else {
            w.request_animation_frame();
        }
        #[cfg(target_os = "macos")]
        if s.kind == Kind::Video {
            managed::video_frame(self.token, animation.started, progress);
        }
        let frame = fold.bounds(progress);
        // Desktop points and the GPUI viewport can have different scales
        // on a secondary monitor. Match the live tile at both endpoints.
        let viewport = w.viewport_size();
        let x = |points: f64| viewport.width * (points / fold.window.width) as f32;
        let y = |points: f64| viewport.height * (points / fold.window.height) as f32;
        let p = progress as f32;
        let rect = div()
            .absolute()
            .left(x(frame.x))
            .top(y(frame.y))
            .w(x(frame.width))
            .h(y(frame.height))
            .overflow_hidden()
            .opacity(s.opacity + (1. - s.opacity) * p);
        let body = if let Some(image) = &self.texture {
            Self::picture(image, p, cx)
        } else {
            // Keep the full text layout stable while the visible card shrinks.
            // Both the preview and the content move with the same rectangle.
            let blend = ((p - 0.65) / 0.35).clamp(0., 1.);
            let mut body = div().relative().size_full();
            if blend < 1. {
                if s.kind == Kind::Text {
                    body = body
                        .rounded(px(12. + 2. * p))
                        .bg(style::paper(cx))
                        .border_1()
                        .border_color(style::edge(cx))
                        .child(
                            div()
                                .absolute()
                                .inset(px(5. * p))
                                .overflow_hidden()
                                .opacity(1. - blend)
                                .child(
                                    div()
                                        .w(x(fold.expanded.width))
                                        .h(y(fold.expanded.height))
                                        .child(self.text(cx)),
                                ),
                        );
                } else {
                    #[cfg(windows)]
                    let video = (s.kind == Kind::Video && s.issue.is_empty() && s.duration > 0.)
                        .then(|| managed::video_plane(self.token))
                        .flatten()
                        .map(|plane| plane.read(cx).frame(px(14. * p)));
                    #[cfg(windows)]
                    let content = video.unwrap_or_else(|| self.expanded(w, cx));
                    #[cfg(target_os = "macos")]
                    let content = self.expanded(w, cx);
                    body = body.child(content);
                }
            }
            body.when(blend > 0., |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(blend)
                        .child(self.tile(cx)),
                )
            })
        };
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(rect.child(body))
    }

    pub(super) fn canvas(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let resize = self.hovering
            && !self.data.folded
            && self.transition.is_none()
            && (!self.data.sampling || w.modifiers().alt);
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            // Keep translucent pins on the same GPUI opacity path at both
            // endpoints. Native video is behind this tree.
            .when(
                self.transition.is_none() && !self.data.folded && self.data.kind != Kind::Video,
                |d| d.opacity(self.data.opacity),
            )
            .when(self.data.sampling && !w.modifiers().alt, |d| {
                d.cursor(CursorStyle::Crosshair)
            })
            .child(self.contents(w, cx))
            .when(resize, |d| {
                d.child(
                    row()
                        .absolute()
                        .right(px(3.))
                        .bottom(px(3.))
                        .size(px(19.))
                        .rounded_full()
                        .bg(style::paper(cx))
                        .shadow(style::lift(cx, false))
                        .justify_center()
                        .cursor(CursorStyle::ResizeUpLeftDownRight)
                        .child(Icon::new(IconName::ArrowDownRight).size(px(13.))),
                )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::down))
            .on_scroll(cx.listener(Self::scroll))
            .on_mouse_move(
                cx.listener(|view, e: &MouseMoveEvent, w, _| view.track(e.position, false, w)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, e: &MouseUpEvent, w, _| view.track(e.position, true, w)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, e: &MouseUpEvent, w, _| view.track(e.position, true, w)),
            )
            .on_modifiers_changed(cx.listener(|view, _: &ModifiersChangedEvent, _, cx| {
                if view.hovering && view.data.sampling {
                    cx.notify()
                }
            }))
    }
}
