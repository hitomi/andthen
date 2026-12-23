//! One row per live window. The expanded control tray stays attached to
//! its instance across insertions, thumbnail completions and motion updates.
mod motion;
use crate::{library::style, pin::icons};
use andthen_application::{pins::registry::manager::Row as Instance, workspace::DesktopWorkspace};
use andthen_core::pins::Motion;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
    switch::Switch,
};
use gpui_kit_assets::IconName;
pub(crate) use motion::{MotionDefaults, MotionSettings};
use motion::{Speed, rate};
use std::{collections::HashMap, sync::Arc};

const PANEL: u8 = 3;
fn send(panel: u8, op: &str, id: &str, value: &str) {
    if panel == PANEL {
        crate::pin::managed::manage(id, op, value);
    } else {
        crate::panels::send(panel, op, id, value);
    }
}

fn label(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}

fn tool(id: &'static str, icon: impl Into<Icon>, title: impl Into<SharedString>) -> Button {
    let title = title.into();
    Button::new(id)
        .ghost()
        .with_size(px(22.))
        .w(px(28.))
        .h(px(28.))
        .rounded(px(9.))
        .icon(icon)
        .accessibility_label(title.clone())
        .tooltip(title)
}

fn motion_info(mode: Motion) -> (&'static str, &'static str) {
    match mode {
        Motion::Still => ("still", label("静止", "Still")),
        Motion::Bounce => ("bounce", label("DVD 弹跳", "DVD bounce")),
        Motion::Follow => ("follow", label("跟随鼠标", "Follow")),
        Motion::Dodge => ("dodge", label("躲避鼠标", "Dodge")),
    }
}

#[derive(Default)]
struct Snapshot {
    motion: MotionDefaults,
    rows: Vec<Row>,
}

struct Row(Instance);

impl std::ops::Deref for Row {
    type Target = Instance;
    fn deref(&self) -> &Instance {
        &self.0
    }
}

impl Row {
    fn motion(&self) -> Motion {
        Motion::from_code(self.mode)
    }

    fn icon(&self) -> IconName {
        if self.video {
            IconName::Video
        } else if self.editable {
            IconName::Images
        } else if self.note {
            IconName::Notebook
        } else {
            IconName::FileText
        }
    }

    fn detail(&self, default_speed: f32) -> String {
        let mut labels = Vec::new();
        if self.width > 0 && self.height > 0 {
            labels.push(format!("{} × {}", self.width, self.height));
            match self.effect {
                1 => labels.push(label("灰度", "Grayscale").to_string()),
                2 => labels.push(label("ICC 打样", "ICC proof").to_string()),
                _ => {}
            }
        } else {
            let kind = if self.video {
                label("视频", "Video")
            } else if self.editable {
                label("图片", "Image")
            } else if self.note {
                label("笔记", "Note")
            } else {
                label("贴文", "Text")
            };
            labels.push(kind.to_string());
        }
        if self.motion() != Motion::Still {
            labels.push(format!(
                "{} {}",
                motion_info(self.motion()).1,
                rate(self.custom_speed.unwrap_or(default_speed))
            ));
        }
        if self.folded {
            labels.push(label("已折叠", "Collapsed").to_string());
        }
        if self.hidden {
            labels.push(label("已隐藏", "Hidden").to_string());
        }
        labels.join(" · ")
    }

    fn action(
        &self,
        op: &'static str,
        icon: IconName,
        title: &'static str,
        value: &'static str,
    ) -> Button {
        let id = self.id.clone();
        tool(op, icon, title).on_click(move |_, _, _| send(PANEL, op, &id, value))
    }
}

struct Thumbnail {
    pixels: Arc<[u8]>,
    image: Arc<Image>,
}

struct Tray {
    id: String,
    speed: Entity<Speed>,
}

pub(crate) struct PinManager {
    data: Snapshot,
    settings: Entity<MotionSettings>,
    thumbnails: HashMap<String, Thumbnail>,
    tray: Option<Tray>,
    selected: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl PinManager {
    pub(crate) fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        cx.on_release(|s, cx| {
            for (_, thumb) in s.thumbnails.drain() {
                thumb.image.remove_asset(cx);
            }
        })
        .detach();
        let mut manager = Self {
            data: Snapshot::default(),
            settings: cx.new(|cx| MotionSettings::new(PANEL, cx)),
            thumbnails: HashMap::new(),
            tray: None,
            selected: None,
            focus,
            scroll: ScrollHandle::new(),
        };
        manager.reload(w, cx);
        manager
    }

    pub(crate) fn reload(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(app) = DesktopWorkspace::application() else {
            return;
        };
        let Some(motion) = app
            .preferences
            .get()
            .map(|profile| MotionDefaults::from_profile(profile))
        else {
            return;
        };
        let rows = app.pins.borrow().manager().into_iter().map(Row).collect();
        let next = Snapshot { motion, rows };
        self.settings
            .update(cx, |s, cx| s.apply(next.motion.clone(), w, cx));
        let mut visible = HashMap::new();
        for row in &next.rows {
            let Some(png) = &row.thumbnail else { continue };
            if self
                .thumbnails
                .get(&row.id)
                .is_some_and(|prior| Arc::ptr_eq(&prior.pixels, png))
                && let Some(thumb) = self.thumbnails.remove(&row.id)
            {
                visible.insert(row.id.clone(), thumb);
                continue;
            }
            let image = Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec()));
            visible.insert(
                row.id.clone(),
                Thumbnail {
                    pixels: png.clone(),
                    image,
                },
            );
        }
        for (_, old) in std::mem::replace(&mut self.thumbnails, visible) {
            old.image.remove_asset(cx);
        }
        if let Some(tray) = &self.tray {
            if let Some(row) = next.rows.iter().find(|row| row.id == tray.id) {
                tray.speed.update(cx, |s, cx| {
                    s.apply(
                        row.custom_speed.unwrap_or(next.motion.speed),
                        row.custom_speed.map(|_| next.motion.speed),
                        w,
                        cx,
                    )
                });
            } else {
                self.tray = None;
            }
        }
        if let Some(selected) = &self.selected
            && !next.rows.iter().any(|r| r.id == *selected)
        {
            let old = self
                .data
                .rows
                .iter()
                .position(|r| r.id == *selected)
                .unwrap_or_default();
            self.selected = next
                .rows
                .get(old)
                .or_else(|| next.rows.last())
                .map(|r| r.id.clone());
        }
        self.data = next;
        cx.notify()
    }

    fn toggle(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.data.rows.iter().position(|r| r.id == id) else {
            return;
        };
        self.selected = Some(id.to_owned());
        if self.tray.as_ref().is_some_and(|t| t.id == id) {
            self.tray = None;
        } else {
            let own = self.data.rows[index].custom_speed;
            let default = self.data.motion.speed;
            let speed = cx.new(|cx| Speed::new(PANEL, id.to_owned(), own.unwrap_or(default), cx));
            speed.update(cx, |s, cx| {
                s.apply(own.unwrap_or(default), own.map(|_| default), w, cx)
            });
            self.tray = Some(Tray {
                id: id.to_owned(),
                speed,
            });
            self.scroll.scroll_to_item(index);
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }

    fn keyboard(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if e.keystroke.modifiers.platform && key == "w" {
            w.remove_window();
        } else if key == "escape" && self.tray.is_some() {
            self.tray = None;
            w.focus(&self.focus, cx);
        } else {
            if !self.focus.is_focused(w)
                || e.keystroke.modifiers.modified()
                || self.data.rows.is_empty()
            {
                return;
            }
            let current = self
                .data
                .rows
                .iter()
                .position(|r| Some(&r.id) == self.selected.as_ref());
            let row = &self.data.rows[current.unwrap_or_default()];
            match key {
                "up" | "down" | "home" | "end" => {
                    let last = self.data.rows.len() - 1;
                    let index = match key {
                        "home" => 0,
                        "end" => last,
                        "up" => current.map_or(last, |i| i.saturating_sub(1)),
                        _ => current.map_or(0, |i| (i + 1).min(last)),
                    };
                    self.selected = Some(self.data.rows[index].id.clone());
                    self.scroll.scroll_to_item(index);
                }
                "enter" => self.toggle(&row.id.clone(), w, cx),
                "space" => send(
                    PANEL,
                    "hide",
                    &row.id,
                    if row.hidden { "false" } else { "true" },
                ),
                _ => return,
            }
        }
        cx.notify();
        cx.stop_propagation()
    }

    fn controls(&self, row: &Row, tray: &Tray, cx: &App) -> Div {
        let mut modes = div()
            .flex()
            .gap(px(3.))
            .items_center()
            .rounded(px(10.))
            .bg(style::canvas(cx))
            .p(px(3.));
        for mode in [Motion::Still, Motion::Bounce, Motion::Follow, Motion::Dodge] {
            let id = row.id.clone();
            let (value, title) = motion_info(mode);
            modes = modes.child(
                Button::new(value)
                    .small()
                    .ghost()
                    .flex_1()
                    .rounded(px(8.))
                    .label(title)
                    .icon(icons::motion(mode))
                    .when(mode == row.motion(), |b| {
                        b.bg(style::paper(cx))
                            .text_color(cx.theme().primary)
                            .shadow(style::lift(cx, false))
                    })
                    .on_click(move |_, _, _| send(PANEL, "mode", &id, &(mode as u8).to_string())),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(12.))
            .pb(px(12.))
            .child(modes)
            .child(tray.speed.clone())
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(cx.theme().muted_foreground)
                    .child(self.data.motion.hint()),
            )
    }

    fn card(&self, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let tray = self.tray.as_ref().filter(|tray| tray.id == row.id);
        let selected = self.selected.as_ref() == Some(&row.id);
        let theme = cx.theme();
        let accent = theme.primary;
        let muted = theme.muted_foreground;
        let title = if row.editable && row.title.parse::<usize>().is_ok() {
            format!("{} {}", label("贴图", "Image"), row.title)
        } else {
            row.title.replace(['\r', '\n', '\t'], " ")
        };
        let detail = row.detail(self.data.motion.speed);
        let hover = theme.foreground.opacity(0.04);
        let mut preview = div()
            .w(px(52.))
            .h(px(42.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .bg(style::canvas(cx))
            .overflow_hidden()
            .when(row.hidden, |d| d.opacity(0.6));
        preview = if let Some(thumb) = self.thumbnails.get(&row.id) {
            preview.child(
                img(thumb.image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        } else {
            preview.child(Icon::new(row.icon()).size(px(18.)).text_color(muted))
        };
        let info = format!("{title}\n{detail}");
        let selected_id = row.id.clone();
        let description = div()
            .id("select")
            .flex()
            .flex_1()
            .items_center()
            .min_w_0()
            .gap(px(10.))
            .rounded(px(7.))
            .hover(move |s| s.bg(hover))
            .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(info.clone()).build(w, cx))
            .on_click(cx.listener(move |s, _, w, cx| {
                s.selected = Some(selected_id.clone());
                w.focus(&s.focus, cx);
                cx.notify();
            }))
            .child(preview)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(muted)
                            .child(detail),
                    ),
            );
        let pass = row.id.clone();
        let id = row.id.clone();
        let through = label("鼠标穿透", "Click-through");
        let motion = label("移动方式与速度", "Motion and speed");
        let buttons = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.))
            .child(
                Switch::new("through")
                    .small()
                    .checked(row.pass)
                    .accessibility_label(through)
                    .on_change(move |on, _, _| {
                        send(PANEL, "pass", &pass, if *on { "true" } else { "false" })
                    }),
            )
            .child(
                tool(
                    "motion",
                    if row.motion() == Motion::Still {
                        Icon::new(IconName::Move)
                    } else {
                        icons::motion(row.motion())
                    },
                    motion,
                )
                .when(tray.is_some() || row.motion() != Motion::Still, |b| {
                    b.text_color(accent)
                })
                .when(tray.is_some(), |b| b.bg(accent.opacity(0.12)))
                .on_click(cx.listener(move |s, _, w, cx| s.toggle(&id, w, cx))),
            )
            .when(row.editable, |d| {
                d.child(row.action("edit", IconName::PencilLine, label("标注", "Annotate"), ""))
            })
            .when(!row.editable, |d| d.child(div().w(px(28.))))
            .child(row.action(
                "fold",
                icons::fold(row.folded),
                if row.folded {
                    label("展开", "Expand")
                } else {
                    label("折叠", "Collapse")
                },
                if row.folded { "false" } else { "true" },
            ))
            .child(if row.hidden {
                row.action("hide", IconName::Eye, label("显示", "Show"), "false")
            } else {
                row.action("hide", IconName::EyeOff, label("隐藏", "Hide"), "true")
            })
            .child(div().mx(px(4.)).w(px(1.)).h(px(15.)).bg(theme.border))
            .child(row.action("close", IconName::X, label("关闭贴窗", "Close pin"), ""));
        div()
            .id(row.id.clone())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .rounded(px(13.))
            .bg(style::paper(cx))
            .border_1()
            .border_color(if selected {
                accent.opacity(0.52)
            } else {
                style::edge(cx)
            })
            .shadow(style::lift(cx, false))
            .child(
                div()
                    .flex()
                    .items_center()
                    .p(px(10.))
                    .gap(px(8.))
                    .child(description)
                    .child(div().text_size(px(11.)).text_color(muted).child(through))
                    .child(buttons),
            )
            .when_some(tray, |d, tray| d.child(self.controls(row, tray, cx)))
    }
}

impl Render for PinManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(style::canvas(cx))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keyboard));
        let body = if self.data.rows.is_empty() {
            body.child(div().flex_1().flex().flex_col().gap(px(9.)).items_center().justify_center()
                .child(Icon::new(IconName::Pin).size(px(30.)).text_color(cx.theme().muted_foreground))
                .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(label("还没有贴窗","No pins yet")))
                .child(div().text_size(px(12.)).text_color(cx.theme().muted_foreground)
                    .child(label("在截图或选文工具条中点图钉，把内容留在屏幕上。","Use the pin in a capture or selection toolbar to keep content on screen."))))
        } else {
            let mut list = div()
                .id("pins")
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(9.))
                .track_scroll(&self.scroll)
                .overflow_y_scroll();
            for row in &self.data.rows {
                list = list.child(self.card(row, cx));
            }
            body.child(list.vertical_scrollbar(&self.scroll))
        };
        body.child(
            div()
                .flex_shrink_0()
                .px(px(14.))
                .py(px(10.))
                .border_t_1()
                .border_color(style::edge(cx))
                .bg(style::paper(cx))
                .child(self.settings.clone()),
        )
    }
}
