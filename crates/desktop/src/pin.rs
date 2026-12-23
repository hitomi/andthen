//! One stateful GPUI surface per pin or accessory. The platform owns
//! display-space positioning, AVPlayer, system profiles and durable writes.
mod canvas;
mod colors;
mod controls;
pub(crate) mod icons;
pub(crate) mod managed;
mod note;
use crate::{
    chrome,
    library::{Editor, style},
    overlay::{send, tool, toolbar},
    raster,
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
    scroll::ScrollableElement,
    spinner::Spinner,
};
use gpui_kit_assets::IconName;
use managed::Part;
use std::sync::Arc;

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

fn row() -> Div {
    div().flex().items_center().gap(px(4.))
}
fn stack() -> Div {
    div().flex().flex_col().min_h_0().min_w_0()
}
fn divider(cx: &App) -> Div {
    div().flex_shrink_0().w_full().h(px(1.)).bg(style::edge(cx))
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Sample {
    x: i32,
    y: i32,
}

#[derive(Clone)]
struct Entry {
    point: Sample,
    color: String,
    label: String,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Text,
    Image,
    Video,
}

#[derive(Default, Clone)]
struct Snapshot {
    surface: Option<Part>,
    kind: Kind,
    title: String,
    note: String,
    id: String,
    text: Option<Arc<str>>,
    revision: u64,
    insertion: u64,
    folded: bool,
    turning: bool,
    reoriented: bool,
    editing: bool,
    composing: bool,
    pause_key: &'static str,
    speed: f32,
    mode: usize,
    custom_speed: bool,
    opacity: f32,
    font: f32,
    pass: bool,
    effect: String,
    profile: String,
    profiles: Vec<String>,
    detected: bool,
    sampling: bool,
    choosing: bool,
    ready: bool,
    video_frame: bool,
    points: Vec<Sample>,
    width: i32,
    height: i32,
    selected: usize,
    area: Vec<f64>,
    image: bool,
    issue: String,
    playing: bool,
    muted: bool,
    looping: bool,
    duration: f32,
    seconds: f32,
    source: String,
    original: bool,
    automatic: bool,
    visible: bool,
    labels: bool,
    format: String,
    swatch: isize,
    samples: Vec<Entry>,
    palette: Vec<String>,
    values: Vec<String>,
    value: String,
    cells: Vec<String>,
}

pub(crate) struct Pin {
    token: u64,
    first_frame: crate::overlay::FirstFrame,
    data: Snapshot,
    focus: FocusHandle,
    texture: Option<Arc<RenderImage>>,
    note: Option<note::Note>,
    sliders: controls::Sliders,
    rows: ScrollHandle,
    strip: ScrollHandle,
    transition: Option<managed::Transition>,
    hovering: bool,
    clicked_icon: bool,
    grip: Option<canvas::Grip>,
    lens: Option<Sample>,
}

impl Pin {
    pub(crate) fn new(token: u64, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.on_release(|view, cx| {
            if let Some(image) = view.texture.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        Self {
            token,
            first_frame: Default::default(),
            focus,
            data: Default::default(),
            texture: None,
            note: None,
            sliders: Default::default(),
            rows: ScrollHandle::new(),
            strip: ScrollHandle::new(),
            transition: None,
            hovering: false,
            clicked_icon: false,
            grip: None,
            lens: None,
        }
    }

    pub(crate) fn apply(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some((mut next, main)) = managed::snapshot(self.token) else {
            return;
        };
        if next.surface == Some(Part::Body) || next.surface == Some(Part::Colors) {
            let texture = if next.image {
                raster::take(main, u8::from(next.surface == Some(Part::Colors)))
            } else {
                None
            };
            if (!next.image || texture.is_some())
                && let Some(old) = self.texture.take()
            {
                cx.drop_image(old, Some(w));
            }
            if let Some(image) = texture {
                self.texture = Some(image);
            }
        }
        if !next.ready || self.data.choosing != next.choosing {
            self.grip = None;
            self.lens = None;
        }
        if next.surface == Some(Part::Colors) {
            let selected = next.samples.get(next.selected).map(|s| s.point);
            if selected != self.data.samples.get(self.data.selected).map(|s| s.point)
                || next.selected != self.data.selected
                || next.revision != self.data.revision
                || next.samples.len() != self.data.samples.len()
            {
                if selected.is_some() {
                    self.rows.scroll_to_item(next.selected)
                }
                if let Ok(index) = usize::try_from(next.swatch) {
                    self.strip.scroll_to_item(index)
                }
            }
        }
        if next.kind == Kind::Text
            && let Some(body) = andthen_application::pins::text::body(&next.id)
        {
            next.revision = body.revision;
            next.title = body.title();
            if next.surface == Some(Part::Body)
                && (self.data.revision != next.revision || self.data.id != next.id)
            {
                next.text = Some(body.text);
            }
        }
        if next.surface == Some(Part::Body) && next.kind == Kind::Text {
            self.apply_note(&mut next, w, cx);
        }
        self.sliders.sync(&next, w, cx);
        self.data = next;
        cx.notify();
    }

    fn keyboard(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let s = &self.data;
        let key = e.keystroke.key.as_str();
        if e.keystroke.modifiers.modified() || s.composing {
            return;
        }
        let op = match key {
            "escape"
                if s.surface == Some(Part::Menu)
                    || s.surface == Some(Part::Colors)
                    || s.sampling =>
            {
                "escape"
            }
            "escape" if s.editing => "toggleEdit",
            "enter" if s.folded => "fold",
            "space" if s.kind == Kind::Video => "play",
            "backspace" | "delete" if s.ready => "delete",
            "up" | "down" | "left" | "right" if s.ready => "nudge",
            _ => return,
        };
        if !e.is_held || op == "nudge" {
            send(self.token, op, if op == "fold" { "false" } else { key }, "");
        }
        cx.stop_propagation();
    }

    fn command(&self, button: Button, op: &'static str, id: &'static str) -> Button {
        if op == "operations" {
            let owner = self.data.id.clone();
            let token = self.token;
            return button.on_click(move |_, _, cx| {
                let request =
                    match andthen_application::pins::registry::managed::SelectionRequest::new(
                        &owner,
                    ) {
                        Ok(request) => request,
                        Err(e) => return crate::feedback::show(e.message(crate::english()), cx),
                    };
                let read = request.clone();
                cx.spawn(async move |cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { read.selection() })
                        .await;
                    if !request.current() {
                        return;
                    }
                    cx.update(|cx| match result {
                        Ok(selection) => crate::operations::open_selection(
                            selection,
                            move || request.current(),
                            move || send(token, "escape", "", ""),
                            cx,
                        ),
                        Err(e) => crate::feedback::show(e.message(crate::english()), cx),
                    });
                })
                .detach();
            });
        }
        if matches!(op, "copy" | "qr" | "ai") && self.data.kind == Kind::Text {
            let pin = self.data.id.clone();
            return button.on_click(move |_, w, cx| {
                use andthen_application::{
                    pins::registry::managed::SelectionRequest, workspace::DesktopWorkspace,
                };
                let Some(app) = DesktopWorkspace::application() else {
                    return;
                };
                // A text pin is already in memory. Keep the instance and its
                // edit revision bound until the foreground action accepts it.
                let input = SelectionRequest::new(&pin).and_then(|request| {
                    let input = request.clone().selection()?;
                    request
                        .current()
                        .then_some(input)
                        .ok_or(andthen_application::workspace::tasks::Error::Stale)
                });
                let input = match input {
                    Ok(input) => input,
                    Err(e) => return crate::feedback::show(e.message(crate::english()), cx),
                };
                match op {
                    "qr" => {
                        crate::qr::open_selection(input, cx);
                    }
                    "ai" => {
                        app.open_ai(input, label("贴文", "Pinned text"), None, None, true);
                    }
                    _ => crate::platform::copy_selected_text(&input, w, cx),
                }
            });
        }
        let token = self.token;
        button.on_click(move |_, _, _| send(token, op, id, ""))
    }

    fn button(&self, op: &'static str, icon: IconName, title: impl Into<SharedString>) -> Button {
        let button = if matches!(
            self.data.surface,
            Some(Part::Tools | Part::Close | Part::Menu)
        ) {
            crate::overlay::floating_tool(op, icon, title)
        } else {
            tool(op, icon, title)
        };
        self.command(button, op, "")
    }
}

impl Render for Pin {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _tips = crate::overlay::rendering_toolbar(w);
        let body = match self.data.surface {
            Some(Part::Body) => {
                // A native resize can synchronously draw before the queued
                // snapshot arrives. Always use the live transition here.
                self.transition = managed::transition(self.token);
                let canvas = self.canvas(w, cx);
                if (self.data.kind == Kind::Image && self.data.ready && self.texture.is_some())
                    || (self.data.kind == Kind::Text && self.note.is_some())
                    || (self.data.kind == Kind::Video
                        && self.data.video_frame
                        && !self.data.folded
                        && self.transition.is_none())
                {
                    self.first_frame.rendered(self.token, w, managed::presented);
                }
                canvas
            }
            Some(Part::Tools) => self.tools(w, cx),
            Some(Part::Menu) => self.menu(cx),
            Some(Part::Colors) => self.inspector(w, cx),
            Some(Part::Lens) => self.loupe(cx),
            Some(Part::Close) => row()
                .size_full()
                .justify_center()
                .rounded_full()
                .bg(if self.hovering {
                    rgb(0xeb474b).into()
                } else {
                    style::paper(cx)
                })
                .border_1()
                .border_color(style::edge(cx))
                .child(
                    self.button("close", IconName::X, label("关闭贴窗", "Close pin"))
                        .w(px(24.))
                        .h(px(24.))
                        .rounded(px(12.))
                        .when(self.hovering, |b| b.text_color(white())),
                ),
            None => div(),
        };
        div()
            .id("pin-root")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .on_key_down(cx.listener(Self::keyboard))
            .on_hover(cx.listener(|view, hover: &bool, _, cx| {
                view.hovering = *hover;
                if matches!(
                    view.data.surface,
                    Some(Part::Body | Part::Tools | Part::Close)
                ) {
                    send(view.token, "hover", if *hover { "1" } else { "0" }, "");
                    if !hover {
                        view.lens = None
                    }
                    cx.notify();
                }
            }))
            .child(body)
    }
}
