//! A frozen display and a small annotation tile have independent lifetimes.
//! Moving a selection only changes the four clips, outline and pixel readout.
pub(crate) mod freeze;

use crate::overlay::send;

pub(crate) mod canvas;
mod colors;
mod controls;
pub(crate) mod paint;

pub(crate) use controls::{panel as host, tool_icon};
mod editor;
mod inline;

pub(crate) mod stage;
use crate::{
    library::{label, style},
    overlay::{tool, toolbar},
    raster,
};
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use gpui_component::{
    ActiveTheme, Disableable, Selectable, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName as I;

#[cfg(target_os = "macos")]
pub(crate) use stage::{dismiss_thumbnail, thumbnail_rect};
use std::{sync::Arc, time::Instant};

type Box4 = [f32; 4];

fn tween_bounds(from: Box4, to: Box4, remaining: f32, scale: f32) -> Box4 {
    // Snap each edge once. Rounding the origin and extent independently can
    // make a stationary right or bottom edge jump by one device pixel.
    let edge = |a: f32, b: f32| ((b + (a - b) * remaining) * scale).round() / scale;
    let [x, y, w, h] = from;
    let [tx, ty, tw, th] = to;
    let left = edge(x, tx);
    let top = edge(y, ty);
    [
        left,
        top,
        edge(x + w, tx + tw) - left,
        edge(y + h, ty + th) - top,
    ]
}

#[derive(Default)]
struct State {
    mode: String,
    editor_bar: Option<controls::Bar>,
    editor: Option<editor::Snapshot>,
    input: Option<inline::Input>,
    target: Option<Box4>,
    origin: Option<Box4>,
    marks: Option<Box4>,
    avoid: Option<Box4>,
    live: bool,
    accepted: bool,
    animated: bool,
    historical: bool,
    shade: bool,
    dimensions: String,
    color: String,
    pixels: Vec<u32>,
    bar: controls::Bar,
    template_options: Option<usize>,
}

pub(crate) struct Capture {
    token: u64,
    first_frame: crate::overlay::FirstFrame,
    state: State,
    #[cfg(windows)]
    focus: FocusHandle,
    name: Option<Entity<InputState>>,
    colors: Option<colors::Colors>,
    input: Option<inline::Field>,
    base: Option<Arc<RenderImage>>,
    layer: Option<Arc<RenderImage>>,
    drawn_selection: Option<Box4>,
    tween: Option<(Box4, Instant)>,
}
impl Capture {
    pub(crate) fn new(token: u64, _w: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_window_bounds(_w, |s, _, _| {
            #[cfg(windows)]
            if s.state.mode == "screen" {
                crate::overlay::defer_stage(stage::Action::DisplaysChanged);
            }
            if s.state.editor.is_some() {
                crate::overlay::defer_markup(host::Action::Resize(s.token));
            }
        })
        .detach();
        cx.on_release(|s, cx| {
            if s.state.editor.is_some() {
                andthen_application::markup::viewport::release(s.token);
            }
            for frame in [s.base.take(), s.layer.take()].into_iter().flatten() {
                cx.drop_image(frame, None);
            }
        })
        .detach();
        Self {
            token,
            first_frame: Default::default(),
            state: State::default(),
            #[cfg(windows)]
            focus: cx.focus_handle(),
            name: None,
            colors: None,
            input: None,
            base: None,
            layer: None,
            drawn_selection: None,
            tween: None,
        }
    }

    pub(crate) fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let projection = host::state(self.token).or_else(|| stage::state(self.token));
        if let Some(next) = projection {
            self.project(next, w, cx);
        }
    }
    fn project(&mut self, mut next: State, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.state.mode.is_empty() && matches!(next.mode.as_str(), "screen" | "editor") {
            w.focus(&self.focus, cx);
        }
        // Workbench coordinates use one continuous desktop scale. GPUI
        // renders each window at its monitor's own DPI.
        #[cfg(windows)]
        if matches!(next.mode.as_str(), "screen" | "thumbnail") {
            let ratio = crate::platform::pin_panel::scale() as f32 / w.scale_factor();
            for item in [
                &mut next.origin,
                &mut next.target,
                &mut next.avoid,
                &mut next.marks,
            ]
            .into_iter()
            .flatten()
            {
                for value in item {
                    *value *= ratio;
                }
            }
        }
        if let Some(bar) = next.editor_bar.take() {
            let Some(scene) = andthen_application::markup::viewport::snapshot(self.token) else {
                return;
            };
            next.editor = Some(editor::Snapshot { bar, scene });
        }
        if let Some(input) = &next.input {
            self.begin_input(input, w, cx);

            stage::label::measure(self.token, w);
        }
        if next.editor.is_some() || next.mode == "style" {
            let colors = self
                .colors
                .get_or_insert_with(|| colors::Colors::new(w, cx, next.editor.is_some()));
            colors.sync(&next, w, cx);
        }
        if next.editor.is_some() && self.name.is_none() {
            self.name =
                Some(cx.new(|cx| {
                    InputState::new(w, cx).placeholder(label("预设名称", "Preset name"))
                }));
            if let Some(field) = &self.name {
                cx.subscribe_in(
                    field,
                    w,
                    |s, input, event: &gpui_component::input::InputEvent, w, cx| {
                        use gpui_component::input::InputEvent;
                        match event {
                            InputEvent::Change => cx.notify(),
                            InputEvent::PressEnter { .. } if !input.read(cx).is_composing() => {
                                let value = input.read(cx).value();
                                if !value.trim().is_empty()
                                    && s.state
                                        .editor
                                        .as_ref()
                                        .is_some_and(|e| e.save(value.trim(), w, cx))
                                {
                                    w.blur(cx);
                                }
                            }
                            _ => {}
                        }
                    },
                )
                .detach();
                let focus = field.focus_handle(cx);
                cx.on_focus(&focus, w, |s, _, _| send(s.token, "editing", "1", ""))
                    .detach();
                cx.on_blur(&focus, w, |s, _, _| send(s.token, "editing", "0", ""))
                    .detach();
            }
        }
        if next.mode == "loupe"
            && next.pixels.len() == 121
            && (next.pixels != self.state.pixels || self.base.is_none())
        {
            // Compose one antialiased circular texture. GPUI clips children
            // to a rectangular content mask even on a rounded parent.
            let tile = (11. * w.scale_factor()).round().max(1.) as u32;
            let edge = tile * 11;
            let center = edge as f32 * 0.5;
            let bitmap = image::RgbaImage::from_fn(edge, edge, |x, y| {
                let distance = (x as f32 + 0.5 - center).hypot(y as f32 + 0.5 - center);
                let alpha = ((center + 0.5 - distance).clamp(0., 1.) * 255.) as u8;
                let color = next.pixels[((y / tile) * 11 + x / tile) as usize];
                let shade = if x % tile == 0 || y % tile == 0 {
                    0.84
                } else {
                    1.
                };
                let channel = |shift: u32| (((color >> shift) & 255) as f32 * shade) as u8;
                image::Rgba([channel(0), channel(8), channel(16), alpha])
            });
            let frame = Arc::new(RenderImage::new([image::Frame::new(bitmap)]));
            if let Some(old) = self.base.replace(frame) {
                cx.drop_image(old, Some(w));
            }
        }
        for (slot, frame) in [(0, &mut self.base), (1, &mut self.layer)] {
            if let Some(new) = raster::take(self.token, slot) {
                if slot == 0 && next.mode == "screen" {
                    stage::displayed(self.token, &new);
                }
                if let Some(old) = frame.replace(new) {
                    cx.drop_image(old, Some(w));
                }
            } else if slot == 1
                && next.marks.is_none()
                && let Some(old) = frame.take()
            {
                cx.drop_image(old, Some(w));
            }
        }
        if self.state.target != next.target || !next.animated {
            // The pointer may cross several windows between frames. Always
            // retarget from the last frame the user actually saw.
            self.tween = if next.animated
                && !next.live
                && let (Some(old), Some(new)) = (self.drawn_selection, next.target)
            {
                let size = w.viewport_size();
                let visible = |[x, y, d, h]: Box4| {
                    x + d > 0.
                        && y + h > 0.
                        && x < f32::from(size.width)
                        && y < f32::from(size.height)
                };
                (old != new && visible(old) && visible(new)).then(|| (old, Instant::now()))
            } else {
                None
            };
        }
        if let Some(start) = next.origin {
            self.tween = Some((start, Instant::now()));
        }
        self.state = next;
        cx.notify()
    }
    fn position(&mut self, w: &mut Window) -> Option<Box4> {
        let mut target = self.state.target?;
        if let Some((from, start)) = self.tween {
            let duration = if self.state.mode == "thumbnail" {
                0.32
            } else {
                0.135
            };
            let t = start.elapsed().as_secs_f32() / duration;
            if t < 1. {
                target = tween_bounds(from, target, (1. - t).powi(3), w.scale_factor());
                w.request_animation_frame();
            } else {
                self.tween = None;
            }
        }
        Some(target)
    }
    fn screen(&mut self, w: &mut Window, cx: &App) -> Div {
        let rect = self.position(w);
        self.drawn_selection = rect;
        let state = &self.state;
        let size = w.viewport_size();
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        let mut view = div().relative().size_full().overflow_hidden();
        let [x, y, d, h] = rect.unwrap_or_default();
        if state.live {
            return view.when(rect.is_some(), |v| {
                v.child(
                    area([x, y, d, h])
                        .rounded(px(11.))
                        .border_2()
                        .border_color(rgb(0x5f9fff)),
                )
            });
        }
        if !state.shade {
            if state.historical {
                view = view.bg(style::canvas(cx));
                // After a monitor disconnects, the texture is the accepted
                // selection itself, including pixels outside any preview tile.
                if let (Some(base), Some(crop)) = (&self.base, rect) {
                    view = view.child(texture(base.clone(), Some(crop), Some(crop)));
                }
            } else if let Some(base) = &self.base {
                view = view.child(texture(base.clone(), None, None));
            }
            if let (Some(frame), Some(region), Some(crop)) = (&self.layer, state.marks, rect) {
                view = view.child(texture(frame.clone(), Some(region), Some(crop)));
            }
        }
        let (l, r, t, b) = (
            x.clamp(0., width),
            (x + d).clamp(0., width),
            y.clamp(0., height),
            (y + h).clamp(0., height),
        );
        if !state.historical {
            for cell in [
                [0., 0., width, t],
                [0., b, width, height - b],
                [0., t, l, b - t],
                [r, t, width - r, b - t],
            ] {
                if cell[2] > 0. && cell[3] > 0. {
                    view = view.child(area(cell).bg(black().opacity(0.38)))
                }
            }
        }
        if l >= r || t >= b || state.shade {
            return view;
        }
        // GPUI draws a box shadow across the entire transparent rectangle.
        // Only the four exterior masks above should alter frozen pixels.
        view = view.child(area([x, y, d, h]).border_1().border_color(white()));
        if state.accepted && !state.historical {
            let dot = 7_f32.min(d / 3.).min(h / 3.);
            for (u, v) in [
                (0., 0.),
                (0.5, 0.),
                (1., 0.),
                (1., 0.5),
                (1., 1.),
                (0.5, 1.),
                (0., 1.),
                (0., 0.5),
            ] {
                view = view.child(
                    area([x + d * u - dot / 2., y + h * v - dot / 2., dot, dot])
                        .rounded_full()
                        .bg(white())
                        .shadow_sm(),
                );
            }
        }
        if !state.dimensions.is_empty() {
            let tag_width = (state.dimensions.len() as f32 * 7. + 22.).min(width);
            let mx = l.min((width - tag_width - 6.).max(0.)).max(0.);
            let top = t - 34.;
            let bottom = b + 8.;
            let fits = |v: f32| {
                v >= 4.
                    && v + 26. <= height - 4.
                    && state.avoid.is_none_or(|[ax, ay, aw, ah]| {
                        ax >= mx + tag_width || ax + aw <= mx || ay >= v + 26. || ay + ah <= v
                    })
            };
            let my = [top, bottom, t + 8., b - 34.]
                .into_iter()
                .find(|&v| fits(v))
                .unwrap_or(6.);
            view = view.child(
                area([mx, my, tag_width, 26.])
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .bg(black().opacity(0.78))
                    .text_color(white())
                    .text_size(px(12.))
                    .child(state.dimensions.clone()),
            );
        }
        view
    }

    fn loupe(&self, w: &Window, cx: &App) -> Div {
        let size = w.viewport_size();
        let d = f32::from(size.width).min(f32::from(size.height) - 43.);
        let cell = ((d - 8.) / 11.).floor().clamp(1., 11.);
        let grid = cell * 11.;
        let mut pixels = div().relative().size(px(grid));
        if let Some(frame) = &self.base {
            pixels = pixels.child(texture(frame.clone(), None, None));
        }
        for (n, c) in [(1., black()), (0., white())] {
            pixels = pixels.child(
                area([5. * cell - n, 5. * cell - n, cell + 2. * n, cell + 2. * n])
                    .border_1()
                    .border_color(c),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .child(
                div()
                    .p(px(4.))
                    .rounded_full()
                    .bg(style::paper(cx))
                    .child(pixels),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded_full()
                    .px(px(10.))
                    .h(px(28.))
                    .bg(style::paper(cx))
                    .text_color(cx.theme().foreground)
                    .text_size(px(12.))
                    .font_family(cx.theme().mono_font_family.clone())
                    .whitespace_nowrap()
                    .child(
                        div()
                            .size(px(13.))
                            .rounded_full()
                            .bg(rgb(self.state.pixels[60]))
                            .border_1()
                            .border_color(cx.theme().foreground.opacity(0.24)),
                    )
                    .child(self.state.color.clone()),
            )
    }
}
fn area([x, y, d, h]: Box4) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(d)).h(px(h))
}
fn texture(image: Arc<RenderImage>, dest: Option<Box4>, clip: Option<Box4>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, w, _| {
            let local = |[x, y, width, height]: Box4| {
                Bounds::new(
                    bounds.origin + point(px(x), px(y)),
                    size(px(width), px(height)),
                )
            };
            let target = dest.map(local).unwrap_or(bounds);
            let clip = clip.map(local).unwrap_or(bounds).intersect(&bounds);
            if !clip.is_empty() {
                let _ = w.paint_image(clip, target, Corners::default(), image, 0, false);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}
impl Render for Capture {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.state.mode.as_str() {
            "thumbnail" => {
                let token = self.token;
                let rect = self.position(w);
                let mut image = div().relative().size_full().overflow_hidden();
                if let Some(frame) = &self.base {
                    image = image.child(texture(frame.clone(), rect, None));
                }
                div().size_full().child(
                    image
                        .id("thumbnail")
                        .aria_label(label("编辑标注", "Edit capture"))
                        .cursor_pointer()
                        .on_click(move |_, _, _| send(token, "edit", "", "")),
                )
            }
            "input" => self.inline(cx),
            "editor" => {
                let editor = self.editor(w, cx);
                if self.state.editor.is_some() && self.name.is_some() && self.base.is_some() {
                    self.first_frame.rendered(self.token, w, |id| {
                        crate::overlay::defer_markup(host::Action::Presented(id))
                    });
                }
                editor
            }
            "screen" => self.screen(w, cx),
            "loupe" => self.loupe(w, cx),
            mode => {
                let token = self.token;
                let bar = &self.state.bar;
                match mode {
                    "style" => bar.styles(token, self.colors.as_ref(), cx),
                    "tools" => bar.tools(token, cx),
                    "more" => bar.more(token, cx),
                    "templates" => bar.templates(token, self.state.template_options, cx),
                    _ => bar.row(token, cx),
                }
                .on_mouse_move(move |e, w, _| host::track_loupe(token, e.position, w))
            }
        };
        #[cfg(windows)]
        if matches!(self.state.mode.as_str(), "screen" | "editor") {
            return stage::input::bind(
                body,
                &self.focus,
                self.state.mode == "screen",
                self.state.live,
                w,
            );
        }
        body
    }
}

pub(crate) fn deliver(
    commit: andthen_application::capture::delivery::Commit,
    revision: i64,
    frame: Option<&andthen_application::capture::delivery::Rendered<'_>>,
) {
    use andthen_application::capture::delivery::{Services, rendered};
    let ports = Services {
        choose: crate::platform::choose_capture,
        saved: crate::platform::capture_saved,
        measure: crate::platform::measure,
        copy: crate::platform::write_materials,
        read: crate::platform::read_image,
        recognize: crate::platform::recognize_image,
    };
    rendered(
        commit,
        revision,
        crate::english(),
        capture_title(),
        frame,
        ports,
    );
}

pub(crate) fn capture_title() -> String {
    let now = jiff::Zoned::now();
    let date = now.strftime(if crate::english() {
        "%b %-d, %H:%M:%S"
    } else {
        "%-m月%-d日 %H:%M:%S"
    });
    format!("{} {date}", label("截图", "Screenshot"))
}

#[cfg(all(test, not(windows)))]
#[path = "platform/windows/capture/deadline.rs"]
mod capture_deadline;

#[cfg(test)]
mod tests {
    use super::tween_bounds;

    #[test]
    fn snapping_keeps_shared_edges_still_on_each_display_scale() {
        for scale in [1., 2.] {
            let from = [10., 20., 90., 80.];
            let step = 1. / scale;
            let to = [10. + step, 20. + step, 90. - step, 80. - step];
            let [x, y, width, height] = tween_bounds(from, to, 0.5, scale);
            assert_eq!((x + width, y + height), (100., 100.));
        }
    }
}
