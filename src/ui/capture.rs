mod animation;
mod image;
mod screen;
mod selection;
mod session;
mod shortcuts;
mod toolbar;
mod viewfinder;

use crate::{
    hotkeys::Hotkeys,
    platform::{TrayMenu, capture},
    recording::{Recording, Region},
    ui::{actions::FollowUp, editor, theme::overlay},
};
use futures_util::future::LocalBoxFuture;
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;
use screen::Screen;
use session::{CaptureSession, Event};
use std::sync::Arc;
#[cfg(windows)]
use std::sync::LazyLock;

#[cfg(windows)]
static CAMERA: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../assets/icons/camera.svg").to_vec(),
    ))
});

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Output {
    Confirm,
    SaveAs,
    Pin(Option<(uuid::Uuid, Bounds<Pixels>)>),
    FollowUp(FollowUp),
}

pub(super) type Submission = (Output, Task<Option<::image::RgbaImage>>);

#[derive(Clone, Copy)]
pub(super) struct Callbacks {
    pub image: fn(Submission, &mut App),
    pub video: fn(u64, Region, &mut App) -> LocalBoxFuture<'static, anyhow::Result<Recording>>,
}

pub(super) fn init(cx: &mut App, tray: &mut TrayMenu, callbacks: Callbacks) {
    let start = move |cx: &mut App| CaptureSession::start(cx, callbacks);
    tray.register("shortcuts.capture", start);
    Hotkeys::register(cx, "capture", start);
}

async fn freeze(
    ids: &[DisplayId],
    windows: &[WindowHandle<gpui_component::Root>],
    cx: &mut AsyncApp,
) -> Option<Vec<Screen>> {
    let regions = ids
        .iter()
        .map(|&id| (id, capture::desktop(id)))
        .collect::<Vec<_>>();
    let mut excluded = Vec::new();
    for handle in windows {
        // A panel that has never been shown may not have a native window number.
        excluded.extend(
            handle
                .update(cx, |_, window, _| capture::overlay(window))
                .ok()?,
        );
    }
    let frames = capture::freeze(&regions, &excluded, cx).await?;
    // Only frozen GPUI images need opaque BGRA. Photos set alpha when converting to RGBA.
    #[cfg(windows)]
    let frames = cx
        .background_spawn(async move {
            let mut frames = frames;
            frames.iter_mut().for_each(image_processing::opaque_bgra);
            frames
        })
        .await;
    let displays = cx.update(|cx| cx.displays());
    regions
        .into_iter()
        .zip(frames)
        .map(|((id, bounds), frame)| {
            let display = displays.iter().find(|d| d.id() == id)?;
            let density = frame.width() as f32 / f32::from(bounds.size.width);
            let frame = Arc::new(RenderImage::new([::image::Frame::new(frame)]));
            Some(Screen::new(display.as_ref(), bounds, density, frame))
        })
        .collect()
}

struct Viewport {
    motion: animation::PreviewMotion,
    #[cfg(windows)]
    camera_visible: bool,
    index: usize,
    focus: FocusHandle,
}

impl Viewport {
    #[cfg(windows)]
    // Balance Win32 ShowCursor calls per overlay.
    fn show_camera(&mut self, visible: bool) {
        if self.camera_visible != visible {
            crate::platform::capture::show_cursor(!visible);
            self.camera_visible = visible;
        }
    }

    fn key_down(action: Option<&str>, event: &KeyDownEvent, _: &mut Window, cx: &mut App) {
        if !event.is_held
            && let Some(tool) = action.and_then(editor::capture_tool)
        {
            cx.stop_propagation();
            return CaptureSession::dispatch(Event::Tool(tool), cx);
        }
        if let Some(key) = shortcuts::pressed(&event.keystroke, cx) {
            cx.stop_propagation();
            let action = if event.is_held {
                Event::Repeat(key)
            } else {
                Event::Action(key)
            };
            CaptureSession::dispatch(action, cx);
        }
    }
}

fn desktop_point(frame: Bounds<Pixels>, p: Point<Pixels>, window: &Window) -> Point<Pixels> {
    let size = window.viewport_size();
    frame.origin
        + point(
            p.x * (frame.size.width / size.width),
            p.y * (frame.size.height / size.height),
        )
}

// Track in the capture phase, including over toolbar buttons and popovers.
fn track_pointer(frame: Bounds<Pixels>) -> impl IntoElement {
    // A drag can end outside this window or before the first dragging frame.
    gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    CaptureSession::move_pointer(desktop_point(frame, e.position, window), cx);
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                    CaptureSession::dispatch(
                        Event::Up(desktop_point(frame, e.position, window)),
                        cx,
                    );
                }
            });
        },
    )
    .absolute()
    .size_full()
}

impl Render for Viewport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let session = cx.global::<CaptureSession>();
        let context = &session.context;
        let screen = &context.screens[self.index];
        let live = session.is_live();
        let transparent_refresh = session.transparent_refresh();
        let selected = session.selected();
        #[cfg(target_os = "macos")]
        crate::platform::capture::live_cursor(window, live, live && session.preview().is_some());
        #[cfg(windows)]
        let (rect, camera) = session.screen_preview(self.index);
        #[cfg(target_os = "macos")]
        let rect = session.preview().filter(|r| r.intersects(&screen.bounds));
        #[cfg(windows)]
        self.show_camera(camera.is_some());
        let local = |r: Bounds<Pixels>| {
            Bounds::from_corners(
                screen.local(r.origin, size),
                screen.local(r.bottom_right(), size),
            )
        };
        let frame = screen.bounds;
        let down = move |e: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            let pos = desktop_point(frame, e.position, window);
            let event = if e.button == MouseButton::Right {
                Event::Back(pos)
            } else {
                Event::Down(pos, e.click_count)
            };
            CaptureSession::dispatch(event, cx);
        };
        let canvas = div()
            .map(super::track_input_copies)
            .size_full()
            .overflow_hidden()
            .child(track_pointer(frame))
            .when(!live && !transparent_refresh, |view| {
                view.child(
                    img(screen.frame.clone())
                        .absolute()
                        .size_full()
                        .object_fit(ObjectFit::Fill),
                )
            });
        let picking = session.picking();
        if !picking
            && let Some(selection) = selected
            && let Some(editor) = selection.active_editor()
        {
            let area = local(selection.rect);
            let surface = editor::surface(
                editor,
                area,
                size,
                &self.focus,
                |cx| {
                    let p = cx.global::<CaptureSession>().context.pointer.get();
                    CaptureSession::dispatch(Event::Back(p), cx)
                },
                Self::key_down,
                cx,
            );
            // Object gestures take precedence. Only an empty selection-tool drag moves the capture.
            let active = editor.clone();
            let surface =
                surface.on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
                    if area.contains(&e.position) && active.read(cx).can_move_selection() {
                        down(e, window, cx);
                    }
                });
            let editor = editor.clone();
            let canvas = canvas
                // Function keys still refresh while typing, printable keys belong to the draft.
                .capture_key_down(move |event, _, cx| {
                    if editor.read(cx).typing(event, cx) {
                        return;
                    }
                    if let Some(key @ shortcuts::Shortcut::Refresh) =
                        shortcuts::pressed(&event.keystroke, cx)
                    {
                        cx.stop_propagation();
                        if !event.is_held {
                            CaptureSession::dispatch(Event::Action(key), cx);
                        }
                    }
                })
                .child(div().absolute().size_full().bg(overlay::CAPTURE_SHADE))
                .child(surface);
            #[cfg(target_os = "macos")]
            let canvas = canvas.capture_any_mouse_down(|_, window, _| {
                crate::platform::capture::focus(window);
            });
            let mut canvas = canvas;
            if !session.busy() {
                canvas = canvas.child(selection::controls(area, None, size, false, None, cx));
                for (edge, grip) in selection::resize_handles(area) {
                    canvas = canvas.child(grip.on_mouse_down(
                        MouseButton::Left,
                        move |e: &MouseDownEvent, window, cx| {
                            let p = desktop_point(frame, e.position, window);
                            CaptureSession::dispatch(Event::Resize(p, edge), cx);
                        },
                    ));
                }
            }
            return canvas;
        }
        let mut canvas = canvas
            .track_focus(&self.focus)
            .cursor(session.cursor(self.index))
            .capture_key_up(|e, _, cx| {
                if crate::keymap::Keymap::keys("capture", "live-window", cx)
                    .iter()
                    .any(|k| k.key() == e.keystroke.key)
                {
                    CaptureSession::dispatch(Event::ReleaseLive, cx);
                }
            })
            .on_key_down(|event, window, cx| {
                let action = editor::shortcut(&event.keystroke, cx);
                let session = cx.global::<CaptureSession>();
                // History remains available after returning to the selection.
                if matches!(action, Some("undo" | "redo"))
                    && !session.picking()
                    && let Some(editor) = session.history_editor()
                    && editor.update(cx, |e, cx| e.key(action, event, window, cx))
                {
                    return;
                }
                Self::key_down(action, event, window, cx)
            })
            .on_mouse_down(MouseButton::Right, down)
            .on_mouse_down(MouseButton::Left, down);
        // Keep the desktop visible until every new frame is ready.
        if transparent_refresh {
            return canvas.bg(overlay::CAPTURE_SURFACE);
        }
        if picking {
            if let Some(selection) = selected
                && selection.rect.intersects(&screen.bounds)
                && let Some(editor) = &selection.editor
            {
                canvas = canvas.child(editor::preview(editor, local(selection.rect), cx));
            }
            return canvas;
        }
        let preview = self.motion.frame(
            rect.map(local),
            session.window_preview() && !cx.reduce_motion(),
            window,
        );
        if live {
            // Windows draws the camera cursor inside the current viewport.
            #[cfg(windows)]
            let canvas = canvas.when(camera.is_some(), |d| {
                d.on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
            });
            let highlight = rgb(overlay::LIVE_WINDOW);
            return canvas
                .bg(overlay::CAPTURE_SURFACE)
                .when_some(preview, |d, r| {
                    let d = d.child(
                        div()
                            .absolute()
                            .left(r.left())
                            .top(r.top())
                            .w(r.size.width)
                            .h(r.size.height)
                            .rounded(cx.theme().radius_tokens().xl)
                            .bg(highlight.opacity(overlay::LIVE_TINT))
                            .border_2()
                            .border_color(highlight),
                    );
                    #[cfg(windows)]
                    let d = d.when_some(camera, |d, pos| {
                        let pointer = screen.local(pos, size);
                        let side = px(48.);
                        d.child(
                            img(CAMERA.clone())
                                .absolute()
                                .left(pointer.x - side / 2.)
                                .top(pointer.y - side / 2. - px(1.))
                                .size(side),
                        )
                    });
                    d
                });
        }
        let label = rect
            .filter(|r| context.screen_for(*r).is_some_and(|s| s.id == screen.id))
            .map(|r| {
                let (w, h) = image::dimensions(r, image::density(&context.screens, r));
                format!("{w} × {h}")
            });
        // Clip the last edited frame while dragging. Recompose only on release.
        if let Some(r) = preview
            && let Some(old) = session.resizing().or(selected)
            && let Some(editor) = &old.editor
        {
            canvas = canvas.child(
                div()
                    .absolute()
                    .left(r.left())
                    .top(r.top())
                    .w(r.size.width)
                    .h(r.size.height)
                    .overflow_hidden()
                    .child(editor::preview(editor, local(old.rect), cx)),
            );
        }
        // Paint adjacent edges together so separate layout passes cannot leave a pixel gap.
        canvas = canvas.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let shade = overlay::CAPTURE_SHADE;
                    let Some(r) = preview else {
                        window.paint_quad(fill(bounds, shade));
                        return;
                    };
                    let visible = r.intersect(&bounds);
                    for (from, to) in [
                        (bounds.origin, point(bounds.right(), visible.top())),
                        (
                            point(bounds.left(), visible.bottom()),
                            bounds.bottom_right(),
                        ),
                        (point(bounds.left(), visible.top()), visible.bottom_left()),
                        (visible.top_right(), point(bounds.right(), visible.bottom())),
                    ] {
                        window.paint_quad(fill(Bounds::from_corners(from, to), shade));
                    }
                    window.paint_quad(outline(r, overlay::FOREGROUND, BorderStyle::Solid));
                },
            )
            .absolute()
            .size_full(),
        );
        if let Some(r) = preview {
            canvas = canvas.child(selection::controls(
                r,
                label,
                size,
                selected.is_none() || session.busy(),
                session.toolbar_bounds(screen, cx),
                cx,
            ));
        }
        canvas
    }
}
