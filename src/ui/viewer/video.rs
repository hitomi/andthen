use super::ViewerSize;
use crate::{
    keymap::Keymap,
    platform::video::Player,
    ui::{
        components::icon_button,
        theme::{self, Typography, overlay},
    },
};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Selectable,
    native_menu::NativeMenu,
    slider::{Slider, SliderEvent, SliderState},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Action, Clone, Copy, PartialEq)]
#[action(namespace = video, no_json)]
enum VideoAction {
    Play,
    Mute,
    Loop,
}

#[derive(Clone, Copy, PartialEq)]
enum Playback {
    Playing,
    Paused,
    Suspended,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct VideoOptions {
    pub autoplay: bool,
    pub muted: bool,
    pub looping: bool,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            autoplay: true,
            muted: false,
            looping: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Presentation {
    Library,
    Pin,
    Tile,
}

pub struct Video {
    #[cfg(target_os = "macos")]
    snapshot: Option<Task<()>>,
    #[cfg(target_os = "macos")]
    snapshot_attempts: u8,
    #[cfg(target_os = "macos")]
    still: Option<std::sync::Arc<RenderImage>>,
    size: Option<Size<Pixels>>,
    surface: Option<WindowCompositionSurface>,
    #[cfg(target_os = "macos")]
    refresh: Option<Task<()>>,
    player: Option<Player>,
    playback: Playback,
    path: PathBuf,
    options: VideoOptions,
    focus: FocusHandle,
    slider: Entity<SliderState>,
    scrubbing: bool,
    seeking: Option<(f64, Instant)>,
}

impl EventEmitter<ViewerSize> for Video {}

impl Video {
    pub fn new(path: &Path, options: VideoOptions, visible: bool, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().max(1.).step(0.001));
        cx.subscribe(&slider, |video, _, event, cx| {
            match event {
                SliderEvent::Change(_) => video.scrubbing = true,
                SliderEvent::Release(value) => {
                    video.scrubbing = false;
                    if let Some(player) = &video.player {
                        video.seek(value.end() as f64 * player.duration());
                    }
                }
            }
            cx.notify();
        })
        .detach();
        Self {
            #[cfg(target_os = "macos")]
            snapshot: None,
            #[cfg(target_os = "macos")]
            snapshot_attempts: 0,
            #[cfg(target_os = "macos")]
            still: None,
            size: None,
            surface: None,
            #[cfg(target_os = "macos")]
            refresh: None,
            player: Player::open(path, options.muted, visible && options.autoplay).ok(),
            playback: if !options.autoplay {
                Playback::Paused
            } else if visible {
                Playback::Playing
            } else {
                Playback::Suspended
            },
            path: path.to_owned(),
            options,
            focus: cx.focus_handle(),
            slider,
            scrubbing: false,
            seeking: None,
        }
    }

    fn seek(&mut self, seconds: f64) {
        if let Some(player) = &self.player {
            player.seek(seconds);
            self.seeking = Some((seconds, Instant::now()));
        }
    }

    // Playback and the native surface belong to one window.
    pub(super) fn source(&self) -> (PathBuf, VideoOptions) {
        (self.path.clone(), self.options)
    }

    pub fn toggle_play(&mut self, cx: &mut Context<Self>) {
        let Some(player) = &self.player else { return };
        match self.playback {
            Playback::Playing => self.set_playback(Playback::Paused),
            Playback::Paused => {
                if player.duration() > 0. && player.position() >= player.duration() {
                    self.seek(0.);
                }
                self.set_playback(Playback::Playing);
            }
            Playback::Suspended => return,
        }
        cx.notify();
    }

    fn set_playback(&mut self, playback: Playback) {
        self.playback = playback;
        if let Some(player) = &self.player {
            player.set_playing(playback == Playback::Playing);
        }
    }

    pub fn set_suspended(&mut self, folded: bool) {
        match (folded, self.playback) {
            (true, Playback::Playing) => self.set_playback(Playback::Suspended),
            (false, Playback::Suspended) => self.set_playback(Playback::Playing),
            _ => {}
        }
    }

    fn play_label(&self) -> String {
        if self.playback == Playback::Playing {
            t!("video.pause")
        } else {
            t!("video.play")
        }
        .into_owned()
    }

    pub fn menu(&self, menu: NativeMenu) -> NativeMenu {
        if self.player.is_none() {
            return menu;
        }
        menu.menu(self.play_label(), Box::new(VideoAction::Play))
            .menu_with_check(
                t!("video.mute").into_owned(),
                self.options.muted,
                Box::new(VideoAction::Mute),
            )
            .menu_with_check(
                t!("video.loop").into_owned(),
                self.options.looping,
                Box::new(VideoAction::Loop),
            )
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        if self.playback == Playback::Suspended && self.size.is_some() {
            return Ok(());
        }
        let Some(player) = &mut self.player else {
            return Ok(());
        };
        let size = player.update()?;
        let position = player.position();
        let duration = player.duration();
        if let Some(size) = size {
            if self.size != Some(size) {
                self.size = Some(size);
                cx.emit(ViewerSize(size));
            }
            if self.seeking.is_some_and(|(target, _)| {
                (position - target).abs() < 0.1
                    || (self.playback == Playback::Playing && position < duration)
            }) {
                self.seeking = None;
            }
        }

        // A paused seek may land on the same frame. Don't keep polling it indefinitely.
        if self
            .seeking
            .is_some_and(|(_, start)| start.elapsed() > Duration::from_secs(2))
        {
            self.seeking = None;
        }
        if self.playback == Playback::Playing
            && self.seeking.is_none()
            && duration > 0.
            && position >= duration
        {
            anyhow::ensure!(self.size.is_some(), "Playback ended without a video frame");
            if self.options.looping {
                player.seek(0.);
                self.seeking = Some((0., Instant::now()));
                player.set_playing(true);
            } else {
                self.set_playback(Playback::Paused);
            }
        }
        if !self.scrubbing && self.seeking.is_none() && duration > 0. {
            let fraction = (position / duration).clamp(0., 1.) as f32;
            if self.slider.read(cx).value().end() != fraction {
                self.slider
                    .update(cx, |state, cx| state.set_value(fraction, window, cx));
            }
        }
        Ok(())
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tick(window, cx).is_err() {
            self.player = None;
        }
        cx.notify();
    }

    fn mount(&mut self, window: &Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let Some(player) = &mut self.player else {
            return Ok(());
        };
        let composition = window.enable_window_composition()?;
        let surface = composition.create_native_surface()?;
        let id = surface.id();
        cx.on_release_in(window, move |_, window, _| {
            let _ = window
                .enable_window_composition()
                .and_then(|c| c.remove_surface(id));
        })
        .detach();
        surface.platform_surface()?.set_visible(false)?;
        player.attach(&surface)?;
        self.surface = Some(surface);
        Ok(())
    }

    fn layout(
        &self,
        bounds: Bounds<DevicePixels>,
        corners: Corners<f32>,
        opacity: f32,
    ) -> anyhow::Result<()> {
        let Some(surface) = &self.surface else {
            return Ok(());
        };
        let host = surface.platform_surface()?;
        host.set_bounds(bounds)?;
        host.set_visible(self.player.is_some() && self.size.is_some())?;
        if let Some(player) = &self.player {
            player.layout(bounds.size, corners, opacity)?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn update_still(&mut self, folded: bool, cx: &mut Context<Self>) {
        if !folded {
            self.snapshot = None;
            self.snapshot_attempts = 0;
            if let Some(frame) = self.still.take() {
                cx.drop_image(frame, None);
            }
        } else if self.size.is_some()
            && self.still.is_none()
            && self.snapshot.is_none()
            && self.snapshot_attempts < 2
            && let Some(frame) = self
                .player
                .as_ref()
                .and_then(|player| player.snapshot(self.snapshot_attempts == 0))
        {
            self.snapshot_attempts += 1;
            self.snapshot = Some(cx.spawn(async move |video, cx| {
                let frame = frame.await;
                video
                    .update(cx, |video, cx| {
                        video.snapshot = None;
                        video.still = frame.map(|frame| {
                            std::sync::Arc::new(RenderImage::new([image::Frame::new(frame)]))
                        });
                        cx.notify();
                    })
                    .ok();
            }));
        }
    }

    pub(super) fn view(
        &mut self,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl FnOnce(Corners<Pixels>, f32) -> Div + use<> {
        let folded = presentation == Presentation::Tile;
        #[cfg(target_os = "macos")]
        self.update_still(folded, cx);
        if self.surface.is_none() && self.mount(window, cx).is_err() {
            self.player = None;
        }
        let body = div().size_full().when(!folded, |d| {
            d.on_action(cx.listener(Self::action))
                .on_key_down(cx.listener(|video, e: &KeyDownEvent, window, cx| {
                    let action = match Keymap::action("video", &e.keystroke, cx) {
                        Some("toggle-play") => VideoAction::Play,
                        Some("mute") => VideoAction::Mute,
                        Some("loop") => VideoAction::Loop,
                        _ => return,
                    };
                    cx.stop_propagation();
                    if !e.is_held {
                        video.action(&action, window, cx);
                    }
                }))
        });
        let controls = self.controls(presentation, window, cx);
        #[cfg(target_os = "macos")]
        let still = self.still.clone();
        #[cfg(target_os = "macos")]
        if still.is_some()
            && let Some(host) = self
                .surface
                .as_ref()
                .and_then(|s| s.platform_surface().ok())
        {
            let _ = host.set_visible(false);
        }
        let video = cx.entity();
        let natural = self.size.filter(|_| !folded);
        move |corners, opacity| {
            #[cfg(target_os = "macos")]
            if let Some(frame) = still {
                return body.child(super::image::paint_cover(frame, None, corners));
            }
            // Place the video on the base plane during prepaint. Deferred controls paint above it.
            let surface = canvas(
                move |bounds, window, cx| {
                    let scale = window.scale_factor();
                    let bounds = natural.map_or(bounds, |size| {
                        ObjectFit::Contain.get_bounds(bounds, size.to_device_pixels(1.))
                    });
                    if video
                        .read(cx)
                        .layout(
                            bounds.to_device_pixels(scale),
                            corners.map(|radius| radius.as_f32() * scale),
                            opacity,
                        )
                        .is_err()
                    {
                        video.update(cx, |video, cx| {
                            if video.player.take().is_some() {
                                cx.notify();
                            }
                        });
                    }
                },
                |_, _, _, _| (),
            )
            .absolute()
            .size_full();
            body.child(surface)
                .child(deferred(controls.opacity(opacity)))
        }
    }

    fn controls(
        &mut self,
        presentation: Presentation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // Keep a GPUI hitbox over the native view even when the controls fade out.
        let surface = div()
            .absolute()
            .inset_0()
            .group("video")
            .on_mouse_move(|_, _, _| {});
        let surface = surface.when(presentation == Presentation::Library, |surface| {
            surface.on_mouse_down(
                MouseButton::Left,
                cx.listener(|video, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 && !e.modifiers.control {
                        video.toggle_play(cx);
                        cx.stop_propagation();
                    }
                }),
            )
        });
        let loading = self.size.is_none();
        if self.player.is_some()
            && (loading
                || (presentation != Presentation::Tile
                    && (self.playback == Playback::Playing || self.seeking.is_some())))
        {
            #[cfg(windows)]
            cx.on_next_frame(window, Self::refresh);
            // AVPlayerLayer presents independently. Only poll progress and playback state.
            #[cfg(target_os = "macos")]
            if self.refresh.is_none() {
                self.refresh = Some(cx.spawn_in(window, async move |video, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    let _ = video.update_in(cx, |video, window, cx| {
                        video.refresh = None;
                        video.refresh(window, cx);
                    });
                }));
            }
        }
        if presentation == Presentation::Tile {
            return surface;
        }
        let Some(player) = self.player.as_ref().filter(|_| !loading) else {
            let message = if self.player.is_some() {
                t!("video.loading")
            } else {
                t!("video.error")
            };
            return surface
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().background)
                .text_color(cx.theme().muted_foreground)
                .type_style(theme::BODY)
                .child(message.into_owned());
        };
        let position = player.position();
        let duration = player.duration();
        let video = cx.entity();
        surface.child(container_query(move |size, _, cx| {
            video
                .read(cx)
                .control_bar(size.width, position, duration, cx)
        }))
    }

    fn control_bar(&self, width: Pixels, position: f64, duration: f64, cx: &App) -> Div {
        let play = if self.playback == Playback::Playing {
            IconName::Pause
        } else {
            IconName::Play
        };
        let volume = if self.options.muted {
            IconName::VolumeX
        } else {
            IconName::Volume2
        };
        let mute = if self.options.muted {
            t!("video.unmute")
        } else {
            t!("video.mute")
        };
        let space = cx.theme().spacing_tokens();
        div()
            .absolute()
            .bottom(space.sm)
            .left(space.sm)
            .right(theme::PIN_GRIP_SIZE)
            .flex()
            .items_center()
            .justify_center()
            .gap(space.xs)
            .p(space.xs)
            .rounded(cx.theme().radius_tokens().lg)
            .bg(overlay::video_bar(cx))
            .when(
                self.playback == Playback::Playing && !self.scrubbing,
                |bar| bar.opacity(0.).group_hover("video", |bar| bar.opacity(1.)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(control(
                "toggle-play",
                play,
                self.play_label(),
                VideoAction::Play,
                cx,
            ))
            .when(width > px(210.), |bar| {
                bar.child(
                    div().flex_1().min_w_0().child(
                        Slider::new(&self.slider)
                            .disabled(duration <= 0.)
                            .accessibility_label(t!("video.seek").into_owned()),
                    ),
                )
            })
            .when(width > px(350.), |bar| {
                bar.child(
                    div()
                        .type_style(theme::CAPTION)
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{} / {}", clock(position), clock(duration))),
                )
            })
            .when(width > px(100.), |bar| {
                bar.child(control(
                    "mute",
                    volume,
                    mute.into_owned(),
                    VideoAction::Mute,
                    cx,
                ))
            })
            .when(width > px(130.), |bar| {
                bar.child(
                    control(
                        "loop",
                        IconName::Repeat,
                        t!("video.loop").into_owned(),
                        VideoAction::Loop,
                        cx,
                    )
                    .selected(self.options.looping),
                )
            })
    }

    fn action(&mut self, action: &VideoAction, _: &mut Window, cx: &mut Context<Self>) {
        match action {
            VideoAction::Play => return self.toggle_play(cx),
            VideoAction::Mute => {
                self.options.muted = !self.options.muted;
                if let Some(player) = &self.player {
                    player.set_muted(self.options.muted);
                }
            }
            VideoAction::Loop => self.options.looping = !self.options.looping,
        }
        cx.notify();
    }
}

impl Render for Video {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.surface.is_none() {
            window.focus(&self.focus, cx);
        }
        self.view(Presentation::Library, window, cx)(Corners::default(), 1.)
            .track_focus(&self.focus)
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn control(
    id: &'static str,
    icon: IconName,
    label: String,
    action: VideoAction,
    cx: &App,
) -> impl IntoElement + Selectable + use<> {
    icon_button(
        id,
        icon,
        crate::ui::components::shortcut_hint(label, "video", id, cx),
        move |_, window, cx| window.dispatch_action(Box::new(action), cx),
    )
}
