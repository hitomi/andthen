use super::{Mode, Output, Panel, Viewfinder, image::Area};
use crate::{
    preferences::Preferences,
    ui::{components::toolbar, warn},
};
use ::image::RgbaImage;
use async_io::Timer;
use futures_util::{FutureExt, select_biased};
use gpui::{prelude::*, *};
use gpui_component::{ActiveTheme, Disableable, button::ButtonVariants};
use gpui_kit_assets::IconName;
use image_processing::stitch::{Step, Stitch};
use rust_i18n::t;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) struct Scroll {
    pub progress: Progress,
    action: async_channel::Sender<Action>,
    result: Task<Option<RgbaImage>>,
}

#[derive(Clone, Copy)]
enum Action {
    Undo,
    Resume,
    DisplayChanged,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Status {
    #[default]
    Active,
    Missed,
    Paused,
    Stopped,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Progress {
    height: u32,
    undo: bool,
    status: Status,
}

fn append(
    stitch: &mut Option<Stitch>,
    frame: Option<RgbaImage>,
) -> Result<Step, (Status, &'static str)> {
    let frame = frame.ok_or((Status::Paused, "capture.scroll_interrupted"))?;
    if let Some(image) = stitch {
        return image.push(&frame).map_err(|error| match error {
            ::image::ImageError::Parameter(_) => {
                (Status::Stopped, "capture.scroll_display_changed")
            }
            _ => (Status::Stopped, "capture.scroll_limit"),
        });
    }
    *stitch = Some(Stitch::new(&frame).map_err(|_| (Status::Stopped, "capture.scroll_limit"))?);
    Ok(Step::Unchanged)
}

impl Scroll {
    pub(super) fn display_changed(&self, cx: &App) {
        if self.progress.status != Status::Stopped {
            let _ = self.action.try_send(Action::DisplayChanged);
            warn(&t!("capture.scroll_display_changed"), cx);
        }
    }
}

impl Viewfinder {
    pub(super) fn start_scroll(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.mode, Mode::Idle) {
            return;
        }
        let interval =
            Duration::from_millis(cx.global::<Preferences>().screenshots.scroll_interval_ms);
        let area = Arc::new(Area::new(&self.screens, self.region()));
        let (action, actions) = async_channel::unbounded();
        let result = cx.spawn(async move |this, cx| {
            let mut stitch: Option<Stitch> = None;
            let mut status = Status::Active;
            let mut next_capture = Instant::now();
            let mut finish = false;
            loop {
                if let Some(image) = &mut stitch {
                    let progress = Progress {
                        height: image.dimensions().1,
                        undo: image.can_undo(),
                        status,
                    };
                    if !actions.is_closed() {
                        let _ = this.update(cx, |finder, cx| {
                            if let Mode::Scrolling(scroll) = &mut finder.mode
                                && scroll.progress != progress
                            {
                                scroll.progress = progress;
                                cx.notify();
                            }
                        });
                    }

                    // Pace from the previous start. Slow captures never queue up.
                    let paused = matches!(status, Status::Paused | Status::Stopped);
                    let tick = if paused {
                        Timer::never()
                    } else {
                        Timer::at(next_capture)
                    };
                    select_biased! {
                        action = actions.recv().fuse() => match action {
                            Ok(Action::DisplayChanged) => {
                                status = Status::Stopped;
                                continue;
                            }
                            Ok(_) if status == Status::Stopped => continue,
                            Ok(Action::Undo) => {
                                if image.undo() {
                                    status = Status::Paused;
                                }
                                continue;
                            }
                            Ok(Action::Resume) => {}
                            Err(_) if paused => break,
                            Err(_) => finish = true,
                        },
                        _ = tick.fuse() => {}
                    }
                }
                next_capture = Instant::now() + interval;
                let frames = area.capture(cx).await;
                // A display change or undo during capture invalidates this sample.
                if stitch.is_some() && !actions.is_empty() {
                    continue;
                }
                let source = area.clone();
                let (next, step) = cx
                    .background_spawn(async move {
                        let frame = frames.and_then(|frames| source.compose(frames));
                        let step = append(&mut stitch, frame);
                        (stitch, step)
                    })
                    .await;
                stitch = next;
                if stitch.is_none() {
                    let _ = this.update(cx, Self::idle);
                    cx.update(|cx| warn(&t!("capture.scroll_failed"), cx));
                    return None;
                }
                if finish {
                    if !matches!(step, Ok(Step::Extended | Step::Unchanged)) {
                        cx.update(|cx| warn(&t!("capture.scroll_partial"), cx));
                    }
                    break;
                }
                status = match step {
                    Ok(Step::Extended | Step::Unchanged) => Status::Active,
                    Ok(Step::NoMatch) => Status::Missed,
                    Err((status, reason)) => {
                        cx.update(|cx| warn(&t!(reason), cx));
                        status
                    }
                };
            }
            cx.background_spawn(async move { stitch.map(Stitch::finish) })
                .await
        });
        self.mode = Mode::Scrolling(Scroll {
            progress: Progress::default(),
            action,
            result,
        });
        cx.notify();
    }

    fn finish_scroll(&mut self, cx: &mut Context<Self>) {
        if let Mode::Scrolling(scroll) = &mut self.mode {
            // Closing drains pending edits, then takes a final frame unless paused.
            // Submit now so copy order follows the click, not the last capture.
            scroll.action.close();
            let result = std::mem::replace(&mut scroll.result, Task::ready(None));
            self.idle(cx);
            (self.callbacks.image)((Output::Confirm, result), cx);
        }
    }
}

impl Panel {
    pub(super) fn scroll_controls(&self, bar: Div, progress: Progress, cx: &App) -> Div {
        let cancel = self.finder.clone();
        let Mode::Scrolling(scroll) = &self.finder.read(cx).mode else {
            return bar;
        };
        let adjust = scroll.action.clone();
        let finish = self.finder.clone();
        let paused = progress.status == Status::Paused;
        let missed = progress.status == Status::Missed;
        let (icon, title, action) = if paused {
            (IconName::Play, t!("capture.scroll_resume"), Action::Resume)
        } else {
            (IconName::Undo2, t!("editor.undo"), Action::Undo)
        };
        bar.child(
            toolbar::button("cancel-scroll", t!("global.cancel").into_owned())
                .ghost()
                .icon(IconName::X)
                .on_click(move |_, _, cx| cancel.update(cx, Viewfinder::idle)),
        )
        .child(
            div()
                .flex_1()
                .text_center()
                .child(if missed {
                    t!("capture.scroll_back").into_owned()
                } else if progress.height == 0 {
                    "…".to_owned()
                } else {
                    format!("{} px", progress.height)
                })
                .when(missed, |label| label.text_color(cx.theme().danger)),
        )
        .child(
            toolbar::button("scroll-undo", title.into_owned())
                .ghost()
                .icon(icon)
                .disabled(progress.status == Status::Stopped || (!paused && !progress.undo))
                .on_click(move |_, _, _| {
                    let _ = adjust.try_send(action);
                }),
        )
        .child(
            toolbar::button("finish-scroll", t!("capture.confirm").into_owned())
                .primary()
                .rounded_full()
                .icon(IconName::Check)
                .disabled(progress.height == 0)
                .on_click(move |_, _, cx| finish.update(cx, Viewfinder::finish_scroll)),
        )
    }
}
