use crate::platform::video::Player;
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Selectable, Sizable,
    button::{Button, ButtonVariants},
    native_menu::NativeMenu,
    slider::{Slider, SliderEvent, SliderState},
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use std::{
    path::Path,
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

pub(crate) struct Video {
    size: Option<Size<Pixels>>,
    surface: Option<WindowCompositionSurface>,
    #[cfg(target_os = "macos")]
    refresh: Option<Task<()>>,
    player: Option<Player>,
    playback: Playback,
    muted: bool,
    looping: bool,
    slider: Entity<SliderState>,
    scrubbing: bool,
    seeking: Option<(f64, Instant)>,
}

pub(crate) struct VideoSize(pub Size<Pixels>);
impl EventEmitter<VideoSize> for Video {}

impl Video {
    pub fn new(path: &Path, cx: &mut Context<Self>) -> Self {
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
            size: None,
            surface: None,
            #[cfg(target_os = "macos")]
            refresh: None,
            player: Player::open(path).ok(),
            playback: Playback::Playing,
            muted: false,
            looping: false,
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

    pub fn set_folded(&mut self, folded: bool) {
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
                self.muted,
                Box::new(VideoAction::Mute),
            )
            .menu_with_check(
                t!("video.loop").into_owned(),
                self.looping,
                Box::new(VideoAction::Loop),
            )
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        if self.playback == Playback::Suspended {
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
                cx.emit(VideoSize(size));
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
            if self.looping {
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
        radius: f32,
        opacity: f32,
    ) -> anyhow::Result<()> {
        let Some(surface) = &self.surface else {
            return Ok(());
        };
        let host = surface.platform_surface()?;
        host.set_bounds(bounds)?;
        host.set_visible(self.player.is_some() && self.size.is_some())?;
        if let Some(player) = &self.player {
            player.layout(bounds.size, radius, opacity)?;
        }
        Ok(())
    }

    pub fn view(
        &mut self,
        folded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl FnOnce(Pixels, f32) -> Div + use<> {
        if self.surface.is_none() && self.mount(window, cx).is_err() {
            self.player = None;
        }
        let body = div()
            .size_full()
            .on_action(cx.listener(Self::action))
            .on_key_down(cx.listener(|video, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "space" && !e.is_held && !e.keystroke.modifiers.modified() {
                    video.toggle_play(cx);
                    cx.stop_propagation();
                }
            }));
        let controls = self.controls(folded, window, cx);
        let video = cx.entity();
        move |radius, opacity| {
            // Place the video on the base plane during prepaint. Deferred controls paint above it.
            let surface = canvas(
                move |bounds, window, cx| {
                    let scale = window.scale_factor();
                    if video
                        .read(cx)
                        .layout(
                            bounds.to_device_pixels(scale),
                            radius.as_f32() * scale,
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

    fn controls(&mut self, folded: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        // Keep a GPUI hitbox over the native view even when the controls fade out.
        let surface = div()
            .absolute()
            .inset_0()
            .group("video")
            .on_mouse_move(|_, _, _| {});
        if folded {
            return surface;
        }
        let loading = self.size.is_none();
        if self.player.is_some()
            && (self.playback == Playback::Playing || self.seeking.is_some() || loading)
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
                .text_sm()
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
        let volume = if self.muted {
            IconName::VolumeX
        } else {
            IconName::Volume2
        };
        let mute = if self.muted {
            t!("video.unmute")
        } else {
            t!("video.mute")
        };
        div()
            .absolute()
            .bottom(px(8.))
            .left(px(8.))
            .right(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(cx.theme().background.opacity(0.95))
            .when(
                self.playback == Playback::Playing && !self.scrubbing,
                |bar| bar.opacity(0.).group_hover("video", |bar| bar.opacity(1.)),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(control("play", play, self.play_label(), VideoAction::Play))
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
                        .text_xs()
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
                ))
            })
            .when(width > px(130.), |bar| {
                bar.child(
                    control(
                        "loop",
                        IconName::Repeat,
                        t!("video.loop").into_owned(),
                        VideoAction::Loop,
                    )
                    .selected(self.looping),
                )
            })
    }

    fn action(&mut self, action: &VideoAction, _: &mut Window, cx: &mut Context<Self>) {
        match action {
            VideoAction::Play => return self.toggle_play(cx),
            VideoAction::Mute => {
                self.muted = !self.muted;
                if let Some(player) = &self.player {
                    player.set_muted(self.muted);
                }
            }
            VideoAction::Loop => self.looping = !self.looping,
        }
        cx.notify();
    }
}

impl Render for Video {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.view(false, window, cx)(px(0.), 1.)
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn control(id: &'static str, icon: IconName, label: String, action: VideoAction) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(Icon::new(icon).size(px(15.)))
        .accessibility_label(label.clone())
        .tooltip(label)
        .on_click(move |_, window, cx| window.dispatch_action(Box::new(action), cx))
}
