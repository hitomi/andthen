//! The media overlay is GPUI. Only the unadorned video plane belongs to the
//! platform decoder, avoiding a video-sized copy through the application loop.
use super::{command, label, menu_item, send, tool};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Selectable,
    menu::DropdownMenu,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

#[derive(Default, PartialEq)]
pub(crate) struct PlayerSnapshot {
    pub(crate) visible: bool,
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) path: String,
    pub(crate) issue: String,
    pub(crate) gallery: bool,
    pub(crate) recording: bool,
    pub(crate) favorite: bool,
    pub(crate) busy: bool,
    pub(crate) seconds: f64,
    pub(crate) duration: f64,
    pub(crate) playing: bool,
    pub(crate) muted: bool,
    pub(crate) looping: bool,
}

impl PlayerSnapshot {
    pub(super) fn attach(&mut self, section: &str) {
        if !self.visible {
            return;
        }
        let source = andthen_application::workspace::DesktopWorkspace::library()
            .and_then(|lib| lib.playback(self.id.parse().ok()?));
        let Some(display) = source else {
            *self = Self::default();
            return;
        };
        self.title = display.title;
        self.favorite = display.favorite;
        self.recording = display.source.recording;
        self.path = display.source.path;
        self.gallery = matches!(section, "library" | "favorites" | "images");
    }
}

pub(super) struct Player {
    data: PlayerSnapshot,
    #[cfg(target_os = "macos")]
    surface: Option<NativeView>,
    timeline: Entity<SliderState>,
    dragging: Option<f32>,
    focus: FocusHandle,
}

impl Player {
    pub(super) fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let timeline = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.1));
        cx.subscribe(&timeline, |s, _, event: &SliderEvent, cx| {
            match event {
                SliderEvent::Change(SliderValue::Single(value)) => s.dragging = Some(*value),
                SliderEvent::Release(SliderValue::Single(value)) => {
                    if s.dragging.take().is_some() && s.data.visible && s.data.duration > 0. {
                        send("player.seek", &s.data.id, &value.to_string());
                    }
                }
                _ => return,
            }
            cx.notify();
        })
        .detach();
        Self {
            data: PlayerSnapshot::default(),
            #[cfg(target_os = "macos")]
            surface: None,
            timeline,
            dragging: None,
            focus: cx.focus_handle(),
        }
    }

    pub(super) fn apply(&mut self, next: PlayerSnapshot, w: &mut Window, cx: &mut Context<Self>) {
        if next == self.data {
            return;
        }
        #[cfg(target_os = "macos")]
        if next.visible && self.surface.is_none() {
            self.surface = crate::platform::video_surface(w, cx);
            if let Some(surface) = &self.surface {
                surface.set_background(black(), cx);
            }
        }
        if next.id != self.data.id || next.duration != self.data.duration {
            self.dragging = None;
            self.timeline.update(cx, |slider, cx| {
                slider.set_max(next.duration.max(0.1) as f32, w, cx)
            });
        }
        if next.visible && next.gallery && !self.data.visible {
            w.focus(&self.focus, cx);
        }
        if self.dragging.is_none() && (next.id != self.data.id || next.seconds != self.data.seconds)
        {
            self.timeline.update(cx, |slider, cx| {
                slider.set_value(next.seconds.clamp(0., next.duration.max(0.)) as f32, w, cx)
            });
        }
        self.data = next;
        cx.notify();
    }

    fn keyboard(&mut self, key: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let id = &self.data.id;
        match key.keystroke.key.as_str() {
            "w" if key.keystroke.modifiers.platform => w.remove_window(),
            "escape" => send("player.close", id, ""),
            "space" => send("player.toggle", id, ""),
            "left" | "right" => {
                let delta = if key.keystroke.key.as_str() == "left" {
                    -5.
                } else {
                    5.
                };
                send("player.seek", id, &(self.data.seconds + delta).to_string());
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn stage(&self, cx: &Context<Self>) -> Div {
        let data = &self.data;
        let area = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(black())
            .text_color(white());
        #[cfg(target_os = "macos")]
        let missing = self.surface.is_none();
        #[cfg(windows)]
        let missing = false;
        if !data.issue.is_empty() || missing {
            let msg = if missing {
                label(
                    "无法显示视频，请用系统播放器打开",
                    "Video unavailable. Open with the system player.",
                )
                .to_owned()
            } else {
                data.issue.clone()
            };
            return area
                .flex_col()
                .p(px(14.))
                .gap(px(10.))
                .child(Icon::new(IconName::VideoOff).size(px(28.)))
                .child(div().text_size(px(12.)).child(msg))
                .child(
                    command(
                        "player.retry",
                        IconName::RotateCcw,
                        label("重试", "Retry"),
                        &data.id,
                    )
                    .disabled(data.busy),
                );
        }
        if data.duration <= 0. {
            return area.child(Spinner::new());
        }
        let id = data.id.clone();
        let controls = div()
            .id("video-gesture")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_center()
            .on_click(cx.listener(move |s, _, w, cx| {
                w.focus(&s.focus, cx);
                send("player.toggle", &id, "");
            }))
            .when(!data.playing, |d| {
                d.child(
                    div()
                        .flex()
                        .justify_center()
                        .items_center()
                        .rounded_full()
                        .size(px(50.))
                        .bg(black().opacity(0.56))
                        .child(Icon::new(IconName::Play).size(px(23.))),
                )
            });
        #[cfg(target_os = "macos")]
        let plane = self.surface.clone();
        #[cfg(windows)]
        let plane = crate::platform::video::plane();
        area.children(plane).child(controls)
    }
}

fn stamp(seconds: f64) -> String {
    let s = seconds.max(0.) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

impl Render for Player {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let d = &self.data;
        let theme = cx.theme();
        let live = d.duration > 0. && d.issue.is_empty();
        let action = |op, icon, title| command(op, icon, title, &d.id);
        let record = d.id.clone();
        let favorite = d.favorite;
        let title = div()
            .flex()
            .items_center()
            .gap(px(3.))
            .h(px(46.))
            .flex_shrink_0()
            .px(px(10.))
            .when(d.gallery, |row| {
                row.child(action(
                    "player.close",
                    IconName::X,
                    label("关闭视频", "Close video"),
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(d.title.clone()),
            )
            .when(d.busy, |row| row.child(Spinner::new()))
            .child(
                action("player.pin", IconName::Pin, label("贴屏", "Pin")).disabled(d.busy || !live),
            )
            .child(
                action(
                    "player.open",
                    IconName::ExternalLink,
                    label("打开视频", "Open video"),
                )
                .disabled(d.busy || !live),
            )
            .child(
                action(
                    "player.finder",
                    IconName::FolderOpen,
                    if cfg!(windows) {
                        label("在资源管理器中显示", "Show in Explorer")
                    } else {
                        label("在访达中显示", "Show in Finder")
                    },
                )
                .disabled(d.busy),
            )
            .when(d.recording, |row| {
                row.child(
                    action(
                        "player.relink",
                        IconName::Link2,
                        label("重新关联", "Relink recording"),
                    )
                    .disabled(d.busy),
                )
            })
            .child(
                tool(
                    "player.more",
                    IconName::Ellipsis,
                    label("更多操作", "More actions"),
                )
                .dropdown_menu(move |mut menu, _, _| {
                    let title = if favorite {
                        label("取消收藏", "Remove favorite")
                    } else {
                        label("收藏", "Favorite")
                    };
                    menu = menu
                        .item(menu_item(title, "star", &record, ""))
                        .item(menu_item(
                            label("显示详情", "Show info"),
                            "info",
                            &record,
                            "",
                        ));
                    menu.separator().item(menu_item(
                        label("删除…", "Delete…"),
                        "delete",
                        &record,
                        "",
                    ))
                }),
            );
        let toggle = if d.playing {
            action("player.toggle", IconName::Pause, label("暂停", "Pause"))
        } else {
            action("player.toggle", IconName::Play, label("播放", "Play"))
        };
        let audio = if d.muted {
            action(
                "player.mute",
                IconName::VolumeX,
                label("解除静音", "Unmute"),
            )
        } else {
            action("player.mute", IconName::Volume2, label("静音", "Mute"))
        };
        let time = stamp(self.dragging.map(f64::from).unwrap_or(d.seconds));
        let stamp_width = px(if d.duration >= 3600. { 56. } else { 36. });
        let controls = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(10.))
            .h(px(43.))
            .flex_shrink_0()
            .child(toggle.disabled(!live))
            .child(
                div()
                    .w(stamp_width)
                    .text_right()
                    .text_size(px(11.))
                    .child(time),
            )
            .child(
                div().flex_1().min_w_0().mx(px(5.)).child(
                    Slider::new(&self.timeline)
                        .accessibility_label(label("播放进度", "Playback position"))
                        .disabled(!live),
                ),
            )
            .child(
                div()
                    .w(stamp_width)
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(stamp(d.duration)),
            )
            .child(audio.disabled(!live))
            .child(
                action(
                    "player.loop",
                    IconName::Repeat,
                    label("循环播放", "Loop playback"),
                )
                .selected(d.looping)
                .disabled(!live),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(super::style::paper(cx))
            .when(!d.gallery, |v| v.rounded(px(13.)))
            .text_color(theme.foreground)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::keyboard))
            .child(title)
            .child(self.stage(cx))
            .child(controls)
            .child(
                div()
                    .mx(px(16.))
                    .mb(px(12.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(d.path.clone()),
            )
    }
}
