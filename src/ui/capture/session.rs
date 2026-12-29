pub(super) mod context;
mod dragging;
mod hover;
mod live;
mod overlay;
mod refreshing;
mod selected;

use super::{Output, Submission, Viewport, image, selection::Drag, shortcuts::Shortcut};
use crate::platform::{WindowTarget, capture};
use crate::ui::editor::{Editor, Preset};
use context::{CaptureContext, Screen};
use dragging::Dragging;
use gpui::{prelude::*, *};
use live::Live;
use refreshing::Refreshing;
use selected::Selected;
use std::sync::Arc;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

enum Completion {
    Image(Submission),
    EditorOpened,
}

enum State {
    Hover,
    Dragging(Dragging),
    Selected(Selected),
    Preparing {
        selection: Selected,
        rect: Rect,
        pending: Option<Event>,
        _task: Task<()>,
    },
    Live(Live),
    Refreshing(Refreshing),
}

pub(super) struct CaptureSession {
    state: State,
    pub context: CaptureContext,
}

impl Global for CaptureSession {}

#[derive(Clone, Copy)]
pub(super) enum Event {
    Tool(&'static Preset),
    OpenEditor,
    Down(Pos, usize),
    Resize(Pos, ResizeEdge),
    Back(Pos),
    Move(Pos),
    Up(Pos),
    Action(Shortcut),
    Repeat(Shortcut),
    ReleaseLive,
}

impl CaptureSession {
    pub(super) fn start(cx: &mut App, complete: impl FnOnce(Submission, &mut App) + 'static) {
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
            let result = overlay::select(receiver, cx).await;
            cx.update(|cx| {
                cx.set_cursor_hide_mode(cursor_mode);
                let session = cx.remove_global::<Self>();
                for screen in session.context.screens {
                    cx.drop_image(screen.frame, None);
                }
                if let Some(submission) = result {
                    complete(submission, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn dispatch(event: Event, cx: &mut App) {
        let session = cx.global::<Self>();
        if session.confirming()
            && !matches!(event, Event::Back(_) | Event::Action(Shortcut::Cancel))
        {
            return;
        }
        match event {
            Event::Move(p) => {
                let track = match &session.state {
                    State::Hover | State::Dragging(_) | State::Live(_) => true,
                    State::Selected(selection) => selection.active_editor().is_none(),
                    State::Preparing { .. } | State::Refreshing(_) => false,
                };
                if !track || session.context.pointer == p {
                    return;
                }
            }
            Event::Up(_) if !matches!(session.state, State::Dragging(_) | State::Live(_)) => return,
            _ => {}
        }
        let next = cx.update_global::<Self, _>(|session, cx| {
            let context = &mut session.context;
            match event {
                Event::Down(p, _)
                | Event::Resize(p, _)
                | Event::Back(p)
                | Event::Move(p)
                | Event::Up(p) => context.pointer = p,
                _ => {}
            }
            let (selection, pending) = match &mut session.state {
                State::Hover => return hover::handle(event, context, cx),
                State::Dragging(drag) => return drag.handle(event, context, cx),
                State::Selected(selected) => return selected.handle(event, context, cx),
                State::Live(live) => return live.handle(event, context, cx),
                State::Preparing {
                    selection, pending, ..
                } => (Some(selection), pending),
                State::Refreshing(refresh) => (refresh.selection.as_mut(), &mut refresh.pending),
            };
            match event {
                Event::Action(Shortcut::Submit(_)) | Event::OpenEditor => {
                    if let Some(editor) = selection?.active_editor() {
                        editor.update(cx, |e, cx| e.pause_input(cx));
                    }
                    *pending = Some(event);
                }
                Event::Tool(_) => {
                    let selection = selection?;
                    if selection.editor.is_some() {
                        return selection.handle(event, context, cx);
                    }
                    *pending = Some(event);
                }
                Event::Back(_) => {
                    return Some(selection.map_or(State::Hover, |s| State::Selected(s.clone())));
                }
                Event::Action(Shortcut::Cancel) => {
                    context.cancel();
                    // Drop the pending task immediately, including any queued window request.
                    return Some(State::Hover);
                }
                _ => {}
            }
            None
        });
        if let Some(next) = next {
            Self::transition(next, cx);
        }
    }

    fn confirming(&self) -> bool {
        let pending = match &self.state {
            State::Preparing { pending, .. } => pending,
            State::Refreshing(refresh) => &refresh.pending,
            _ => return false,
        };
        matches!(
            pending,
            Some(Event::Action(Shortcut::Submit(_)) | Event::OpenEditor)
        )
    }

    pub(super) fn resizing(&self) -> Option<&Selected> {
        match &self.state {
            State::Dragging(drag) => drag.previous.as_ref(),
            State::Preparing { selection, .. } => Some(selection),
            State::Refreshing(refresh) if self.confirming() => refresh.selection.as_ref(),
            _ => None,
        }
    }

    fn resume(selection: Option<Selected>, pending: Option<Event>, cx: &mut App) {
        Self::transition(selection.map_or(State::Hover, State::Selected), cx);
        if let Some(event) = pending {
            Self::dispatch(event, cx);
        }
    }

    fn transition(next: State, cx: &mut App) {
        cx.global_mut::<Self>().state = next;
    }

    pub(super) fn preview(&self) -> Option<Rect> {
        match &self.state {
            State::Hover => self.context.hover(),
            State::Dragging(drag) => drag.bounds(),
            State::Preparing { rect, .. } => Some(*rect),
            State::Selected(selected) => Some(selected.rect),
            State::Live(live) => live
                .target(self.context.pointer)
                .map(|target| target.bounds),
            State::Refreshing(refresh) => refresh.selection.as_ref().map(|s| s.rect),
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
    pub(super) fn transparent_refresh(&self) -> bool {
        matches!(&self.state, State::Refreshing(r) if r.transparent)
    }
    pub(super) fn busy(&self) -> bool {
        matches!(self.state, State::Refreshing(_) | State::Preparing { .. })
    }
    pub(super) fn selected(&self) -> Option<&Selected> {
        // While confirmation is pending, show only the read-only preview.
        if self.confirming() {
            return None;
        }
        match &self.state {
            State::Selected(selected) => Some(selected),
            // Keep the tool strip available while composing the first editor image.
            State::Preparing { selection, .. } if selection.editor.is_none() => Some(selection),
            // Keep the same editor surface and its window-level mouse listeners until the swap.
            State::Refreshing(refresh) => refresh.selection.as_ref(),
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
