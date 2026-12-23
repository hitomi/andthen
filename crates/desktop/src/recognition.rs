//! A single redacted recognition snapshot. Layout and interactions are in
//! points, QR boxes use normalized top-left coordinates. A menu command pins
//! both the read attempt and the payload position, even across a retry.
mod active;
pub(crate) use active::Scanner;
#[cfg(target_os = "macos")]
pub(crate) use active::anchor;
#[cfg(feature = "editor-probe")]
pub(crate) use active::exercise_readout;
pub(crate) use active::{
    Action, Codes, Detection, clipboard, closed, command, library, library_codes, owns, pin,
    pin_changed, ready,
};

use crate::{
    library::style,
    overlay::{floating_tool as tool, send},
    quick::{Choice, choose_result, result_strip},
};
use andthen_application::capture::recognition::{self, Code, Frame};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Textarea, TextareaState},
    spinner::Spinner,
};
use gpui_kit_assets::IconName as I;
use std::rc::Rc;
use std::sync::Arc;

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}
fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(3.))
}

#[derive(Default)]
struct Model {
    result: Rc<Frame>,
    limit: f32,
    choices: Vec<Choice>,
    pinned: usize,
}
impl std::ops::Deref for Model {
    type Target = Frame;
    fn deref(&self) -> &Self::Target {
        &self.result
    }
}
pub(crate) enum Update {
    Show(f32),
    Select {
        id: String,
        index: usize,
    },
    #[cfg(windows)]
    Menu(Option<String>),
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
impl Rect {
    fn get(code: &Code) -> Option<Self> {
        let r = code.bounds?;
        Some(Rect {
            x: r.x as f32,
            y: r.y as f32,
            w: r.width as f32,
            h: r.height as f32,
        })
    }
    fn locate(self, child: Rect) -> Rect {
        Rect {
            x: self.x + self.w * child.x,
            y: self.y + self.h * child.y,
            w: self.w * child.w,
            h: self.h * child.h,
        }
    }
    fn gap(self, x: f32, y: f32) -> f32 {
        (x.clamp(self.x, self.x + self.w) - x).hypot(y.clamp(self.y, self.y + self.h) - y)
    }
    fn position(self) -> Div {
        div()
            .absolute()
            .left(px(self.x))
            .top(px(self.y))
            .w(px(self.w))
            .h(px(self.h))
    }
}

struct Layout {
    frame: Rect,
    boxes: Vec<Option<Rect>>,
    badges: Vec<(usize, f32, f32)>,
}
impl Layout {
    fn new(data: &Model, focus: Option<usize>, width: f32, height: f32) -> Self {
        let (w, h) = (data.width.max(1.), data.height.max(1.));
        let fit = (width / w).min(height / h);
        let (scale, cx, cy) =
            if let Some(f) = focus.and_then(|i| data.codes.get(i)).and_then(Rect::get) {
                let detail = (width / (w * f.w)).min(height / (h * f.h));
                (
                    (detail * 0.8).clamp(fit, fit * 12.),
                    f.x + f.w / 2.,
                    f.y + f.h / 2.,
                )
            } else {
                (fit, 0.5, 0.5)
            };
        let (w, h) = (w * scale, h * scale);
        let origin = |extent: f32, length: f32, center: f32| {
            if length <= extent {
                (extent - length) / 2.
            } else {
                (extent / 2. - length * center).clamp(extent - length, 0.)
            }
        };
        let frame = Rect {
            x: origin(width, w, cx),
            y: origin(height, h, cy),
            w,
            h,
        };
        let boxes: Vec<_> = data
            .codes
            .iter()
            .map(|code| {
                Rect::get(code)
                    .map(|r| frame.locate(r))
                    .filter(|r| r.x + r.w > 0. && r.x < width && r.y + r.h > 0. && r.y < height)
            })
            .collect();
        let mut badges: Vec<(usize, f32, f32)> = Vec::new();
        if boxes.len() > 1 {
            for (i, r) in boxes.iter().enumerate() {
                let Some(r) = r else { continue };
                let (mx, my) = (r.x + r.w / 2., r.y + r.h / 2.);
                for (x, y) in [
                    (r.x - 19., my),
                    (r.x + r.w + 19., my),
                    (mx, r.y - 19.),
                    (mx, r.y + r.h + 19.),
                ] {
                    if x >= 16.
                        && y >= 16.
                        && x <= width - 16.
                        && y <= height - 16.
                        && badges.iter().all(|(_, u, v)| (x - u).hypot(y - v) >= 32.)
                        && boxes.iter().flatten().all(|b| b.gap(x, y) >= 16.)
                    {
                        badges.push((i, x, y));
                        break;
                    }
                }
            }
        }
        Self {
            frame,
            boxes,
            badges,
        }
    }
    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        for &(i, u, v) in &self.badges {
            if (x - u).hypot(y - v) <= 14. {
                return Some(i);
            }
        }
        self.boxes
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.map(|r| (i, r.gap(x, y))))
            .filter(|(_, gap)| *gap <= 8.)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|e| e.0)
    }
}

pub(crate) struct Recognition {
    token: u64,
    data: Model,
    focus: FocusHandle,
    reading: Entity<TextareaState>,
    image: Option<Arc<RenderImage>>,
    selected: usize,
    zoom: bool,
    preview: bool,
    height: usize,
    #[cfg(windows)]
    popup: Option<crate::quick::Menu>,
}
impl Recognition {
    pub(crate) fn new(token: u64, w: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.on_release(|s, cx| {
            if let Some(old) = s.image.take() {
                cx.drop_image(old, None);
            }
        })
        .detach();
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let reading = cx.new(|cx| TextareaState::new(w, cx).soft_wrap(true).rows(4));
        cx.observe(&reading, |view, _, cx| {
            // Invalidate queued actions and late receipts before the next paint.
            view.target(cx);
            cx.notify()
        })
        .detach();
        Self {
            token,
            data: Model::default(),
            focus,
            reading,
            image: None,
            selected: 0,
            zoom: false,
            preview: false,
            height: 0,
            #[cfg(windows)]
            popup: None,
        }
    }
    pub(crate) fn apply(&mut self, update: Update, w: &mut Window, cx: &mut Context<Self>) {
        let limit = match update {
            Update::Show(limit) => limit,
            Update::Select { id, index } => {
                if id == self.data.id {
                    self.select(index, w, cx);
                }
                return;
            }
            #[cfg(windows)]
            Update::Menu(key) => {
                self.popup = key.as_deref().map(crate::quick::popup_menu);
                w.focus(&self.focus, cx);
                cx.notify();
                return;
            }
        };
        let Some(next) = recognition::frame(self.token) else {
            return;
        };
        if self.data.id != next.id {
            self.selected = 0;
            self.zoom = false;
            self.preview = next.codes.len() > 1;
            if let Some(old) = self.image.take() {
                cx.drop_image(old, None);
            }
            if next.width > 0. && next.height > 0. {
                self.image = crate::raster::take(self.token, 0);
            }
            self.height = 0;
            self.data.choices = next.menu.buttons(crate::english());
            self.data.pinned = next.menu.pinned();
        }
        self.data.result = next;
        self.data.limit = limit;
        self.sync(w, cx)
    }
    fn select(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.data.select(i) {
            self.selected = i;
            let c = &self.data.codes[i];
            self.zoom &= Rect::get(c).is_some();
            // Two observations may show identical glyphs but own different
            // UTF-8 ranges. Reset the selection when changing candidates.
            self.reading.update(cx, |field, cx| {
                field.set_value(c.text.replace('\0', "␀"), w, cx)
            });
            self.sync(w, cx)
        }
    }
    fn preview_height(&self) -> f32 {
        if self.preview && self.data.limit >= 280. && self.image.is_some() {
            130f32.min(self.data.limit - 178.)
        } else {
            0.
        }
    }
    fn sync(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let d = &self.data;
        let value = d
            .codes
            .get(self.selected)
            .map_or(d.error.as_str(), |c| c.text.as_ref())
            .replace('\0', "␀");
        let h = self.preview_height();
        let lines = value
            .lines()
            .take(14)
            .map(|line| {
                (line
                    .chars()
                    .take(550)
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum::<usize>())
                .div_ceil(40)
                .max(1)
            })
            .sum::<usize>();
        let body = (lines as f32 * 20. + 15.).clamp(40., if h > 0. { 76. } else { 213. });
        let height = if d.busy {
            46
        } else {
            (46. + h + body + if d.codes.is_empty() { 4. } else { 46. }).min(d.limit) as usize
        };
        if height != self.height {
            self.height = height;
            send(self.token, "height", &d.id, &height.to_string())
        }
        if self.reading.read(cx).value().as_str() != value {
            self.reading.update(cx, |f, cx| f.set_value(value, w, cx))
        }
        cx.notify()
    }
    fn header(&self, cx: &Context<Self>) -> Div {
        let d = &self.data;
        let t = self.token;
        let id = d.id.clone();
        let n = d.codes.len();
        let i = self.selected;
        let title = match (d.qr, d.busy) {
            (true, true) => tr("正在本地识别…", "Scanning locally…"),
            (true, false) => tr("二维码", "QR code"),
            (false, true) => tr("正在识别文字…", "Reading text…"),
            _ => tr("识别文字", "Text"),
        };
        let mut head = row()
            .h(px(43.))
            .flex_shrink_0()
            .when(d.busy, |d| d.child(Spinner::new().small()))
            .when(!d.busy, |el| {
                el.child(Icon::new(if d.qr { I::ScanQrCode } else { I::ScanText }).size(px(15.)))
            })
            .child(
                div()
                    .flex_1()
                    .ml_1()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when(d.copied.get(), |el| {
                el.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(tr("已复制", "Copied")),
                )
            });
        if d.qr && !d.busy {
            if n == 0 {
                head = head.child(
                    Button::new("retry")
                        .small()
                        .label(tr("重试", "Retry"))
                        .on_click(move |_, _, _| send(t, "retry", &id, "")),
                );
            } else if n > 1 {
                head = head
                    .child(
                        tool(
                            "previous",
                            I::ChevronLeft,
                            tr("上一个二维码", "Previous code"),
                        )
                        .disabled(i == 0)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.select(i.saturating_sub(1), w, cx)),
                        ),
                    )
                    .child(
                        Button::new("codes")
                            .ghost()
                            .small()
                            .label(format!("{} / {}", i + 1, n))
                            .on_click(cx.listener(|s, _, _, _| {
                                let titles: Vec<_> = s
                                    .data
                                    .codes
                                    .iter()
                                    .enumerate()
                                    .map(|(i, c)| {
                                        format!(
                                            "{}  {}",
                                            i + 1,
                                            c.text
                                                .chars()
                                                .take(28)
                                                .collect::<String>()
                                                .replace('\0', "␀")
                                                .split_whitespace()
                                                .collect::<Vec<_>>()
                                                .join(" ")
                                        )
                                    })
                                    .collect();
                                choose_result(s.token, &s.data.id, &titles, s.selected)
                            })),
                    )
                    .child(
                        tool("next", I::ChevronRight, tr("下一个二维码", "Next code"))
                            .disabled(i + 1 == n)
                            .on_click(cx.listener(move |s, _, w, cx| s.select(i + 1, w, cx))),
                    );
            } else if d.limit >= 280. && self.image.is_some() {
                head = head.child(
                    tool("preview", I::Image, tr("二维码预览", "Preview"))
                        .when(self.preview, |b| b.text_color(cx.theme().primary))
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.preview = !s.preview;
                            s.sync(w, cx)
                        })),
                );
            }
            if self.preview_height() > 0. && d.codes.get(i).and_then(Rect::get).is_some() {
                let (icon, title) = if self.zoom {
                    (I::ZoomOut, tr("显示整张图片", "Show full image"))
                } else {
                    (I::ZoomIn, tr("放大所选二维码", "Zoom in"))
                };
                head = head.child(tool("zoom", icon, title).on_click(cx.listener(
                    |s, _, _, cx| {
                        s.zoom = !s.zoom;
                        cx.notify()
                    },
                )));
            }
        }
        head.child(
            tool("close", I::X, tr("关闭", "Close"))
                .on_click(move |_, _, _| send(t, "close", "", "")),
        )
    }
    fn picture(
        &self,
        image: &Arc<RenderImage>,
        width: f32,
        h: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let layout = Layout::new(&self.data, self.zoom.then_some(self.selected), width, h);
        let mut body = div()
            .id("image")
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h(px(h))
            .overflow_hidden()
            .rounded(px(9.))
            .bg(style::canvas(cx))
            .cursor_pointer()
            .child(
                layout
                    .frame
                    .position()
                    .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill)),
            );
        for (i, bounds) in layout.boxes.iter().enumerate() {
            if let Some(rect) = bounds {
                let stroke = if i == self.selected {
                    rgb(0x1680ff).into()
                } else {
                    white()
                };
                body = body.child(
                    rect.position()
                        .rounded(px(3.))
                        .border_2()
                        .border_color(stroke)
                        .shadow_sm(),
                )
            }
        }
        for &(i, x, y) in &layout.badges {
            body = body.child(
                row()
                    .absolute()
                    .left(px(x - 11.))
                    .top(px(y - 11.))
                    .size(px(22.))
                    .justify_center()
                    .rounded_full()
                    .bg(if i == self.selected {
                        cx.theme().primary
                    } else {
                        black().opacity(0.65)
                    })
                    .text_color(white())
                    .text_size(px(11.))
                    .child((i + 1).to_string()),
            );
        }
        body.on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
            let p = e.position();
            if let Some(i) = layout.hit(f32::from(p.x) - 12., f32::from(p.y) - 44.) {
                s.select(i, w, cx)
            }
        }))
    }
    fn copy_selection(
        &mut self,
        _: &gpui_component::input::Copy,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reading.focus_handle(cx).is_focused(w) {
            return;
        }
        let (frame, token, index) = (self.data.result.clone(), self.token, self.selected);
        crate::platform::copy_field_fragment(&self.reading, false, w, cx, move |text, range| {
            if !active::current(token)
                || !recognition::frame(token).is_some_and(|f| Rc::ptr_eq(&f, &frame))
            {
                return None;
            }
            frame.copy_fragment(index, text, range)
        });
    }

    fn target(&self, cx: &App) -> Option<String> {
        let field = self.reading.read(cx);
        let range = match field.selections().as_slice() {
            [(range, _)] if !field.is_composing() => Some(range.clone()),
            _ => None,
        };
        self.data.follow_target(field.value().as_str(), range)
    }

    fn actions(&self, c: &Code, width: f32, cx: &App) -> Div {
        let original = format!("{}/{}", self.data.id, self.selected);
        let t = self.token;
        let button = |key: &str, op: &'static str, icon: I, title: &'static str| {
            let id = key.to_owned();
            tool(op, icon, title).on_click(move |_, _, _| send(t, op, &id, ""))
        };
        row()
            .flex_shrink_0()
            .h(px(43.))
            .when(c.link, |d| {
                d.child(button(
                    &original,
                    "open",
                    I::SquareArrowOutUpRight,
                    tr("在浏览器打开", "Open in browser"),
                ))
            })
            .when_some(self.target(cx), |row, key| {
                row.child(button(&key, "pin", I::Pin, tr("贴成文字", "Pin as text")))
                    .child(button(
                        &key,
                        "note",
                        I::NotebookPen,
                        tr("存笔记", "Save note"),
                    ))
                    .child(button(
                        &key,
                        "process",
                        I::ArrowRight,
                        tr("继续处理", "Continue processing"),
                    ))
                    .child(result_strip(
                        t,
                        &key,
                        &self.data.choices,
                        self.data.pinned,
                        width - if c.link { 160. } else { 128. },
                    ))
            })
            .child(button(
                &original,
                "copy",
                I::Copy,
                tr("复制原文", "Copy original"),
            ))
    }
}
impl Render for Recognition {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _tips = crate::overlay::rendering_toolbar(w);
        let width = (f32::from(w.viewport_size().width) - 24.).max(1.);
        #[cfg(windows)]
        if let Some(menu) = &self.popup {
            let token = self.token;
            return div()
                .size_full()
                .track_focus(&self.focus)
                .rounded(px(16.))
                .border_1()
                .border_color(style::edge(cx))
                .bg(style::paper(cx))
                .text_size(px(13.))
                .text_color(cx.theme().foreground)
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        send(token, "close", "", "");
                        cx.stop_propagation();
                    }
                })
                .child(menu.popup(token, cx));
        }
        div()
            .size_full()
            .track_focus(&self.focus)
            .rounded(px(16.))
            .border_1()
            .border_color(style::edge(cx))
            .bg(style::paper(cx))
            .text_size(px(13.))
            .text_color(cx.theme().foreground)
            .flex()
            .flex_col()
            .overflow_hidden()
            .px(px(11.))
            .capture_action(cx.listener(Self::copy_selection))
            .on_key_down(cx.listener(|s, event: &KeyDownEvent, w, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "left" => s.select(s.selected.saturating_sub(1), w, cx),
                    "right" => s.select(s.selected + 1, w, cx),
                    "escape" => send(s.token, "close", "", ""),
                    _ => return,
                }
                cx.stop_propagation()
            }))
            .child(self.header(cx))
            .when_some(
                self.image.as_ref().filter(|_| self.preview_height() > 0.),
                |d, image| d.child(self.picture(image, width, self.preview_height(), cx)),
            )
            .when(!self.data.busy, |d| {
                d.child(
                    div().flex_1().min_h_0().child(
                        Textarea::new(&self.reading)
                            .aria_label(tr("识别结果", "Recognition result"))
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .h(relative(1.)),
                    ),
                )
            })
            .when_some(self.data.codes.get(self.selected), |d, c| {
                d.child(
                    self.actions(c, width, cx)
                        .border_t_1()
                        .border_color(style::edge(cx)),
                )
            })
    }
}

/// Created on the foreground queue after the owning surface's dwell timer.
/// Dropping the caller's task cancels its reader, even during a pin redraw.
pub(crate) async fn probe(
    image: andthen_application::pins::registry::managed::ImageSource,
) -> Option<bool> {
    probe_pixels(image.pixels(), image.markup()).await
}

pub(crate) async fn probe_pixels(pixels: Arc<[u8]>, markup: Option<Arc<[u8]>>) -> Option<bool> {
    crate::platform::probe_image(pixels, markup).await
}
