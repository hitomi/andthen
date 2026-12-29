use super::{Content, Panel, Viewfinder};
use crate::{
    platform,
    recording::{Recording, Region},
    ui::components::toolbar,
};
use gpui::{prelude::*, *};
use gpui_component::button::ButtonVariants;
use gpui_kit_assets::IconName;
use rust_i18n::t;
use std::time::{Duration, Instant};

pub(super) enum Video {
    Starting { _task: Task<()> },
    Recording(Recording, Instant),
    Stopping(u64),
}

impl Viewfinder {
    fn recording_region(&self) -> Option<(u64, Region)> {
        let screen = self.screen();
        let rect = self.region();
        if rect.intersect(&screen.bounds) != rect {
            return None;
        }
        let origin = rect.origin - screen.bounds.origin;
        let start = origin.map(|p| (f32::from(p) * screen.density).ceil() as u32);
        let end = (rect.bottom_right() - screen.bounds.origin)
            .map(|p| (f32::from(p) * screen.density).floor() as u32);
        // Trim an odd final row or column for H.264, never extend the selection.
        let region = Region {
            x: start.x,
            y: start.y,
            width: end.x.saturating_sub(start.x) & !1,
            height: end.y.saturating_sub(start.y) & !1,
        };
        (region.width > 0 && region.height > 0).then_some((screen.id.into(), region))
    }

    pub(super) fn record(&mut self, cx: &mut Context<Self>) {
        if self.video.is_some() {
            return;
        }
        let Some((display, region)) = self.recording_region() else {
            cx.defer(|_| platform::show_warning(&t!("capture.recording_region")));
            return;
        };
        let start = (self.callbacks.video)(display, region, cx);
        let task = cx.spawn(async move |this, cx| {
            let recording = match start.await {
                Ok(recording) => recording,
                Err(error) => {
                    let _ = this.update(cx, Self::clear_video);
                    return platform::show_warning(&t!(
                        "capture.recording_failed",
                        error = format!("{error:#}")
                    ));
                }
            };

            let finished = recording.finished();
            let _ = this.update(cx, |finder, cx| {
                finder.video = Some(Video::Recording(recording, Instant::now()));
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let _ = finished.await;
                    let _ = this.update(cx, Self::clear_video);
                })
                .detach();
            });
        });
        self.video = Some(Video::Starting { _task: task });
        cx.notify();
    }

    fn clear_video(&mut self, cx: &mut Context<Self>) {
        self.video = None;
        cx.notify();
    }

    pub(super) fn stop_video(&mut self, cx: &mut Context<Self>) {
        match &self.video {
            Some(Video::Starting { .. }) => self.clear_video(cx),
            Some(Video::Recording(recording, start)) => {
                recording.stop();
                self.video = Some(Video::Stopping(start.elapsed().as_secs()));
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Panel {
    pub(super) fn tick(&self, start: Instant, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let active = this.update(cx, |panel, cx| {
                    if panel.content != Content::Recording(start) {
                        return false;
                    }
                    cx.notify();
                    true
                });
                if !matches!(active, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn recording_controls(&self, bar: Div) -> Div {
        let finder = self.finder.clone();
        let (time, title) = match self.content {
            Content::Starting => (0, t!("global.cancel")),
            Content::Recording(start) => (start.elapsed().as_secs(), t!("capture.stop_recording")),
            Content::Stopping(seconds) => (seconds, t!("capture.stop_recording")),
            _ => unreachable!(),
        };
        bar.child(
            div()
                .flex_1()
                .text_center()
                .child(format!("{:02}:{:02}", time / 60, time % 60)),
        )
        .child(
            toolbar::button("stop-recording", title.into_owned())
                .danger()
                .rounded_full()
                .icon(IconName::Square)
                .loading(matches!(self.content, Content::Stopping(_)))
                .on_click(move |_, _, cx| finder.update(cx, Viewfinder::stop_video)),
        )
    }
}
