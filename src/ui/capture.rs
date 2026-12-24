mod animation;
mod image;
mod selection;
mod session;
mod shortcuts;
mod toolbar;

use crate::{hotkeys::Hotkeys, platform::TrayMenu};
use gpui::{prelude::*, *};
use session::{CaptureSession, Event};
#[cfg(windows)]
use std::sync::{Arc, LazyLock};

#[cfg(windows)]
static CAMERA: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../assets/icons/camera.svg").to_vec(),
    ))
});

pub fn init(cx: &mut App, tray: &mut TrayMenu) {
    shortcuts::init(cx);
    tray.register("shortcuts.capture", CaptureSession::start);
    Hotkeys::register(cx, "capture", "shortcuts.capture", CaptureSession::start);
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

    fn position(&self, p: Point<Pixels>, window: &Window, cx: &App) -> Point<Pixels> {
        cx.global::<CaptureSession>().context.screens[self.index]
            .desktop_point(p, window.viewport_size())
    }
}

impl Render for Viewport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let session = cx.global::<CaptureSession>();
        let context = &session.context;
        let screen = &context.screens[self.index];
        let frame = screen.frame.clone();
        let live = session.is_live();
        let refreezing = session.refreezing();
        let selected = session.selected();
        let cursor = session.cursor();
        #[cfg(target_os = "macos")]
        crate::platform::capture::live_cursor(window, live, live && session.preview().is_some());
        #[cfg(windows)]
        let (rect, camera) = session.screen_preview(self.index);
        #[cfg(target_os = "macos")]
        let rect = session.preview().filter(|r| r.intersects(&screen.bounds));
        #[cfg(windows)]
        self.show_camera(camera.is_some());
        let preview = rect.map(|r| {
            Bounds::from_corners(
                screen.local(r.origin, size),
                screen.local(r.bottom_right(), size),
            )
        });
        let preview = self.motion.frame(
            preview,
            session.window_preview() && !cx.reduce_motion(),
            window,
        );
        let label = rect
            .filter(|r| !live && context.label_screen(*r) == Some(screen.id))
            .map(|r| {
                let (w, h) = image::dimensions(r, context.density(r));
                format!("{w} × {h}")
            });
        let down =
            |view: &mut Self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>| {
                let pos = view.position(e.position, window, cx);
                let event = if e.button == MouseButton::Right {
                    Event::Back(pos)
                } else {
                    Event::Down(pos, e.click_count)
                };
                CaptureSession::dispatch(event, cx);
            };
        let up =
            |view: &mut Self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>| {
                CaptureSession::dispatch(Event::Up(view.position(e.position, window, cx)), cx);
            };
        let index = self.index;
        let mut canvas = div()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(cursor)
            .capture_key_up(cx.listener(|_, e: &KeyUpEvent, _, cx| {
                if let Some(action) = shortcuts::released(&e.keystroke, cx) {
                    CaptureSession::dispatch(Event::Release(action), cx);
                }
            }))
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, cx| {
                if let Some(key) = shortcuts::pressed(&e.keystroke, cx) {
                    cx.stop_propagation();
                    let event = if e.is_held {
                        Event::Repeat(key)
                    } else {
                        Event::Action(key)
                    };
                    CaptureSession::dispatch(event, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(down))
            .on_mouse_down(MouseButton::Left, cx.listener(down))
            .on_mouse_up(MouseButton::Left, cx.listener(up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(up))
            // A captured drag can leave the originating window's hitbox.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                            if phase != DispatchPhase::Capture {
                                return;
                            }
                            let screen = &cx.global::<CaptureSession>().context.screens[index];
                            let pos = screen.desktop_point(e.position, window.viewport_size());
                            CaptureSession::dispatch(Event::Move(pos), cx);
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        // Keep the desktop visible until every new frame is ready.
        if refreezing {
            return canvas.bg(rgba(0x00000001));
        }
        if live {
            let blue = rgb(0x5f9fff);
            return canvas.bg(rgba(0x00000001)).when_some(preview, |d, r| {
                let d = d.child(
                    div()
                        .absolute()
                        .left(r.left())
                        .top(r.top())
                        .w(r.size.width)
                        .h(r.size.height)
                        .rounded(px(11.))
                        .bg(blue.opacity(0.18))
                        .border_2()
                        .border_color(blue),
                );
                #[cfg(windows)]
                let d = d.when_some(camera, |d, pos| {
                    let pointer = screen.local(pos, size);
                    d.child(
                        img(CAMERA.clone())
                            .absolute()
                            .left(pointer.x - px(24.))
                            .top(pointer.y - px(25.))
                            .size(px(48.)),
                    )
                });
                d
            });
        }
        canvas = canvas.child(
            img(frame)
                .absolute()
                .size_full()
                .object_fit(ObjectFit::Fill),
        );
        // Paint adjacent edges together so separate layout passes cannot leave a pixel gap.
        canvas = canvas.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let shade = black().opacity(0.38);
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
                    window.paint_quad(outline(r, white(), BorderStyle::Solid));
                },
            )
            .absolute()
            .size_full(),
        );
        if let Some(r) = preview {
            let toolbar = selected
                .filter(|s| s.toolbar_screen(context) == Some(screen.id))
                .map(|_| toolbar::bounds(r, size));
            canvas = canvas.child(selection::controls(
                r,
                label,
                size,
                selected.is_none(),
                toolbar,
            ));
            if let Some(frame) = toolbar {
                canvas = canvas.child(toolbar::render(frame, cx));
            }
        }
        canvas
    }
}
