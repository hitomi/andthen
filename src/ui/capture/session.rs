pub(super) mod context;
mod dragging;
mod hover;
mod live;
mod overlay;
mod refreshing;
mod selected;

use super::{Viewport, selection::Drag, shortcuts::Shortcut};
use crate::platform::{WindowTarget, capture};
use ::image::RgbaImage;
use context::{CaptureContext, Screen};
use dragging::Dragging;
use gpui::{prelude::*, *};
use live::Live;
use refreshing::Refreshing;
use selected::Selected;
use std::sync::Arc;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

enum State {
    Hover,
    Dragging(Dragging),
    Selected(Selected),
    Live(Live),
    Refreshing(Refreshing),
}

pub(super) struct CaptureSession {
    state: State,
    pub context: CaptureContext,
}

impl Global for CaptureSession {}

pub(super) enum Event {
    Down(Pos, usize),
    Back(Pos),
    Move(Pos),
    Up(Pos),
    Action(Shortcut),
    Repeat(Shortcut),
    Release(Shortcut),
}

impl CaptureSession {
    pub(super) fn start(cx: &mut App) {
        if cx.has_global::<Self>() {
            return;
        }
        let (result, receiver) = async_channel::bounded(1);
        let cursor_mode = cx.cursor_hide_mode();
        cx.set_cursor_hide_mode(CursorHideMode::Never);
        cx.set_global(Self {
            state: State::Hover,
            context: CaptureContext::new(result),
        });
        cx.spawn(async move |cx| {
            let _image = overlay::select(receiver, cx).await;
            cx.update(|cx| {
                cx.set_cursor_hide_mode(cursor_mode);
                let session = cx.remove_global::<Self>();
                for screen in session.context.screens {
                    cx.drop_image(screen.frame, None);
                }
            });
        })
        .detach();
    }

    pub(super) fn dispatch(event: Event, cx: &mut App) {
        if let Event::Move(p) = event
            && cx.global::<Self>().context.pointer == p
        {
            return;
        }
        let next = cx.update_global::<Self, _>(|session, cx| {
            let context = &mut session.context;
            match event {
                Event::Down(p, _) | Event::Back(p) | Event::Move(p) | Event::Up(p) => {
                    context.pointer = p
                }
                _ => {}
            }
            match &mut session.state {
                State::Hover => hover::handle(event, context, cx),
                State::Dragging(drag) => drag.handle(event, context),
                State::Selected(selected) => selected.handle(event, context, cx),
                State::Live(live) => live.handle(event, context, cx),
                State::Refreshing(refresh) => refresh.handle(event, context),
            }
        });
        if let Some(next) = next {
            Self::transition(next, cx);
        }
    }

    fn transition(next: State, cx: &mut App) {
        cx.global_mut::<Self>().state = next;
    }

    pub(super) fn preview(&self) -> Option<Rect> {
        match &self.state {
            State::Hover => self.context.hover(),
            State::Dragging(drag) => drag.bounds(),
            State::Selected(selected) => Some(selected.rect),
            State::Live(live) => live
                .target(self.context.pointer)
                .map(|target| target.bounds),
            State::Refreshing(refresh) => refresh.selection.map(|s| s.rect),
        }
    }

    #[cfg(windows)]
    pub(super) fn screen_preview(&self, index: usize) -> (Option<Rect>, Option<Pos>) {
        let bounds = self.context.screens[index].bounds;
        let rect = self.preview().filter(|r| r.intersects(&bounds));
        let pointer = self.context.pointer;
        let camera =
            (self.is_live() && rect.is_some() && bounds.contains(&pointer)).then_some(pointer);
        (rect, camera)
    }

    pub(super) fn window_preview(&self) -> bool {
        self.is_live() || (matches!(self.state, State::Hover) && !self.context.display_mode)
    }

    pub(super) fn is_live(&self) -> bool {
        matches!(self.state, State::Live(_))
    }
    pub(super) fn refreezing(&self) -> bool {
        matches!(&self.state, State::Refreshing(r) if r.transparent)
    }
    pub(super) fn selected(&self) -> Option<&Selected> {
        match &self.state {
            State::Selected(selected) => Some(selected),
            _ => None,
        }
    }

    pub(super) fn cursor(&self) -> CursorStyle {
        match &self.state {
            State::Dragging(drag) => drag.drag.cursor(true),
            State::Selected(selected) => {
                let p = self.context.pointer;
                Drag::begin(selected.rect, p, self.context.ui_scale_at(p)).cursor(false)
            }
            _ => CursorStyle::Crosshair,
        }
    }
}
