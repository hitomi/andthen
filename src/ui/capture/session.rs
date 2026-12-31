pub(super) mod context;
mod dragging;
mod hover;
mod live;
mod loupe;
mod overlay;
mod refreshing;
mod selected;

use super::screen::{self, Screen};
use super::{Callbacks, Output, Submission, Viewport, image, selection::Drag, shortcuts::Shortcut};
use crate::platform::{WindowTarget, capture};
use crate::ui::{
    components::floating_window::FloatingWindow,
    editor::{Editor, Preset},
};
use context::CaptureContext;
use dragging::Dragging;
use gpui::{prelude::*, *};
use live::Live;
use refreshing::Refreshing;
use selected::Selected;

type Rect = Bounds<Pixels>;
type Pos = Point<Pixels>;

enum Completion {
    Image(Submission),
    EditorOpened,
    Viewfinder(Selected),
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
    loupe: loupe::Loupe,
    pub(super) toolbar: Entity<FloatingWindow>,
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
    pub(super) fn open_viewfinder(&self) {
        if let Some(selection) = self.selected() {
            let _ = self
                .context
                .result
                .try_send(Completion::Viewfinder(selection.clone()));
        }
    }

    pub(super) fn start(cx: &mut App, callbacks: Callbacks) {
        if cx.has_global::<Self>() {
            return;
        }
        let (result, receiver) = async_channel::bounded(1);
        let cursor_mode = cx.cursor_hide_mode();
        cx.set_cursor_hide_mode(CursorHideMode::Never);
        let toolbar = cx.new(|_| FloatingWindow::default());
        cx.set_global(Self {
            toolbar,
            state: State::Hover,
            context: CaptureContext::new(result),
            loupe: Default::default(),
        });
        cx.spawn(async move |cx| {
            let result = overlay::select(receiver, cx).await;
            let screens = cx.update(|cx| {
                cx.set_cursor_hide_mode(cursor_mode);
                let screens = cx.remove_global::<Self>().context.screens;
                for screen in &screens {
                    cx.drop_image(screen.frame.clone(), None);
                }
                screens
            });
            match result {
                Some(Completion::Image(submission)) => {
                    cx.update(|cx| (callbacks.image)(submission, cx))
                }
                Some(Completion::Viewfinder(selection)) => {
                    // Keep the original crop and its edits, not the entire frozen desktop.
                    let rect = selection.rect;
                    let original = match selection.editor {
                        Some(editor) => Some(editor),
                        None => image::edit(&screens, rect, cx)
                            .await
                            .map(|image| cx.update(|cx| Editor::new(image, cx))),
                    };
                    cx.update(|cx| super::viewfinder::open(rect, original, callbacks, cx));
                }
                _ => {}
            }
        })
        .detach();
    }

    // Pointer motion alone shouldn't wake every capture window.
    pub(super) fn move_pointer(p: Pos, cx: &mut App) {
        let session = cx.global::<Self>();
        let old = session.context.pointer.replace(p);
        if old == p || session.busy() {
            return;
        }
        if matches!(session.state, State::Dragging(_)) {
            return Self::dispatch(Event::Move(p), cx);
        }
        let target = session.target_at(p);
        let screen = |pos| session.context.at(pos).map(|s| s.id);
        if target != session.context.target
            || screen(old) != screen(p)
            || session.cursor_at(old) != session.cursor_at(p)
        {
            cx.global_mut::<Self>().context.target = target;
        } else if session.loupe.visible()
            && !session.is_live()
            && let Some(view) = session.loupe.view
        {
            cx.notify(view);
        }
    }

    pub(super) fn dispatch(event: Event, cx: &mut App) {
        let session = cx.global::<Self>();
        if session.confirming()
            && !matches!(event, Event::Back(_) | Event::Action(Shortcut::Cancel))
        {
            return;
        }
        if matches!(event, Event::Up(_))
            && !matches!(session.state, State::Dragging(_) | State::Live(_))
        {
            return;
        }
        let next = cx.update_global::<Self, _>(|session, cx| {
            if let Event::Down(p, _) | Event::Resize(p, _) | Event::Back(p) | Event::Up(p) = event
                && session.context.pointer.replace(p) != p
            {
                session.refresh_target();
            }
            let picking = session.picking();
            if !session.is_live() && session.handle_loupe(event, cx) {
                if picking != session.picking() {
                    session.refresh_target();
                }
                return None;
            }
            let context = &mut session.context;
            let (selection, pending) = match &mut session.state {
                State::Hover => return hover::handle(event, context, cx),
                State::Dragging(drag) => return drag.handle(event, context, cx),
                State::Selected(selected) => return selected.handle(event, context, cx),
                State::Live(live) => return live.handle(event, context, cx),
                State::Preparing {
                    selection,
                    rect,
                    pending,
                    ..
                } => {
                    if matches!(event, Event::Action(Shortcut::Refresh)) {
                        let mut refresh =
                            Refreshing::new(context, Some(selection.clone()), false, cx);
                        refresh.moved = selection.editor.as_ref().map(|_| *rect);
                        refresh.pending = *pending;
                        return Some(State::Refreshing(refresh));
                    }
                    if let Some(moved) = event.nudge(*rect, context) {
                        *rect = moved;
                        // Until there is an editor, the toolbar still follows this selection.
                        if selection.editor.is_none() {
                            selection.rect = moved;
                        }
                        return None;
                    }
                    (Some(selection), pending)
                }
                State::Refreshing(refresh) => {
                    if let Some(selection) = &mut refresh.selection
                        && let Some(rect) =
                            event.nudge(refresh.moved.unwrap_or(selection.rect), context)
                    {
                        if selection.editor.is_some() {
                            refresh.moved = Some(rect);
                        } else {
                            selection.rect = rect;
                        }
                        return None;
                    }
                    (refresh.selection.as_mut(), &mut refresh.pending)
                }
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

    fn resume(state: State, pending: Option<Event>, cx: &mut App) {
        Self::transition(state, cx);
        if let Some(event) = pending {
            Self::dispatch(event, cx);
        }
    }

    fn transition(next: State, cx: &mut App) {
        let session = cx.global_mut::<Self>();
        session.state = next;
        session.refresh_target();
    }

    fn refresh_target(&mut self) {
        self.context.target = self.target_at(self.context.pointer.get());
    }

    fn target_at(&self, p: Pos) -> Option<Rect> {
        match &self.state {
            State::Hover if !self.picking() => self.context.hover(p),
            State::Live(live) => live.target(p).map(|target| target.bounds),
            _ => None,
        }
    }

    pub(super) fn preview(&self) -> Option<Rect> {
        match &self.state {
            State::Hover | State::Live(_) => self.context.target,
            State::Dragging(drag) => drag.bounds(),
            State::Preparing { rect, .. } => Some(*rect),
            State::Selected(selected) => Some(selected.rect),
            State::Refreshing(refresh) => refresh.selection.as_ref().map(|s| s.rect),
        }
    }

    #[cfg(windows)]
    pub(super) fn screen_preview(&self, index: usize) -> (Option<Rect>, Option<Pos>) {
        let bounds = self.context.screens[index].bounds;
        let rect = self.preview().filter(|r| r.intersects(&bounds));
        let pointer = self.context.pointer.get();
        let camera =
            (self.is_live() && rect.is_some() && bounds.contains(&pointer)).then_some(pointer);
        (rect, camera)
    }

    pub(super) fn toolbar_bounds(&self, screen: &Screen, cx: &App) -> Option<Rect> {
        let frame = self.toolbar.read(cx).frame()?;
        screen
            .bounds
            .intersects(&frame)
            .then(|| screen.local_rect(frame))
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
    pub(super) fn history_editor(&self) -> Option<Entity<Editor>> {
        let selection = match &self.state {
            State::Preparing { selection, .. } if !self.confirming() => selection,
            _ => self.selected()?,
        };
        selection.editor.clone()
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

    fn cursor_at(&self, p: Pos) -> CursorStyle {
        match &self.state {
            State::Dragging(drag) => drag.drag.cursor(true),
            State::Selected(selected) if !self.picking() && selected.active_editor().is_none() => {
                Drag::begin(selected.rect, p, self.context.ui_scale_at(p)).cursor(false)
            }
            _ => CursorStyle::Crosshair,
        }
    }

    pub(super) fn cursor(&self, index: usize) -> CursorStyle {
        let p = self.context.pointer.get();
        if matches!(self.state, State::Dragging(_))
            || self.context.screens[index].bounds.contains(&p)
        {
            self.cursor_at(p)
        } else {
            CursorStyle::Crosshair
        }
    }
}
