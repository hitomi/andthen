mod scroll;
mod video;
use super::{
    Callbacks, Output, image,
    screen::{self, Screen},
    selection::{self, Drag},
    toolbar::placement,
};
use crate::{
    platform::floating as native,
    ui::{
        components::{floating_window::FloatingWindow, toolbar},
        editor::{self, Editor},
        theme::overlay,
        warn,
    },
};
use gpui::{prelude::*, *};
use gpui_component::{Disableable, Selectable, button::ButtonVariants};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use scroll::{Progress, Scroll};
use std::time::Instant;

type Rect = Bounds<Pixels>;

const TOOL_COUNT: usize = 7;

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Top,
    Bottom,
    Left,
    Right,
    Toolbar,
}

struct Viewfinder {
    rect: Rect,
    fullscreen: bool,
    locked: bool,
    screens: Vec<Screen<()>>,
    original: Option<Entity<Editor>>,
    callbacks: Callbacks,
    mode: Mode,
}

enum Mode {
    Idle,
    Scrolling(Scroll),
    Starting { _task: Task<()> },
    Recording(crate::recording::Recording, Instant),
    Stopping(u64),
}

// Only panel-local data affects drawing. Moving a native window doesn't change it.
#[derive(Clone, Copy, PartialEq)]
enum Content {
    Hidden,
    Strip { ring: Rect, locked: bool },
    Toolbar { fullscreen: bool, locked: bool },
    Scrolling(Progress),
    Starting,
    Recording(Instant),
    Stopping(u64),
}

struct Panel {
    content: Content,
    finder: Entity<Viewfinder>,
    part: Part,
    window: FloatingWindow,
    drag: Option<Drag>,
}

// Four narrow panels leave the desktop inside the frame completely interactive.
pub(super) fn open(
    rect: Rect,
    original: Option<Entity<Editor>>,
    callbacks: Callbacks,
    cx: &mut App,
) {
    let screens = Screen::displays(cx);
    if screens.is_empty() {
        cx.spawn(async move |cx| recover(original, cx).await)
            .detach();
        return;
    }
    let finder = cx.new(|_| Viewfinder {
        rect,
        fullscreen: false,
        locked: false,
        screens,
        original: original.clone(),
        callbacks,
        mode: Mode::Idle,
    });
    let target = finder.clone();
    let watch = native::observe_displays(cx, move |cx| target.update(cx, Viewfinder::reposition));
    cx.spawn(async move |cx| {
        let _watch = watch;
        use Part::*;
        let (close, closed) = async_channel::bounded::<()>(1);
        let mut panels = Vec::new();
        for part in [Top, Bottom, Left, Right, Toolbar] {
            let finder = finder.clone();
            let on_close = close.clone();
            let panel = FloatingWindow::open(
                false,
                move |window, cx: &mut Context<Panel>| {
                    native::configure_viewfinder(window, part == Toolbar, cx);
                    cx.on_release(move |_, _| {
                        on_close.close();
                    })
                    .detach();
                    cx.observe_in(&finder, window, |this, _, window, cx| {
                        this.place(window, cx);
                    })
                    .detach();
                    let mut panel = Panel {
                        content: Content::Hidden,
                        finder,
                        part,
                        window: FloatingWindow::default(),
                        drag: None,
                    };
                    panel.place(window, cx);
                    panel
                },
                cx,
            )
            .await;
            match panel {
                Ok(handle) => panels.push(handle),
                Err(error) => {
                    eprintln!("Could not open viewfinder: {error}");
                    recover(original, cx).await;
                    close.close();
                    break;
                }
            }
        }
        let _ = closed.recv().await;
        finder.update(cx, |finder, cx| finder.stop(None, cx));
        for handle in panels {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    })
    .detach();
}

async fn recover(original: Option<Entity<Editor>>, cx: &mut AsyncApp) {
    cx.update(|cx| warn(&t!("capture.viewfinder_failed"), cx));
    if let Some(editor) = original
        && editor::open_existing(editor, cx).await.is_err()
    {
        cx.update(|cx| warn(&t!("editor.open_failed"), cx));
    }
}

impl Viewfinder {
    fn screen(&self) -> &Screen<()> {
        screen::best(&self.screens, self.rect).unwrap_or(&self.screens[0])
    }

    fn region(&self) -> Rect {
        if self.fullscreen {
            self.screen().bounds
        } else {
            self.rect
        }
    }

    fn reposition(&mut self, cx: &mut Context<Self>) {
        let screens = Screen::displays(cx);
        if screens.is_empty() || self.screens == screens {
            return;
        }
        let old = self.screen();
        let target = screens
            .iter()
            .find(|s| s.id == old.id)
            .or_else(|| screen::best(&screens, self.rect))
            .unwrap_or(&screens[0]);
        let delta = target.bounds.origin - old.bounds.origin;
        if let Mode::Scrolling(scroll) = &self.mode {
            let area = self.region();
            if self
                .screens
                .iter()
                .any(|s| s.bounds.intersects(&area) && !screens.contains(s))
            {
                scroll.display_changed(cx);
            }
        } else if target != old {
            self.stop(
                Some(t!("capture.recording_display_changed").into_owned()),
                cx,
            );
        }
        let mut region = self.rect;
        region.origin += delta;
        // Preserve a spanning region when its displays have moved together.
        let still_visible = self
            .screens
            .iter()
            .filter(|s| s.bounds.intersects(&self.rect))
            .all(|s| {
                let mut tile = s.bounds.intersect(&self.rect);
                tile.origin += delta;
                screens
                    .iter()
                    .any(|next| next.bounds.intersect(&tile) == tile)
            });
        if !still_visible {
            region.size = region.size.min(&target.bounds.size);
            region = selection::moved(region, Point::default(), target.bounds);
        }
        self.rect = region;
        self.screens = screens;
        cx.notify();
    }

    fn stop(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        match &self.mode {
            Mode::Starting { .. } | Mode::Scrolling(_) => {
                if let Some(reason) = reason {
                    warn(&reason, cx);
                }
                self.idle(cx);
            }
            Mode::Recording(recording, start) => {
                recording.stop(reason);
                self.mode = Mode::Stopping(start.elapsed().as_secs());
                cx.notify();
            }
            _ => {}
        }
    }

    fn idle(&mut self, cx: &mut Context<Self>) {
        self.mode = Mode::Idle;
        cx.notify();
    }

    fn photo(&self, cx: &mut App) {
        let area = image::Area::new(&self.screens, self.region());
        let photo = cx.spawn(async move |cx| {
            let frames = area.capture(cx).await?;
            cx.background_spawn(async move { area.compose(frames) })
                .await
        });
        (self.callbacks.image)((Output::Confirm, photo), cx);
    }

    fn toggle_display(&mut self, cx: &mut Context<Self>) {
        self.fullscreen = !self.fullscreen;
        cx.notify();
    }

    // Keep handles reachable when the selection touches a display edge.
    fn layout(&self, part: Part) -> (Option<Rect>, Content) {
        let screen = self.screen();
        let locked = self.locked;
        let fullscreen = self.fullscreen;
        if part == Part::Toolbar {
            let extent = toolbar::compact_size(TOOL_COUNT);
            let (origin, _) = placement(
                screen.local_rect(self.region()),
                screen.viewport(),
                extent,
                extent.height,
            );
            let frame = screen.desktop_rect(Rect::new(origin, extent));
            let content = match &self.mode {
                Mode::Scrolling(scroll) => Content::Scrolling(scroll.progress),
                Mode::Starting { .. } => Content::Starting,
                Mode::Recording(_, start) => Content::Recording(*start),
                Mode::Stopping(seconds) => Content::Stopping(*seconds),
                Mode::Idle => Content::Toolbar { fullscreen, locked },
            };
            return (Some(frame), content);
        }
        if fullscreen {
            return (None, Content::Hidden);
        }
        let locked = locked || !matches!(self.mode, Mode::Idle);
        let width = selection::HANDLE * screen.ui_scale;
        let mut outer = self.rect.dilate(width);
        if self.rect.intersect(&screen.bounds) == self.rect {
            outer = outer.intersect(&screen.bounds);
        }
        let horizontal = size(outer.size.width, width);
        let vertical = size(width, (outer.size.height - width * 2.).max(px(1.)));
        let frame = match part {
            Part::Top => Rect::new(outer.origin, horizontal),
            Part::Bottom => Rect::new(point(outer.left(), outer.bottom() - width), horizontal),
            Part::Left => Rect::new(point(outer.left(), outer.top() + width), vertical),
            Part::Right => Rect::new(point(outer.right() - width, outer.top() + width), vertical),
            Part::Toolbar => unreachable!(),
        };
        let mut ring = outer.inset(width / 2.);
        ring.origin -= frame.origin;
        (Some(frame), Content::Strip { ring, locked })
    }
}

impl Panel {
    fn place(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (frame, content) = self.finder.read(cx).layout(self.part);
        self.window.place(frame, window, cx);
        if self.content == content {
            return;
        }
        let passive = |c| matches!(c, Content::Strip { locked: true, .. });
        if passive(self.content) != passive(content) {
            self.drag = None;
            native::set_passive(window, passive(content));
        }
        self.content = content;
        if let Content::Recording(start) = content {
            self.tick(start, cx);
        }
        cx.notify();
    }

    fn toolbar(&self, cx: &App) -> Div {
        let bar = toolbar::panel(toolbar::compact_size(TOOL_COUNT), cx)
            .flex_row()
            .items_center()
            .justify_between();
        if let Content::Scrolling(progress) = self.content {
            return self.scroll_controls(bar, progress, cx);
        }
        let camera = self.finder.clone();
        let bar = bar.child(
            toolbar::button("close", t!("window.close").into_owned())
                .ghost()
                .icon(IconName::X)
                .on_click(|_, window, _| window.remove_window()),
        );
        let bar = match self.content {
            Content::Toolbar { fullscreen, locked } => self.controls(bar, fullscreen, locked, cx),
            _ => self.recording_controls(bar),
        };
        bar.child(
            toolbar::button("photo", t!("capture.photo").into_owned())
                .primary()
                .rounded_full()
                .icon(IconName::Camera)
                .on_click(move |_, _, cx| camera.update(cx, |finder, cx| finder.photo(cx))),
        )
    }

    fn controls(&self, bar: Div, fullscreen: bool, locked: bool, cx: &App) -> Div {
        let (icon, title) = if fullscreen {
            (IconName::Minimize, t!("capture.restore_region"))
        } else {
            (IconName::Maximize, t!("capture.full_display"))
        };
        let (lock_icon, lock_title) = if locked {
            (IconName::Lock, t!("capture.unlock_position"))
        } else {
            (IconName::LockOpen, t!("capture.lock_position"))
        };
        let original = self.finder.read(cx).original.clone();
        let lock = self.finder.clone();
        let finder = self.finder.clone();
        let scroll = self.finder.clone();
        let video = self.finder.clone();
        bar.child(
            toolbar::button("edit-original", t!("capture.edit_original").into_owned())
                .ghost()
                .icon(IconName::Pencil)
                .disabled(original.is_none())
                .on_click(move |_, window, cx| {
                    let Some(editor) = original.clone() else {
                        return;
                    };
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| {
                        if editor::open_existing(editor, cx).await.is_ok() {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        } else {
                            cx.update(|cx| warn(&t!("editor.open_failed"), cx));
                        }
                    })
                    .detach();
                }),
        )
        .child(
            toolbar::button("lock-position", lock_title.into_owned())
                .ghost()
                .icon(lock_icon)
                .selected(locked)
                .on_click(move |_, _, cx| {
                    lock.update(cx, |finder, cx| {
                        finder.locked = !finder.locked;
                        cx.notify();
                    })
                }),
        )
        .child(
            toolbar::button("fullscreen", title.into_owned())
                .ghost()
                .icon(icon)
                .on_click(move |_, _, cx| finder.update(cx, Viewfinder::toggle_display)),
        )
        .child(
            toolbar::button("scroll", t!("capture.scroll").into_owned())
                .ghost()
                .icon(IconName::UnfoldVertical)
                .on_click(move |_, _, cx| scroll.update(cx, Viewfinder::start_scroll)),
        )
        .child(
            toolbar::button("record", t!("capture.record").into_owned())
                .ghost()
                .icon(IconName::Video)
                .on_click(move |_, _, cx| video.update(cx, Viewfinder::record)),
        )
    }

    fn drag_area(area: Div, edge: Option<ResizeEdge>, cx: &Context<Self>) -> Div {
        let area = area.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let rect = this.finder.read(cx).rect;
                let p = native::pointer();
                let drag = match edge {
                    Some(edge) => Drag::Resize(rect, p, edge),
                    None => Drag::Move(rect, p),
                };
                this.drag = Some(drag);
                #[cfg(target_os = "macos")]
                native::frame_cursor(drag.cursor(true));
                cx.notify();
            }),
        );
        #[cfg(target_os = "macos")]
        let area = area.on_mouse_move(move |event, _, cx| {
            if !event.dragging() {
                let style = edge.map_or(CursorStyle::OpenHand, selection::resize_cursor);
                native::frame_cursor(style);
                cx.stop_propagation();
            }
        });
        area
    }

    fn release(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(_drag) = self.drag.take() {
            #[cfg(target_os = "macos")]
            native::frame_cursor(_drag.cursor(false));
            cx.notify();
        }
    }

    fn drag(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        if !e.dragging() {
            self.drag = None;
            cx.notify();
            return;
        }
        #[cfg(target_os = "macos")]
        native::frame_cursor(drag.cursor(true));
        let finder = self.finder.read(cx);
        let Some(rect) = drag.update(native::pointer(), &finder.screens) else {
            return;
        };
        if rect != finder.rect && screen::best(&finder.screens, rect).is_some() {
            self.finder.update(cx, |finder, cx| {
                finder.rect = rect;
                cx.notify();
            });
        }
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (ring, locked) = match self.content {
            Content::Hidden => return div(),
            Content::Strip { ring, locked } => (ring, locked),
            _ => return self.toolbar(cx),
        };
        // A side can live on a different DPI display than the toolbar.
        let scale = if cfg!(windows) {
            window.scale_factor()
        } else {
            1.
        };
        let local = Rect::new(ring.origin / scale, ring.size / scale);
        let strip = div().size_full().overflow_hidden().child(
            div()
                .absolute()
                .left(local.left())
                .top(local.top())
                .w(local.size.width)
                .h(local.size.height)
                .border_2()
                .border_color(rgb(overlay::SELECTION)),
        );
        if locked {
            return strip;
        }
        let drag = cx.listener(Self::drag);
        let cursor = self.drag.map(|d| d.cursor(true));
        let mut strip = Self::drag_area(strip, None, cx)
            .bg(overlay::CAPTURE_SURFACE)
            .cursor(CursorStyle::OpenHand)
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    if let Some(cursor) = cursor {
                        window.set_window_cursor_style(cursor);
                    }
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            drag(e, window, cx);
                        }
                    });
                },
            ))
            .child(selection::controls(
                local,
                None,
                window.viewport_size(),
                false,
                None,
                cx,
            ));
        for (edge, grip) in selection::resize_handles(local) {
            strip = strip.child(Self::drag_area(grip, Some(edge), cx));
        }
        strip
    }
}
