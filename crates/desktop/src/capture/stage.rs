//! One generation per GPUI surface. Late launch, fade and pointer messages
//! are dropped when a new acquisition replaces a display or thumbnail.
pub(in crate::capture) mod label;
pub(in crate::capture) mod picker;
#[cfg(all(feature = "editor-probe", target_os = "macos"))]
mod probe;
#[cfg(all(feature = "editor-probe", target_os = "macos"))]
pub(in crate::capture) use probe::exercise_retake;
mod route;
mod screens;
pub(crate) fn finish_text(scene: &andthen_application::capture::scene::Lease) -> bool {
    super::canvas::current(scene).is_some_and(|c| {
        !label::wait_for_ime(&c.art, label::AfterComposition::Record)
            && label::finish_text(&c.art, true)
            && !c.art.edit_state().1
    })
}
#[cfg(target_os = "macos")]
pub(crate) mod input;
#[cfg(windows)]
pub(crate) mod win_input;
#[cfg(windows)]
pub(crate) use win_input as input;
mod window;
#[cfg(target_os = "macos")]
pub(crate) mod windows;
use super::{Box4, State};
#[cfg(windows)]
pub(crate) use crate::platform::capture::windows;
use crate::{overlay, platform::pin_panel::Panel};
use andthen_core::{
    Point, Rect,
    graphics::{desktop::andthen_capture_align, layout::andthen_thumbnail_frame},
};
use gpui::{App, Window};
pub(in crate::capture) use screens::notice_area;
pub(crate) use screens::{
    apply, close, feedback, install, mounted, pause, picker_id, pin_close, recover_window, repaint,
    show,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};
pub(crate) use window::{dismiss_thumbnail, publish, thumbnail_rect};
#[cfg(target_os = "macos")]
pub(crate) use windows::current as live_windows;

const DESKTOP_LEVEL: isize = 27;

pub(crate) fn thumbnail_visible(display: Rect) -> Rect {
    // Dock changes can alter the visible bounds while the SCK request is in flight.
    let all = windows::displays();
    all.iter()
        .find(|(frame, _)| *frame == display)
        .or_else(|| all.first())
        .map(|(_, visible)| *visible)
        .unwrap_or_default()
}

pub(crate) enum Event {
    Closed,
    Edit,
    Finish,
}

#[derive(Default, Clone, Copy)]
struct Selection {
    target: Rect,
    dimensions: Point,
    palette: u64,
    live: bool,
    accepted: bool,
    historical: bool,
    animated: bool,
}

enum Content {
    Display {
        scale: f64,
        selection: Selection,
        marks: Option<(Rect, std::sync::Weak<gpui::RenderImage>)>,
    },
    Loupe(Vec<u32>, picker::Format),
    Thumbnail {
        photo: Rc<andthen_application::capture::delivery::window::Window>,
        target: Rect,
        origin: Option<Rect>,
        lifetime: Duration,
        motion: bool,
    },
    Input(Box<label::Draft>),
}
struct Stage {
    base: std::sync::Weak<gpui::RenderImage>,
    frame: Rect,
    content: Content,
    window: Option<Panel>,
    key: bool,
    hidden: bool,
    retiring: bool,
    launched: bool,
}
impl Stage {
    fn new(frame: Rect, content: Content, key: bool) -> Self {
        Self {
            frame,
            content,
            key,
            base: Default::default(),
            window: None,
            hidden: false,
            retiring: false,
            launched: false,
        }
    }
    fn reserve(self) -> u64 {
        let token = overlay::reserve();
        STAGES.with_borrow_mut(|m| m.insert(token, self));
        token
    }
    fn projection(&self) -> State {
        match &self.content {
            Content::Display {
                scale,
                selection,
                marks,
            } => {
                let screen = self.frame;
                let aligned = |rect| local(screen, andthen_capture_align(screen, *scale, rect));
                let d = selection.dimensions;
                State {
                    mode: "screen".into(),
                    target: aligned(selection.target),
                    marks: marks.as_ref().and_then(|(area, _)| aligned(*area)),
                    avoid: super::host::frame(selection.palette).and_then(aligned),
                    animated: selection.animated,
                    live: selection.live,
                    accepted: selection.accepted,
                    historical: selection.historical,
                    shade: self.retiring,
                    dimensions: if d.x > 0. && d.y > 0. {
                        format!("{} × {}", d.x as u64, d.y as u64)
                    } else {
                        String::new()
                    },
                    ..Default::default()
                }
            }
            Content::Thumbnail { target, origin, .. } => State {
                mode: "thumbnail".into(),
                origin: origin.and_then(|r| local(self.frame, r)),
                target: origin.and_then(|_| local(self.frame, *target)),
                ..Default::default()
            },
            Content::Loupe(pixels, format) => State {
                mode: "loupe".into(),
                pixels: pixels.clone(),
                color: format.label(pixels[60]),
                ..Default::default()
            },
            Content::Input(draft) => draft.projection(),
        }
    }
    fn pass_through(&self) -> bool {
        self.retiring
            || matches!(
                self.content,
                Content::Thumbnail {
                    origin: Some(_),
                    ..
                } | Content::Loupe(..)
            )
    }
}
fn local(frame: Rect, r: Rect) -> Option<Box4> {
    (r.width > 0. && r.height > 0.).then_some([
        (r.x - frame.x) as f32,
        (frame.top() - r.top()) as f32,
        r.width as f32,
        r.height as f32,
    ])
}
thread_local! {static STAGES:RefCell<HashMap<u64,Stage>>=RefCell::default();}

pub(super) fn state(token: u64) -> Option<State> {
    STAGES.with_borrow(|m| m.get(&token).map(Stage::projection))
}

#[cfg(target_os = "macos")]
pub(crate) fn display_frame(token: u64) -> Option<Rect> {
    STAGES.with_borrow(|m| {
        let stage = m.get(&token)?;
        matches!(stage.content, Content::Display { .. }).then_some(stage.frame)
    })
}

pub(crate) fn ready(token: u64, w: &Window) -> bool {
    let Some((level, key, screen)) = STAGES.with_borrow(|m| {
        let s = m.get(&token)?;
        let level = match &s.content {
            Content::Display { .. } => DESKTOP_LEVEL,
            Content::Loupe(..) => 29,
            Content::Thumbnail { .. } => 101,
            Content::Input(field) => field.parent.as_ref().map_or(DESKTOP_LEVEL, Panel::level) + 1,
        };
        Some((level, s.key, matches!(s.content, Content::Display { .. })))
    }) else {
        return false;
    };
    let Some(panel) = Panel::attach(w, level - 3) else {
        return false;
    };
    panel.capture(key, screen);
    if !STAGES.with_borrow_mut(|m| {
        let Some(s) = m.get_mut(&token) else {
            return false;
        };
        s.window = Some(panel);
        true
    }) {
        return false;
    }
    overlay::defer_stage(Action::Opened(token));
    true
}

pub(super) fn displayed(token: u64, image: &std::sync::Arc<gpui::RenderImage>) {
    STAGES.with_borrow_mut(|m| {
        if let Some(stage) = m.get_mut(&token) {
            stage.base = std::sync::Arc::downgrade(image);
        }
    });
    if let Some(desktop) = screens::inspecting(token) {
        overlay::defer_stage(Action::Inspect(desktop));
    }
}

fn present(token: u64, focus: bool) {
    if let Some((panel, frame, pass, key, hidden)) = STAGES.with_borrow(|m| {
        let s = m.get(&token)?;
        Some((
            s.window.clone()?,
            s.frame,
            s.pass_through(),
            s.key,
            s.hidden,
        ))
    }) {
        panel.precise(frame);
        panel.show(!hidden, 1., pass, key && focus);
    }
}

fn refresh(token: u64) -> bool {
    STAGES.with_borrow_mut(|m| {
        let Some(s) = m.get_mut(&token) else {
            return false;
        };
        if s.launched {
            overlay::refresh(token);
        } else {
            s.launched = overlay::stage(token, s.frame.width as f32, s.frame.height as f32);
        }
        s.launched
    })
}

#[cfg(all(feature = "editor-probe", windows))]
pub(in crate::capture) async fn exercise_strip_order(
    cx: &gpui::AsyncApp,
    bar: &Panel,
    frame: Rect,
) {
    use crate::capture::host::interaction::until;
    use windows_sys::Win32::{
        Foundation::{POINT, RECT},
        UI::WindowsAndMessaging::*,
    };
    let token = Stage::new(
        frame,
        Content::Display {
            scale: bar.scale(),
            selection: Selection::default(),
            marks: None,
        },
        true,
    )
    .reserve();
    crate::raster::put(
        token,
        0,
        crate::capture::freeze::texture(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([50, 50, 50, 255]),
        )),
    );
    assert!(refresh(token));
    let screen = || STAGES.with_borrow(|m| m.get(&token)?.window.clone());
    until(cx, "visible capture display", || {
        screen().is_some_and(|p| {
            // SAFETY: the stage retains its own live HWND.
            unsafe { IsWindowVisible(p.borrowed()) != 0 }
        })
    })
    .await;
    let display = screen().unwrap();
    display.show(true, 1., false, true);
    // SAFETY: inspect only the two synthetic windows, without sending clicks.
    let hit = || unsafe {
        let mut r = RECT::default();
        assert_ne!(GetWindowRect(bar.borrowed(), &mut r), 0);
        WindowFromPoint(POINT {
            x: r.left + 22,
            y: (r.top + r.bottom) / 2,
        })
    };
    until(cx, "toolbar above active capture display", || {
        hit() == bar.borrowed()
    })
    .await;
    finish(token, None);
}

/// Exercise the production popup and AppKit placement with synthetic pixels.
#[cfg(all(feature = "editor-probe", target_os = "macos"))]
pub(in crate::capture) async fn exercise_display_bounds(cx: &gpui::AsyncApp) {
    use gpui::{DisplayId, px, size};
    let displays = crate::platform::freeze::screens();
    assert!(!displays.is_empty());
    // As in a real capture, all displays open together. Making every window
    // key separately can mask a stale viewport on a non-key portrait screen.
    for active in 0..displays.len() {
        let mut panels = Vec::new();
        for (index, &(id, display)) in displays.iter().enumerate() {
            let [x, y, width, height] = display.frame;
            let frame = Rect::new(x, y, width, height);
            let token = Stage::new(
                frame,
                Content::Display {
                    scale: display.scale,
                    selection: Selection::default(),
                    marks: None,
                },
                index == active,
            )
            .reserve();
            crate::raster::put(
                token,
                0,
                crate::capture::freeze::texture(image::RgbaImage::new(2, 2)),
            );
            assert!(refresh(token));
            panels.push((token, id, frame, display.scale));
        }
        let panel = |token| STAGES.with_borrow(|m| m.get(&token)?.window.clone());
        crate::capture::host::interaction::until(cx, "frozen displays", || {
            panels
                .iter()
                .all(|&(token, ..)| panel(token).and_then(|p| p.screen_id()).is_some())
        })
        .await;
        for (token, id, frame, scale) in panels {
            let actual = panel(token).unwrap().frame();
            let geometry = cx.update(|cx| {
                overlay::probe_window(token)
                    .unwrap()
                    .update(cx, |_, w, cx| {
                        (
                            w.display(cx).unwrap().id(),
                            w.viewport_size(),
                            w.scale_factor(),
                        )
                    })
                    .unwrap()
            });
            finish(token, None);
            assert_eq!(actual, frame, "frozen window must cover the entire display");
            assert_eq!(
                geometry,
                (
                    DisplayId::new(id.into()),
                    size(px(frame.width as f32), px(frame.height as f32)),
                    scale as f32
                ),
                "GPUI must draw at the target display's size and scale"
            );
        }
    }
}

fn finish(token: u64, event: Option<Event>) {
    let Some(stage) = STAGES.with_borrow_mut(|m| m.remove(&token)) else {
        return;
    };
    if !matches!(event, Some(Event::Finish))
        && let Content::Input(field) = &stage.content
    {
        field.abort();
    }
    window::removed(token);
    if let Some(window) = stage.window {
        if let Content::Input(field) = &stage.content
            && let Some(parent) = &field.parent
        {
            parent.detach(&window);
        }
        window.show(false, 1., false, false);
    }
    overlay::close(token);
    if let Content::Input(field) = &stage.content
        && event.is_some()
    {
        field.notify();
    }
    if let Content::Thumbnail { photo, .. } = stage.content
        && matches!(event, Some(Event::Edit))
    {
        window::clicked(photo);
    }
    if matches!(event, Some(Event::Closed)) {
        screens::lost(token);
    }
}
pub(crate) fn closed(token: u64) {
    finish(token, Some(Event::Closed));
}
fn select(token: u64, next: Selection) -> bool {
    let changed = STAGES.with_borrow_mut(|m| {
        let Some(Stage {
            content: Content::Display { selection, .. },
            retiring: false,
            ..
        }) = m.get_mut(&token)
        else {
            return false;
        };
        *selection = next;
        true
    });
    changed && refresh(token)
}

fn tile(token: u64, layer: Option<(Rect, &std::sync::Arc<gpui::RenderImage>)>) {
    STAGES.with_borrow_mut(|m| {
        if let Some(Stage {
            content: Content::Display { marks, .. },
            ..
        }) = m.get_mut(&token)
        {
            *marks = layer.map(|(frame, image)| (frame, std::sync::Arc::downgrade(image)));
        }
    });
}

fn hide_surface(token: u64, hidden: bool, focus: bool) {
    STAGES.with_borrow_mut(|m| {
        if let Some(s) = m.get_mut(&token) {
            s.hidden = hidden;
            s.key = focus;
        }
    });
    present(token, !hidden);
}
fn retire(token: u64, pinned: Rect, motion: bool) {
    if !(motion && pinned.width > 0. && pinned.height > 0.) {
        finish(token, None);
        return;
    }
    let fade = STAGES.with_borrow_mut(|m| {
        let Some(s) = m.get_mut(&token) else {
            return false;
        };
        let Content::Display {
            selection, marks, ..
        } = &mut s.content
        else {
            return false;
        };
        if s.hidden || s.window.is_none() {
            return false;
        }
        *selection = Selection {
            target: pinned,
            ..Default::default()
        };
        *marks = None;
        s.retiring = true;
        true
    });
    if fade {
        refresh(token);
        present(token, false);
        overlay::defer_stage(Action::Fade(token));
    } else {
        finish(token, None);
    }
}

fn flight(display: Rect, source: Rect, target: Rect) -> Option<(Rect, Rect)> {
    if source.width <= 0. || source.height <= 0. || target.width <= 0. || target.height <= 0. {
        return None;
    }
    let x = source.x.min(target.x);
    let y = source.y.min(target.y);
    let frame = Rect::new(
        x,
        y,
        source.right().max(target.right()) - x,
        source.top().max(target.top()) - y,
    )
    .intersection(display)?;
    let scale = (source.width / target.width).min(source.height / target.height);
    let (width, height) = (target.width * scale, target.height * scale);
    let origin = Rect::new(
        source.x + (source.width - width) * 0.5,
        source.y + (source.height - height) * 0.5,
        width,
        height,
    );
    Some((frame, origin))
}

pub(crate) struct Thumbnail {
    pub display: Rect,
    pub visible: Rect,
    pub source: Rect,
    pub pixels: Point,
    pub seconds: f64,
    pub motion: bool,
}
impl Stage {
    fn thumbnail(
        input: Thumbnail,
        photo: Rc<andthen_application::capture::delivery::window::Window>,
    ) -> Self {
        let target = andthen_thumbnail_frame(input.pixels, input.visible);
        let (frame, origin) = if input.motion
            && let Some((stage, source)) = flight(input.display, input.source, target)
        {
            (stage, Some(source))
        } else {
            (target, None)
        };
        Stage::new(
            frame,
            Content::Thumbnail {
                photo,
                target,
                origin,
                lifetime: Duration::try_from_secs_f64(input.seconds)
                    .unwrap_or(Duration::from_secs(5)),
                motion: input.motion,
            },
            false,
        )
    }
}

pub(crate) enum Action {
    Feedback(String),
    #[cfg(windows)]
    DisplaysChanged,
    ResumeText(u64),
    Inspect(u64),
    Retake(u64, andthen_application::capture::scene::Retake),
    CopyScreen(u64, Point, andthen_application::input::output::CopyIntent),
    Watch(u64),
    Opened(u64),
    Decode(u64),
    Request(u64, Event),
    Fit(u64),
    Fade(u64),
}
pub(crate) fn command(token: u64, op: &str) {
    let event = match op {
        "edit" => Event::Edit,
        "finish" => Event::Finish,
        "cancel" => Event::Closed,
        _ => return,
    };
    overlay::defer_stage(Action::Request(token, event));
}

fn fade(token: u64, cx: &mut App) {
    let Some((panel, retiring)) = STAGES.with_borrow(|m| {
        let s = m.get(&token)?;
        Some((s.window.clone()?, s.retiring))
    }) else {
        return;
    };
    cx.spawn(async move |cx| {
        let start = std::time::Instant::now();
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            if !STAGES.with_borrow(|m| m.contains_key(&token)) {
                return;
            }
            let progress =
                (start.elapsed().as_secs_f64() / if retiring { 0.14 } else { 0.16 }).min(1.);
            if progress >= 1. {
                break;
            }
            panel.show(true, (1. - progress).powi(2), retiring, false);
        }
        finish(token, Some(Event::Closed));
    })
    .detach();
}
impl Action {
    pub(crate) fn apply(self, cx: &mut App) {
        match self {
            #[cfg(windows)]
            Self::DisplaysChanged => crate::platform::freeze::layout_changed(),
            Self::ResumeText(id) => label::resume(id),
            Self::Retake(id, job) => screens::retake(id, job, cx),
            Self::CopyScreen(id, point, intent) => screens::copy_screen(id, point, intent, cx),
            Self::Inspect(id) => picker::track(id, crate::platform::pin_panel::mouse(), false),
            Self::Feedback(text) => crate::feedback::show(text, cx),
            Self::Watch(id) => screens::watch(id, cx),
            Self::Decode(token) => window::decode(token, cx),
            Self::Request(token, event) => {
                let input = STAGES.with_borrow(|m| {
                    m.get(&token)
                        .is_some_and(|s| matches!(s.content, Content::Input(_)))
                });
                if input {
                    label::request(token, matches!(event, Event::Finish));
                } else {
                    finish(token, Some(event));
                }
            }
            Self::Fade(token) => fade(token, cx),
            Self::Fit(token) => present(token, false),
            Self::Opened(token) => {
                let Some((photo, child)) = STAGES.with_borrow(|m| {
                    let s = m.get(&token)?;
                    let photo = match &s.content {
                        Content::Thumbnail {
                            origin,
                            lifetime,
                            motion,
                            ..
                        } => Some((origin.is_some(), *lifetime, *motion)),
                        _ => None,
                    };
                    let child = match &s.content {
                        Content::Input(field) => field.parent.clone().zip(s.window.clone()),
                        _ => None,
                    };
                    Some((photo, child))
                }) else {
                    return;
                };
                if let Some((parent, window)) = child {
                    parent.mount(&window);
                }
                present(token, true);
                screens::resume_draft(token);
                if let Some((animated, lifetime, motion)) = photo {
                    cx.spawn(async move |cx| {
                        if animated {
                            cx.background_executor()
                                .timer(Duration::from_millis(340))
                                .await;
                            if !STAGES.with_borrow_mut(|m| {
                                let Some(Stage {
                                    content: Content::Thumbnail { target, origin, .. },
                                    frame,
                                    ..
                                }) = m.get_mut(&token)
                                else {
                                    return false;
                                };
                                *origin = None;
                                *frame = *target;
                                true
                            }) {
                                return;
                            }
                            refresh(token);
                            present(token, false);
                        }
                        cx.background_executor().timer(lifetime).await;
                        if motion {
                            overlay::defer_stage(Action::Fade(token));
                        } else {
                            finish(token, Some(Event::Closed));
                        }
                    })
                    .detach();
                }
            }
        }
    }
}
