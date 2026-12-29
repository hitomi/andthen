use super::{
    Editor, SampleError,
    gestures::Interaction,
    text,
    tools::{Gesture, corners},
};
use crate::ui::theme::overlay;
use gpui::{prelude::*, *};
use skia_safe::Point as Pos;

#[derive(Clone, Copy)]
pub(super) struct Projection {
    pub frame: Bounds<Pixels>,
    origin: Point<Pixels>,
    scale: f32,
}

impl Projection {
    pub fn new(page: &super::Page, area: Bounds<Pixels>) -> Self {
        let (out, dx, dy) = page.layout();
        let (w, h) = (out.width as f32, out.height as f32);
        let scale = (f32::from(area.size.width) / w).min(f32::from(area.size.height) / h);
        let size = size(px(w * scale), px(h * scale));
        let frame = Bounds::new(area.center() - size.center(), size);
        let origin = frame.origin
            + point(
                px((dx - page.crop.x()) as f32 * scale),
                px((dy - page.crop.y()) as f32 * scale),
            );
        Self {
            frame,
            origin,
            scale,
        }
    }

    fn image(self, point: Point<Pixels>) -> Pos {
        let d = point - self.origin;
        Pos::new(f32::from(d.x) / self.scale, f32::from(d.y) / self.scale)
    }

    pub fn local(self, p: Pos) -> Point<Pixels> {
        self.origin + point(px(p.x * self.scale), px(p.y * self.scale))
    }

    pub fn rect(self, r: skia_safe::Rect) -> Bounds<Pixels> {
        Bounds::from_corners(
            self.local(Pos::new(r.left(), r.top())),
            self.local(Pos::new(r.right(), r.bottom())),
        )
    }
}

impl Editor {
    pub(in crate::ui) fn preview_sampler<'a>(
        &self,
        area: Bounds<Pixels>,
        clip: Bounds<Pixels>,
        reader: Option<EntityId>,
        cx: &'a App,
    ) -> impl Fn(Point<Pixels>, u32) -> Result<u32, SampleError> + 'a {
        let preview = self.preview.read(cx);
        let frame = Projection::new(&self.state.page, area).frame;
        let visible = frame.intersect(&clip);
        move |p, background| {
            if !visible.contains(&p) {
                return Ok(background);
            }
            let local = p - frame.origin;
            preview.pixel(
                local.x / frame.size.width,
                local.y / frame.size.height,
                reader,
            )
        }
    }
}

pub(in crate::ui) fn preview(
    editor: &Entity<Editor>,
    area: Bounds<Pixels>,
    cx: &App,
) -> impl IntoElement + use<> {
    super::Preview::view(
        editor,
        Projection::new(&editor.read(cx).state.page, area).frame,
        cx,
    )
}

pub(in crate::ui) fn surface(
    editor: &Entity<Editor>,
    area: Bounds<Pixels>,
    viewport: Size<Pixels>,
    focus: &FocusHandle,
    back: impl Fn(&mut App) + 'static,
    host_key: impl Fn(Option<&str>, &KeyDownEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let mut canvas = div()
        .absolute()
        .size_full()
        .overflow_hidden()
        .track_focus(focus)
        .capture_key_up({
            let editor = editor.clone();
            move |e: &KeyUpEvent, _, cx| {
                if editor.read(cx).editing == Some("nudge")
                    && super::shortcut(&e.keystroke, cx).is_some_and(|key| key.starts_with("move-"))
                {
                    editor.update(cx, |state, _| state.end_edit());
                }
            }
        })
        .on_key_down({
            let editor = editor.clone();
            move |e, window, cx| {
                let action = super::shortcut(&e.keystroke, cx);
                if !editor.update(cx, |state, cx| state.key(action, e, window, cx)) {
                    host_key(action, e, window, cx);
                }
            }
        })
        .on_mouse_down(MouseButton::Right, {
            let editor = editor.clone();
            move |_, _, cx| {
                if !editor.update(cx, |state, cx| state.cancel(cx)) {
                    back(cx);
                }
            }
        });
    if !area.intersects(&Bounds::new(Point::default(), viewport)) {
        return canvas;
    }
    let state = editor.read(cx);
    let crop = state.state.page.crop;
    let view = Projection::new(&state.state.page, area);
    let cursor = match state.preset.tool.gesture {
        Gesture::Text => CursorStyle::IBeam,
        Gesture::Select => CursorStyle::Arrow,
        _ => CursorStyle::Crosshair,
    };
    canvas = canvas.child(super::Preview::view(editor, view.frame, cx));

    let content = view.rect(crop.into());
    let layer = || {
        div()
            .absolute()
            .left(content.left())
            .top(content.top())
            .w(content.size.width)
            .h(content.size.height)
    };
    let down = {
        let editor = editor.clone();
        let focus = focus.clone();
        move |e: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            window.focus(&focus, cx);
            editor.update(cx, |state, cx| {
                state.down(
                    view.image(e.position),
                    6. / view.scale,
                    e.click_count,
                    e.modifiers.shift,
                    cx,
                )
            });
        }
    };
    let hitbox = layer()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, down.clone())
        .when(matches!(state.interaction, Interaction::Polygon), |layer| {
            let editor = editor.clone();
            layer.on_mouse_move(move |e, _, cx| {
                editor.update(cx, |state, cx| {
                    state.polygon_preview(view.image(e.position), cx)
                });
            })
        })
        .on_scroll({
            let editor = editor.clone();
            move |e, _, cx| {
                let delta = f32::from(e.delta.pixel_delta(px(20.)).y);
                if delta.abs() >= 1.
                    && editor.read(cx).preset.tool.gesture != Gesture::Select
                    && editor.update(cx, |state, cx| state.wheel(delta.signum(), cx))
                {
                    cx.stop_propagation();
                }
            }
        });
    canvas = canvas.child(hitbox);
    {
        // Listen through the window so dragging remains continuous across screen edges.
        let editor = editor.clone();
        canvas = canvas.child(
            gpui::canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    // A press starts a new edit, including in popovers outside the canvas.
                    let target = editor.clone();
                    window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            target.update(cx, |e, _| e.end_edit());
                        }
                    });
                    let moving = editor.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture
                            && e.dragging()
                            && !matches!(
                                moving.read(cx).interaction,
                                Interaction::Idle | Interaction::Polygon
                            )
                        {
                            moving.update(cx, |state, cx| {
                                state.motion(view.image(e.position), e.modifiers.shift, false, cx)
                            });
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                            editor.update(cx, |state, cx| {
                                state.motion(view.image(e.position), e.modifiers.shift, true, cx);
                                state.end_edit();
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        );
    }

    let outline = |r: Bounds<Pixels>| {
        div()
            .absolute()
            .left(r.left())
            .top(r.top())
            .w(r.size.width)
            .h(r.size.height)
            .border_1()
            .border_color(rgb(overlay::SELECTION))
    };
    let handle = |(v, _)| {
        let side = px(8.);
        let p = view.local(v);
        div()
            .absolute()
            .left(p.x - side / 2.)
            .top(p.y - side / 2.)
            .size(side)
            .occlude()
            .on_mouse_down(MouseButton::Left, down.clone())
            .rounded_full()
            .bg(overlay::FOREGROUND)
            .border_1()
            .border_color(rgb(overlay::SELECTION))
    };
    match &state.interaction {
        Interaction::Text { input, .. } => {
            let p = state.selected().unwrap().a;
            let origin = view.local(Pos::new(p.x.round(), p.y.round()));
            canvas.child(layer().overflow_hidden().child(text::overlay(
                input.clone(),
                origin,
                view.scale,
                focus.clone(),
            )))
        }
        Interaction::Crop(crop) => {
            let r = view.rect(crop.rect);
            let shade = overlay::CROP_SHADE;
            canvas
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            for (a, b) in [
                                (content.origin, point(content.right(), r.top())),
                                (point(content.left(), r.bottom()), content.bottom_right()),
                                (point(content.left(), r.top()), r.bottom_left()),
                                (r.top_right(), point(content.right(), r.bottom())),
                            ] {
                                window.paint_quad(fill(Bounds::from_corners(a, b), shade));
                            }
                        },
                    )
                    .absolute()
                    .size_full(),
                )
                .child(outline(r).border_color(overlay::FOREGROUND))
                .children(corners(crop.rect).into_iter().map(handle))
        }
        Interaction::Idle | Interaction::Transform { .. }
            if state.preset.tool.gesture == Gesture::Select =>
        {
            if let Some(object) = state.selected() {
                canvas = canvas
                    .child(outline(
                        view.rect(object.bounds(crop.into())).dilate(px(2.)),
                    ))
                    .children(object.handles(crop.into()).map(handle));
            }
            canvas
        }
        _ => canvas,
    }
}
