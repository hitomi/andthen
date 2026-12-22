use super::*;
use crate::chrome;
use andthen_core::{
    Point as Position,
    graphics::selection::{
        Preview, andthen_preview_box as project, andthen_preview_hit as hit,
        andthen_preview_map as projection, andthen_preview_region as region,
    },
};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Interaction {
    pub(super) drag: Option<(Position, Position)>,
    hover: Option<usize>,
    highlight: Option<Transition>,
}

struct Transition {
    from: Rect,
    to: Rect,
    start: Instant,
}

impl Transition {
    fn current(&self, w: &mut Window) -> Rect {
        let progress = self.start.elapsed().as_secs_f64() / 0.135;
        if progress >= 1. || self.from == self.to {
            return self.to;
        }
        w.request_animation_frame();
        let t = 1. - (1. - progress).powi(3);
        let at = |a, b| a + (b - a) * t;
        Rect::new(
            at(self.from.x, self.to.x),
            at(self.from.y, self.to.y),
            at(self.from.width, self.to.width),
            at(self.from.height, self.to.height),
        )
    }
}

impl Interaction {
    fn animated(&mut self, target: Option<Rect>, w: &mut Window, cx: &App) -> Option<Rect> {
        let Some(to) = target else {
            self.highlight = None;
            return None;
        };
        if cx.reduce_motion() {
            return Some(to);
        }
        if let Some(anim) = &self.highlight
            && anim.to == to
        {
            return Some(anim.current(w));
        }
        let from = self.highlight.as_ref().map_or(to, |a| a.current(w));
        self.highlight = Some(Transition {
            from,
            to,
            start: Instant::now(),
        });
        if from != to {
            w.request_animation_frame()
        }
        Some(from)
    }
}

#[derive(Clone, Copy)]
struct Canvas {
    map: Preview,
    frame: Rect,
    // Position within the entire GPUI window. Only the mouse uses it.
    origin: Position,
    size: Rect,
}

impl Canvas {
    fn local(&self, p: Point<Pixels>) -> Position {
        Position::new(
            f32::from(p.x) as f64 - self.origin.x,
            f32::from(p.y) as f64 - self.origin.y,
        )
    }
    fn target(&self, p: Position, windows: &[Target]) -> Option<usize> {
        if !self.size.contains(p) {
            return None;
        }
        // Respect occluding windows even when they span two displays.
        windows.iter().position(|win| hit(self.map, win.frame, p))
    }
    fn project(&self, r: Rect) -> Option<Rect> {
        self.frame.intersection(r).map(|r| project(self.map, r))
    }
}

fn absolute(r: Rect) -> Div {
    div()
        .absolute()
        .left(px(r.x as f32))
        .top(px(r.y as f32))
        .w(px(r.width as f32))
        .h(px(r.height as f32))
}

fn mask(size: Rect, r: Rect) -> Div {
    let mut mask = div().absolute().inset_0();
    for strip in [
        Rect::new(0., 0., size.width, r.y),
        Rect::new(0., r.top(), size.width, size.height - r.top()),
        Rect::new(0., r.y, r.x, r.height),
        Rect::new(r.right(), r.y, size.width - r.right(), r.height),
    ] {
        if strip.width > 0. && strip.height > 0. {
            mask = mask.child(absolute(strip).bg(black().opacity(0.47)));
        }
    }
    mask.child(absolute(r).border_1().border_color(white()))
}

impl Recorder {
    fn modes(&self, cx: &App) -> Div {
        let s = &self.data;
        let token = self.token;
        let disabled = s.checking || self.interaction.drag.is_some();
        let mut group = style::capsule(cx);
        for (id, mode, title, icon) in [
            (
                "display",
                Mode::Display,
                label("显示器", "Display"),
                IconName::Monitor,
            ),
            (
                "window",
                Mode::Window,
                label("窗口", "Window"),
                IconName::AppWindow,
            ),
            (
                "region",
                Mode::Region,
                label("区域", "Area"),
                IconName::SquareDashed,
            ),
        ] {
            group = group.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .rounded(px(15.))
                    .icon(icon)
                    .label(title)
                    .disabled(disabled)
                    .selected(s.mode == mode)
                    .on_click(move |_, _, _| send(token, Intent::Mode(mode))),
            );
        }
        let screen = label("显示器", "Display");
        let selected = s.display;
        let options: Vec<_> = s
            .displays
            .iter()
            .enumerate()
            .map(|(i, size)| format!("{screen} {} · {size}", i + 1))
            .collect();
        let picker = Button::new("screens")
            .small()
            .ghost()
            .dropdown_caret(true)
            .label(options.get(selected).cloned().unwrap_or_default())
            .disabled(disabled || options.len() < 2)
            .dropdown_menu(move |mut menu, _, _| {
                for (i, title) in options.iter().enumerate() {
                    menu = menu.item(
                        PopupMenuItem::new(title.clone())
                            .checked(i == selected)
                            .on_click(move |_, _, _| send(token, Intent::Display(i))),
                    );
                }
                menu
            });
        row().w_full().justify_between().child(group).child(picker)
    }

    fn move_pointer(&mut self, map: Canvas, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let p = map.local(e.position);
        if self.data.mode == Mode::Window {
            let next = map.target(p, &self.data.windows);
            if next != self.interaction.hover {
                self.interaction.hover = next;
                cx.notify()
            }
        } else if let Some((_, last)) = &mut self.interaction.drag {
            *last = p;
            cx.notify();
        }
    }

    fn finish_drag(&mut self, map: Canvas, p: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((start, _)) = self.interaction.drag.take() else {
            return;
        };
        let end = map.local(p);
        let display = self.data.display;
        let intent = if self.data.mode == Mode::Window {
            let id = map
                .target(end, &self.data.windows)
                .map(|idx| self.data.windows[idx].id);
            Intent::Window { display, id }
        } else {
            // Preserve the unclipped rectangle so the panel can reject cross-display drags.
            Intent::Region {
                display,
                bounds: region(map.map, start, end),
            }
        };
        send(self.token, intent);
        cx.notify();
    }

    fn preview(&mut self, canvas: Canvas, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let s = &self.data;
        let mut panel = div()
            .relative()
            .size_full()
            .rounded(px(12.))
            .overflow_hidden()
            .bg(cx.theme().muted_foreground.opacity(0.095))
            .flex()
            .items_center()
            .justify_center();
        let Some(image) = self.image.as_ref() else {
            return panel.child(Spinner::new());
        };
        let window = s.mode == Mode::Window;
        let hover = self
            .interaction
            .hover
            .and_then(|idx| s.windows.get(idx))
            .and_then(|a| canvas.project(a.frame));
        let drag = self
            .interaction
            .drag
            .filter(|_| s.mode == Mode::Region)
            .map(|(a, b)| region(canvas.map, a, b));
        let selected = drag.or(s.selection).and_then(|b| canvas.project(b));
        let highlight = if window {
            self.interaction.animated(selected.or(hover), w, cx)
        } else {
            selected
        };
        let mut content = div()
            .relative()
            .w(px(canvas.size.width as f32))
            .h(px(canvas.size.height as f32))
            .overflow_hidden()
            .child(img(image.clone()).absolute().inset_0().size_full());
        if let Some(r) = highlight {
            content = content.child(mask(canvas.size, r))
        }
        if let Some(other) = hover
            && selected.is_some_and(|chosen| other != chosen)
        {
            content = content.child(
                absolute(other)
                    .border_1()
                    .border_color(white().opacity(0.85))
                    .bg(white().opacity(0.09)),
            );
        }
        if s.mode != Mode::Display && !s.checking {
            content = content
                .cursor(if window {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::Crosshair
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, e: &MouseDownEvent, w, cx| {
                        w.focus(&view.focus, cx);
                        let start = canvas.local(e.position);
                        view.interaction.drag = Some((start, start));
                        send(view.token, Intent::Choose);
                        cx.notify();
                    }),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, e: &MouseUpEvent, _, cx| {
                        view.finish_drag(canvas, e.position, cx)
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(move |view, e: &MouseUpEvent, _, cx| {
                        view.finish_drag(canvas, e.position, cx)
                    }),
                );
        }
        panel = panel.child(content);
        let feedback = if !s.error.is_empty() {
            Some(s.error.as_str())
        } else if s.denied {
            Some(label(
                "麦克风权限已关闭，点击打开设置",
                "Microphone access denied. Open Settings",
            ))
        } else if !cfg!(windows) && !s.pins_available && !s.pins {
            Some(label(
                "预览仍显示贴窗，录制时会排除。",
                "Pins are visible in this preview only.",
            ))
        } else {
            None
        };
        if let Some(text) = feedback {
            let badge = style::capsule(cx).shadow(style::lift(cx, true)).child(
                if !s.error.is_empty() || s.denied {
                    let button = Button::new("notice").small().ghost().label(text.to_owned());
                    if s.error.is_empty() {
                        self.command(Intent::Mic, button)
                    } else {
                        self.choose_folder(button)
                    }
                    .into_any_element()
                } else {
                    div()
                        .px(px(10.))
                        .py(px(4.))
                        .child(text.to_owned())
                        .into_any_element()
                },
            );
            panel = panel.child(
                row()
                    .absolute()
                    .bottom(px(8.))
                    .w_full()
                    .justify_center()
                    .child(badge),
            );
        }
        panel
    }

    fn range(&self, map: Canvas, cx: &App) -> Div {
        let s = &self.data;
        let mut line = row().flex_1().min_w_0().gap(px(10.));
        let mut warning = false;
        let dragging = self
            .interaction
            .drag
            .filter(|_| s.mode == Mode::Region)
            .map(|(a, b)| region(map.map, a, b));
        let bounds = dragging.or(s.selection);
        let mut title = label("录制整块显示器", "Entire display").to_owned();
        if s.mode == Mode::Region {
            title = match bounds {
                None => label("拖动框选录制区域", "Drag to select an area"),
                Some(r) if !map.frame.encloses(r) => {
                    warning = true;
                    label("请选择同一屏内的范围", "Keep the area on this display")
                }
                Some(r) if r.width < 16. || r.height < 16. => {
                    warning = true;
                    label("至少 16 × 16 点", "At least 16 × 16 pt")
                }
                Some(r) if dragging.is_some() => {
                    return line.child(format!("{} × {} pt", r.width as i64, r.height as i64));
                }
                _ => label("重新拖动可更改区域", "Drag to change the area"),
            }
            .into();
        }
        if s.mode == Mode::Window {
            let selected = s.windows.iter().find(|t| Some(t.id) == s.selected);
            let hover = self.interaction.hover.and_then(|i| s.windows.get(i));
            let choices: Vec<_> = s
                .windows
                .iter()
                .filter(|t| t.eligible)
                .map(|t| {
                    let b = t.frame;
                    (
                        t.id,
                        format!(
                            "{} · {} × {} pt · ({}, {})",
                            t.name,
                            b.width as i64,
                            b.height as i64,
                            (b.x - map.frame.x) as i64,
                            (map.frame.top() - b.top()) as i64
                        ),
                    )
                })
                .collect();
            title = match selected.or(hover) {
                Some(t) if !map.frame.encloses(t.frame) => {
                    warning = true;
                    label("窗口跨越显示器", "Window spans displays").into()
                }
                Some(t) if !t.eligible => {
                    warning = true;
                    label("窗口不可用", "Window unavailable").into()
                }
                Some(t) => t.name.clone(),
                None if choices.is_empty() => {
                    label("此屏没有可录制的窗口", "No available windows").into()
                }
                _ => label("选择录制窗口", "Select a window").into(),
            };
            if !choices.is_empty() {
                let token = self.token;
                let current = s.selected;
                let display = s.display;
                let picker = Button::new("windows")
                    .small()
                    .ghost()
                    .dropdown_caret(true)
                    .disabled(s.checking || self.interaction.drag.is_some())
                    .when(warning, |b| b.text_color(cx.theme().danger))
                    .child(
                        div()
                            .max_w(px(160.))
                            .truncate()
                            .child(std::mem::take(&mut title)),
                    )
                    .dropdown_menu(move |mut menu, _, _| {
                        for (key, name) in &choices {
                            let key = *key;
                            menu = menu.item(
                                PopupMenuItem::new(name.clone())
                                    .checked(Some(key) == current)
                                    .on_click(move |_, _, _| {
                                        send(
                                            token,
                                            Intent::Window {
                                                display,
                                                id: Some(key),
                                            },
                                        )
                                    }),
                            );
                        }
                        menu
                    });
                line = line.child(picker);
            }
        }
        line.when(!title.is_empty(), |line| {
            line.child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(warning, |d| d.text_color(cx.theme().danger))
                    .child(title),
            )
        })
        .when(!s.size.is_empty(), |line| {
            line.child(
                div()
                    .flex_shrink_0()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} px", s.size)),
            )
        })
    }

    pub(super) fn chooser(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let size = w.viewport_size();
        let width = f32::from(size.width) as f64;
        let height = f32::from(size.height) as f64;
        let frame = self.data.frame;
        let available = Position::new((width - 36.).max(1.), (height - 208.).max(1.));
        let map = projection(frame, available);
        let area = project(map, frame);
        let origin = Position::new(
            (width - area.width) / 2.,
            92. + (available.y - area.height) / 2.,
        );
        let canvas = Canvas {
            map,
            frame,
            origin,
            size: area,
        };
        let preview = self.preview(canvas, w, cx);
        let s = &self.data;
        let help = match s.mode {
            Mode::Window if !s.windows.iter().any(|t| t.eligible) => label(
                "请选择其他显示器，或将窗口移入同一屏幕后重新打开。",
                "Choose another display or move the window onto one display and reopen.",
            ),
            Mode::Window if cfg!(windows) && s.system => label(
                "仅录制所选窗口的画面，声音包含默认播放设备的所有应用。",
                "Only this window is visible. System audio includes all apps on the default output.",
            ),
            Mode::Window if cfg!(windows) => label(
                "录制所选窗口。关闭、调整大小或移出本屏时停止。",
                "Closing, resizing or moving the window off this display stops recording.",
            ),
            Mode::Window if s.pins => label(
                "固定范围并包含贴窗。移动或缩放目标窗口会停止录制。",
                "Fixed area including pins. Moving or resizing the window stops recording.",
            ),
            Mode::Window => label(
                "跟随窗口。移出本屏或关闭窗口会停止录制。",
                "Follows the window. Leaving this display or closing the window stops recording.",
            ),
            _ if cfg!(windows) && !s.checking && !s.pins => label(
                "录制实时画面，不含贴窗和录屏工具条。",
                "Excludes pins and recording controls.",
            ),
            _ if cfg!(windows) && !s.checking => label(
                "录制实时画面，包含贴窗，不含录屏工具条。",
                "Includes visible pins and excludes recording controls.",
            ),
            _ if s.checking => label("正在检查保存位置…", "Checking destination…"),
            _ => label(
                "录制实时画面，不含截图标注和录屏工具条。",
                "Records live content without capture markup or recording controls.",
            ),
        };
        div()
            .size_full()
            .relative()
            .on_mouse_move(cx.listener(move |view, e: &MouseMoveEvent, _, cx| {
                if view.image.is_some() && !view.data.checking {
                    view.move_pointer(canvas, e, cx)
                }
            }))
            .bg(style::canvas(cx))
            .text_color(cx.theme().foreground)
            .text_size(px(12.))
            .child(
                chrome::header(w, cx, false).child(
                    div()
                        .ml(px(13.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label("录屏", "Screen recording")),
                ),
            )
            .child(absolute(Rect::new(18., 48., available.x, 34.)).child(self.modes(cx)))
            .child(absolute(Rect::new(18., 92., available.x, available.y)).child(preview))
            .child(
                row()
                    .absolute()
                    .left(px(18.))
                    .right(px(18.))
                    .bottom(px(80.))
                    .h(px(32.))
                    .gap(px(8.))
                    .child(self.range(canvas, cx))
                    .child(self.folder(true)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(18.))
                    .right(px(18.))
                    .bottom(px(61.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child(help),
            )
            .child(
                row()
                    .absolute()
                    .left(px(18.))
                    .right(px(18.))
                    .bottom(px(14.))
                    .justify_between()
                    .child(
                        self.command(
                            Intent::Cancel,
                            floating_button("cancel", "Esc")
                                .small()
                                .label(label("取消", "Cancel")),
                        ),
                    )
                    .child(style::capsule(cx).child(self.options(width >= 642., false, cx)))
                    .child(self.actions(false)),
            )
    }
}
