//! Transparent GPUI windows. Instances have distinct process-lifetime IDs;
//! a late open, action, or close cannot affect the next tool invocation.
mod tooltip;
use crate::{
    library::{Editor, style},
    panels::{OVERLAY_TOKEN, PasteTarget},
    platform,
};
use andthen_application::workspace::{Application, DesktopWorkspace};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Icon, Root, Sizable,
    button::{Button, ButtonVariants},
};
use gpui_kit_assets::IconName;
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};
#[cfg(feature = "editor-probe")]
pub(crate) use tooltip::probe as probe_tooltip;
pub(crate) use tooltip::rendering as rendering_toolbar;

pub(crate) fn send(token: u64, op: &str, id: &str, value: &str) {
    match tool_owner(token) {
        Some(Tool::Markup) => crate::capture::host::command(token, op, id, value),
        Some(Tool::Stage) => crate::capture::stage::command(token, op),
        Some(Tool::Notice) => (),
        Some(Tool::Readout) => crate::recognition::command(token, op, id, value),
        Some(Tool::Input) => crate::quick::active::command(token, op, id, value),
        Some(Tool::Pin) => crate::pin::managed::command(token, op, id, value),
        Some(Tool::Recording) => (),
        Some(Tool::Script) => (),
        Some(Tool::Chat) => crate::conversation::command(token, op, id, value),
        None => (),
    }
}

pub(crate) fn toolbar(cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(3.))
        .px(px(7.))
        .size_full()
        .rounded(px(16.))
        .border_1()
        .border_color(style::edge(cx))
        .bg(style::paper(cx))
        .text_color(cx.theme().foreground)
        .text_size(px(13.))
}

pub(crate) fn tool(
    id: impl Into<ElementId>,
    icon: IconName,
    title: impl Into<SharedString>,
) -> Button {
    let title = title.into();
    tool_button(id, icon, title.clone()).tooltip(title)
}

pub(crate) fn floating_tool(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    title: impl Into<SharedString>,
) -> Button {
    let id = id.into();
    let title = title.into();
    tooltip::bind(tool_button(id.clone(), icon, title.clone()), id, title)
}

pub(crate) fn floating_button(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Button {
    let id = id.into();
    tooltip::bind(Button::new(id.clone()), id, title.into())
}

pub(crate) fn tool_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    title: SharedString,
) -> Button {
    Button::new(id)
        .ghost()
        .with_size(px(22.))
        .w(px(29.))
        .h(px(29.))
        .flex_shrink_0()
        .rounded(px(9.))
        .icon(icon)
        .accessibility_label(title)
}

// All surfaces live on the GPUI thread. Most views read their current
// Rust state by owner. Only ordered events and per-window inputs travel here.
pub(crate) enum Frame {
    Current,
    Script(andthen_application::editor::pad::Window),
    Input(crate::quick::Update),
    Readout(crate::recognition::Update),
}

pub(crate) enum Message {
    Readout(crate::recognition::Action),
    Markup(crate::capture::host::Action),
    Stage(crate::capture::stage::Action),
    Close(u64),
    Outside(u64),
    Refresh(u64, Frame),
    Resize(u64, Size<Pixels>),
    Open {
        queued: QueuedOpen,
        resizable: bool,
        width: f32,
        height: f32,
        frame: Frame,
    },
}
/// An accepted open may be discarded before the foreground loop drains
/// it. No window-close event will arrive to release that reservation.
pub(crate) struct QueuedOpen(Option<u64>);

impl Drop for QueuedOpen {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            retired(token);
        }
    }
}

type Update = Box<dyn Fn(Frame, &mut Window, &mut App)>;
type Editing = Box<dyn Fn(&Window, &App) -> Option<(Editor, String)>>;
struct Surface {
    child: AnyView,
    update: Update,
    editor: Option<Editing>,
    paste: Option<PasteTarget>,
    focus: FocusHandle,
}

impl Surface {
    fn new(token: u64, tool: Tool, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        cx.observe_window_bounds(w, |_, w, _| tooltip::cancel(w.window_handle().window_id()))
            .detach();
        w.observe_window_visibility(|visibility, w, _| {
            if !visibility.is_visible() {
                tooltip::cancel(w.window_handle().window_id());
            }
        })
        .detach();
        w.focus(&focus, cx);
        macro_rules! mount {
            ($ty:path, $pattern:pat => ($($arg:expr),*) $(,$edit:ident)?) => {{
                let view=cx.new(|cx|<$ty>::new(token,w,cx));
                let child=view.clone().into();
                let editor:Option<Editing>=None;
                $(let editor:Option<Editing>=editor.or_else(||{
                    let view=view.clone();
                    Some(Box::new(move |w:&Window,cx:&App|{
                        let s=view.read(cx);
                        Some((s.$edit(w,cx)?,s.document()))
                    }) as Editing)
                });)?
                let update: Update = Box::new(move |frame, w, cx| {
                    if let $pattern = frame {
                        view.update(cx, |v, cx| v.apply($($arg,)* w, cx));
                    }
                });
                Self { child, update, editor, paste: None, focus }
            }}
        }
        match tool {
            Tool::Notice => mount!(crate::capture::host::notice::Notice, Frame::Current => ()),
            Tool::Recording => mount!(crate::recorder::Recorder, Frame::Current => ()),
            Tool::Input => mount!(crate::quick::Quick, Frame::Input(input) => (input)),
            Tool::Chat => {
                mount!(crate::assistant::Assistant, Frame::Current => (None), focused_editor)
            }
            Tool::Script => {
                mount!(crate::assistant::Assistant, Frame::Script(panel) => (Some(panel)), focused_editor)
            }
            Tool::Stage | Tool::Markup => {
                mount!(crate::capture::Capture, Frame::Current => (), focused_editor)
            }
            Tool::Pin => mount!(crate::pin::Pin, Frame::Current => (), focused_editor),
            Tool::Readout => {
                mount!(crate::recognition::Recognition, Frame::Readout(update) => (update))
            }
        }
    }

    fn target(&mut self, w: &Window, cx: &mut Context<Self>) -> Option<u64> {
        let (field, document) = (self.editor.as_ref()?)(w, cx)?;
        PasteTarget::capture(&mut self.paste, &field, OVERLAY_TOKEN, document, cx)
    }
}
impl Render for Surface {
    fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .track_focus(&self.focus)
            .capture_any_mouse_down(|_, w, _| tooltip::cancel(w.window_handle().window_id()))
            .capture_key_down(|_, w, _| tooltip::cancel(w.window_handle().window_id()))
            .child(self.child.clone());
        #[cfg(windows)]
        if let Ok(view) = self.child.clone().downcast::<crate::quick::Quick>() {
            return crate::quick::palette::keyboard(root, view, _cx);
        }
        root
    }
}

enum Slot {
    Opening(Vec<Frame>),
    Live(AnyWindowHandle, WeakEntity<Surface>),
}
thread_local! {static WINDOWS:RefCell<HashMap<u64,Slot>>=RefCell::new(HashMap::new());}

#[cfg(any(feature = "editor-probe", feature = "operation-probe"))]
pub(crate) fn probe_view<V: 'static>(token: u64, cx: &App) -> Option<Entity<V>> {
    let view = WINDOWS.with_borrow(|m| match m.get(&token)? {
        Slot::Live(_, view) => view.upgrade(),
        Slot::Opening(_) => None,
    })?;
    view.read(cx).child.clone().downcast().ok()
}

#[cfg(feature = "operation-probe")]
pub(crate) fn probe_script(expanded: bool) -> Option<(u64, AnyWindowHandle)> {
    let id = LOCAL.with_borrow(|entries| {
        entries.iter().find_map(|(id, v)| {
            (v.tool == Tool::Script && !v.closing && v.transient != expanded).then_some(*id)
        })
    })?;
    Some((id, probe_window(id)?))
}

#[cfg(any(feature = "editor-probe", feature = "operation-probe"))]
pub(crate) fn probe_window(token: u64) -> Option<AnyWindowHandle> {
    WINDOWS.with_borrow(|m| match m.get(&token)? {
        Slot::Live(handle, _) => Some(*handle),
        Slot::Opening(_) => None,
    })
}

#[cfg(feature = "editor-probe")]
pub(crate) fn probe_viewport(token: u64, cx: &mut App) -> Option<Size<Pixels>> {
    probe_window(token)?
        .update(cx, |_, w, _| w.viewport_size())
        .ok()
}

const FIRST_LOCAL: u64 = 1 << 55;

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Input,
    Pin,
    Chat,
    Recording,
    Readout,
    Markup,
    Stage,
    Notice,
    Script,
}

struct Local {
    tool: Tool,
    transient: bool,
    closing: bool,
    workspace: Weak<Application>,
}

thread_local! {
    static LOCAL:RefCell<HashMap<u64,Local>>=RefCell::new(HashMap::new());
}

fn tool_owner(token: u64) -> Option<Tool> {
    let current = DesktopWorkspace::application()?;
    LOCAL.with_borrow(|entries| {
        let entry = entries.get(&token)?;
        if entry.closing {
            return None;
        }
        Rc::ptr_eq(&current, &entry.workspace.upgrade()?).then_some(entry.tool)
    })
}

/// A native window may be active while its first content frame is still
/// hidden. Wait for a visible paint, failing the exact request if the OS
/// never presents it. An expired callback cannot become a later success.
pub(crate) fn after_content(w: &Window, receipt: impl FnOnce(&mut Window, &mut App) + 'static) {
    w.on_next_frame(move |w, cx| {
        if w.is_visible() {
            receipt(w, cx);
            return;
        }
        let handle = w.window_handle();
        let pending = Rc::new(RefCell::new(Some(receipt)));
        let ready = pending.clone();
        let visibility = w.observe_window_visibility(move |state, w, _| {
            if !state.is_visible() {
                return;
            }
            let ready = ready.clone();
            w.refresh();
            w.on_next_frame(move |w, _| {
                w.on_next_frame(move |w, cx| {
                    if let Some(receipt) = ready.take() {
                        receipt(w, cx);
                    }
                });
            });
        });
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            drop(visibility);
            if let Some(receipt) = pending.take() {
                let _ = handle.update(cx, |_, w, cx| receipt(w, cx));
            }
        })
        .detach();
    });
}

/// GPUI drains next-frame callbacks before drawing. Arm this only in
/// Render::render, after adding the actual content to the current tree.
#[derive(Default)]
pub(crate) struct FirstFrame {
    scheduled: bool,
}

impl FirstFrame {
    pub(crate) fn rendered(
        &mut self,
        token: u64,
        w: &Window,
        presented: impl FnOnce(u64) + 'static,
    ) {
        if self.scheduled {
            return;
        }
        self.scheduled = true;
        let verify = move |window: &mut Window, cx: &mut App| {
            if owner(window.window_handle().window_id()) != Some(token) {
                return;
            }
            let Some(tool) = tool_owner(token) else {
                return;
            };
            if matches!(tool, Tool::Chat | Tool::Script | Tool::Pin) {
                let passive = matches!(tool, Tool::Pin)
                    || LOCAL.with_borrow(|m| m.get(&token).is_some_and(|entry| entry.transient));
                if !window.is_visible()
                    || (!passive && (!window.is_window_active() || window.focused(cx).is_none()))
                {
                    close(token);
                    return;
                }
            }
            presented(token);
            if matches!(tool, Tool::Chat | Tool::Script) && tool_owner(token).is_some() {
                dismiss_older_tips(token);
            }
        };
        if matches!(
            tool_owner(token),
            Some(Tool::Chat | Tool::Script | Tool::Pin)
        ) {
            after_content(w, verify);
        } else {
            w.on_next_frame(verify);
        }
    }
}

pub(crate) fn script_open(token: u64) -> bool {
    tool_owner(token) == Some(Tool::Script)
}
pub(crate) fn recording_open(token: u64) -> bool {
    tool_owner(token) == Some(Tool::Recording)
}
pub(crate) fn pin_open(token: u64) -> bool {
    tool_owner(token) == Some(Tool::Pin)
}
fn can_close(token: u64) -> bool {
    match tool_owner(token) {
        Some(Tool::Readout) => true,
        Some(Tool::Markup) => crate::capture::host::allow_close(token),
        Some(Tool::Stage | Tool::Notice) => true,
        #[cfg(windows)]
        Some(Tool::Recording) => platform::recording::allow_close(token),
        #[cfg(target_os = "macos")]
        Some(Tool::Recording) => true,
        Some(Tool::Script) => crate::script::allow_close(token),
        Some(Tool::Input) => true,
        Some(Tool::Pin) => crate::pin::managed::close_requested(token),
        Some(Tool::Chat) => crate::conversation::allow_close(token),
        None => true,
    }
}
fn retired(token: u64) {
    if let Some(entry) = LOCAL.with_borrow_mut(|entries| entries.remove(&token)) {
        #[cfg(target_os = "macos")]
        if entry.transient {
            platform::stop_watching(token);
        }
        #[cfg(windows)]
        if entry.transient {
            platform::tips::closed(token);
        }
        match entry.tool {
            Tool::Readout => crate::recognition::closed(token),
            Tool::Markup => crate::capture::host::closed(token),
            Tool::Stage => crate::capture::stage::closed(token),
            Tool::Notice => crate::capture::host::notice::closed(token),
            Tool::Recording => {
                crate::recorder::driver::bar_closed(token);
                platform::recording::closed(token);
            }
            Tool::Script => crate::script::closed(token),
            Tool::Input => crate::quick::active::closed(token),
            Tool::Pin => crate::pin::managed::closed(token),
            Tool::Chat => crate::conversation::closed(token),
        }
    }
}
pub(crate) fn owner(w: WindowId) -> Option<u64> {
    WINDOWS.with_borrow(|m| {
        m.iter().find_map(|(&id, s)| match s {
            Slot::Live(h, _) if h.window_id() == w => Some(id),
            _ => None,
        })
    })
}
pub(crate) fn transient(window: WindowId) -> bool {
    owner(window).is_some_and(|token| {
        LOCAL.with_borrow(|entries| entries.get(&token).is_some_and(|entry| entry.transient))
    })
}

pub(crate) fn allow_close(window: &mut Window, _cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let Some(token) = owner(id) else { return true };
    let allowed = can_close(token);
    #[cfg(windows)]
    let allowed = allowed && (!durable(token) || crate::lifecycle::before_close(id, _cx));
    allowed
}
#[cfg(windows)]
fn durable(token: u64) -> bool {
    LOCAL.with_borrow(|entries| entries.get(&token).is_some_and(|entry| !entry.transient))
        && matches!(
            tool_owner(token),
            Some(
                Tool::Pin
                    | Tool::Chat
                    | Tool::Recording
                    | Tool::Markup
                    | Tool::Stage
                    | Tool::Script
            )
        )
}
#[cfg(windows)]
pub(crate) fn remaining(exclude: Option<WindowId>) -> bool {
    WINDOWS.with_borrow(|m| {
        m.iter().any(|(&id, s)| {
            durable(id)
                && match s {
                    Slot::Opening(_) => true,
                    Slot::Live(h, _) => Some(h.window_id()) != exclude,
                }
        })
    })
}
pub(crate) fn retire_previous(cx: &mut App) {
    let stale = WINDOWS.with_borrow(|m| {
        m.keys()
            .copied()
            .filter(|&token| tool_owner(token).is_none())
            .collect::<Vec<_>>()
    });
    for token in stale {
        receive(Message::Close(token), cx);
    }
}
thread_local! {
    static LAUNCH: RefCell<Option<async_channel::Sender<Message>>> = const {RefCell::new(None)};
}
pub(crate) fn reserve() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(FIRST_LOCAL);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(feature = "operation-probe")]
pub(crate) fn discard_launch<T>(accepted: bool, launch: impl FnOnce() -> T) -> T {
    let (tx, rx) = async_channel::unbounded();
    if !accepted {
        rx.close();
    }
    let previous = LAUNCH.replace(Some(tx));
    let result = launch();
    LAUNCH.set(previous);
    if accepted {
        drop(rx.try_recv().expect("queued window"));
    }
    result
}

fn enqueue(msg: Message) -> bool {
    LAUNCH.with_borrow(|sender| sender.as_ref().is_some_and(|tx| tx.try_send(msg).is_ok()))
}

pub(crate) fn close(token: u64) {
    LOCAL.with_borrow_mut(|m| {
        if let Some(entry) = m.get_mut(&token) {
            entry.closing = true;
        }
    });
    enqueue(Message::Close(token));
}
pub(crate) fn outside(token: u64) {
    enqueue(Message::Outside(token));
}
pub(crate) fn refresh(token: u64) {
    update(token, Frame::Current);
}
pub(crate) fn update(token: u64, frame: Frame) {
    enqueue(Message::Refresh(token, frame));
}
pub(crate) fn resize(token: u64, width: f32, height: f32) {
    enqueue(Message::Resize(token, size(px(width), px(height))));
}

pub(crate) fn stage(token: u64, width: f32, height: f32) -> bool {
    start(Tool::Stage, token, false, width, height, Frame::Current)
}
pub(crate) fn defer_stage(action: crate::capture::stage::Action) {
    enqueue(Message::Stage(action));
}
pub(crate) fn markup(token: u64, editor: bool, width: f32, height: f32) -> bool {
    start(Tool::Markup, token, editor, width, height, Frame::Current)
}
pub(crate) fn defer_markup(action: crate::capture::host::Action) {
    enqueue(Message::Markup(action));
}
pub(crate) fn pin(token: u64, width: f32, height: f32, inspector: bool) -> bool {
    start(Tool::Pin, token, inspector, width, height, Frame::Current)
}
pub(crate) fn recording(token: u64, resizable: bool, width: f32, height: f32) -> bool {
    start(
        Tool::Recording,
        token,
        resizable,
        width,
        height,
        Frame::Current,
    )
}
pub(crate) fn script(panel: andthen_application::editor::pad::Window) -> bool {
    let width = if panel.expanded { 752. } else { 336. };
    start(
        Tool::Script,
        panel.owner,
        panel.expanded,
        width,
        panel.height as f32,
        Frame::Script(panel),
    )
}
pub(crate) fn launch(token: u64, resizable: bool, width: f32, height: f32) -> bool {
    start(Tool::Chat, token, resizable, width, height, Frame::Current)
}

pub(crate) fn dismiss_tips() {
    dismiss_older_tips(u64::MAX);
}

fn dismiss_older_tips(token: u64) {
    let previous = LOCAL.with_borrow(|m| {
        m.iter()
            .filter_map(|(&t, e)| (e.transient && t < token).then_some(t))
            .collect::<Vec<_>>()
    });
    for id in previous {
        outside(id);
    }
}

pub(crate) fn readout(token: u64, limit: f32) -> bool {
    start(
        Tool::Readout,
        token,
        false,
        350.,
        46.,
        Frame::Readout(crate::recognition::Update::Show(limit)),
    )
}

pub(crate) fn defer_readout(action: crate::recognition::Action) {
    enqueue(Message::Readout(action));
}

pub(crate) fn quick_input(token: u64, width: f32, height: f32, state: crate::quick::State) -> bool {
    start(
        Tool::Input,
        token,
        false,
        width,
        height,
        Frame::Input(crate::quick::Update::state(state)),
    )
}
pub(crate) fn notice(token: u64) -> bool {
    start(Tool::Notice, token, false, 160., 42., Frame::Current)
}
fn start(tool: Tool, token: u64, resizable: bool, width: f32, height: f32, frame: Frame) -> bool {
    let Some(workspace) = DesktopWorkspace::application() else {
        return false;
    };
    if token == 0 || LOCAL.with_borrow(|m| m.contains_key(&token)) {
        return false;
    }
    let transient = !resizable && matches!(tool, Tool::Script | Tool::Chat | Tool::Readout);
    if transient && !matches!(tool, Tool::Chat | Tool::Script) {
        dismiss_tips();
    }
    LOCAL.with_borrow_mut(|m| {
        m.insert(
            token,
            Local {
                tool,
                transient,
                closing: false,
                workspace: Rc::downgrade(&workspace),
            },
        )
    });
    enqueue(Message::Open {
        queued: QueuedOpen(Some(token)),
        resizable,
        width,
        height,
        frame,
    })
}

pub(super) fn install(cx: &mut App) {
    #[cfg(windows)]
    cx.bind_keys(crate::quick::palette::search_bindings());
    andthen_application::input::bubbles::install(andthen_application::input::bubbles::Presenter {
        present: crate::quick::active::present,
        retire: crate::quick::active::retire,
        cancel_hint: crate::quick::active::cancel_hint,
        movie: crate::platform::clipboard::movie,
        thumbnail: crate::quick::active::thumbnail,
        peek: crate::quick::palette::peek,
        history_changed: crate::quick::palette::history_changed,
    });
    crate::conversation::install(cx);
    crate::pin::managed::install(cx);
    let (tx, rx) = async_channel::unbounded();
    LAUNCH.with_borrow_mut(|sender| *sender = Some(tx));
    cx.on_app_quit(|_| {
        tooltip::clear();
        LAUNCH.with_borrow_mut(|sender| {
            sender.take();
        });
        let pending = LOCAL.with_borrow(|m| m.keys().copied().collect::<Vec<_>>());
        for token in pending {
            retired(token);
        }
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(msg) = rx.recv().await {
            cx.update(|cx| receive(msg, cx));
        }
    })
    .detach();
    cx.on_window_closed(|_, w| {
        tooltip::cancel(w);
        if let Some(id) = owner(w) {
            WINDOWS.with_borrow_mut(|m| m.remove(&id));
            crate::raster::discard(id);
            retired(id);
        }
    })
    .detach()
}

fn placement(
    cx: &mut App,
    desired: Size<Pixels>,
    _token: u64,
) -> (Option<DisplayId>, Bounds<Pixels>) {
    // A frozen screen covers its own display, including the menu bar.
    // Clamping to the pointer display leaves inactive GPUI canvases too short
    // even after AppKit moves the panels into their final positions.
    #[cfg(target_os = "macos")]
    if let Some(frame) = crate::capture::stage::display_frame(_token) {
        let id = platform::freeze::screens()
            .into_iter()
            .find(|(_, screen)| screen.frame == [frame.x, frame.y, frame.width, frame.height])
            .map(|(id, _)| DisplayId::new(id.into()));
        return (id, Bounds::new(Point::default(), desired));
    }
    #[cfg(target_os = "macos")]
    let pointer = platform::pointer_display(
        cx,
        crate::recognition::anchor(_token).or_else(|| crate::script::anchor(_token)),
    );
    #[cfg(not(target_os = "macos"))]
    let pointer = cx.active_window().and_then(|handle| {
        handle
            .update(cx, |_, w, cx| {
                Some((w.display(cx)?.id(), w.bounds().origin + w.mouse_position()))
            })
            .ok()
            .flatten()
    });
    if let Some((id, origin)) = pointer
        && let Some(display) = cx.displays().into_iter().find(|d| d.id() == id)
    {
        return (
            Some(id),
            near_pointer(display.visible_bounds(), origin, desired),
        );
    }
    (None, Bounds::centered(None, desired, cx))
}

fn near_pointer(
    area: Bounds<Pixels>,
    pointer: Point<Pixels>,
    desired: Size<Pixels>,
) -> Bounds<Pixels> {
    let extent = desired.min(&area.size);
    let gap = px(14.);
    let x = pointer.x + gap;
    let y = if pointer.y + gap + extent.height <= area.bottom() {
        pointer.y + gap
    } else {
        pointer.y - gap - extent.height
    };
    Bounds {
        origin: point(
            x.clamp(area.left(), (area.right() - extent.width).max(area.left()))
                .round(),
            y.clamp(area.top(), (area.bottom() - extent.height).max(area.top()))
                .round(),
        ),
        size: extent,
    }
}

pub(super) fn receive(msg: Message, cx: &mut App) {
    let (token, resizable, width, height, frame) = match msg {
        Message::Open {
            mut queued,
            resizable,
            width,
            height,
            frame,
        } => (
            queued.0.take().expect("open token"),
            resizable,
            width,
            height,
            frame,
        ),
        Message::Readout(action) => {
            action.apply(cx);
            return;
        }
        Message::Markup(action) => {
            action.apply(cx);
            return;
        }
        Message::Stage(action) => {
            action.apply(cx);
            return;
        }
        Message::Outside(id) => {
            if LOCAL.with_borrow(|m| m.get(&id).is_some_and(|e| e.transient))
                && !crate::conversation::expanding(id)
                && can_close(id)
            {
                receive(Message::Close(id), cx);
            }
            return;
        }
        Message::Close(id) => {
            crate::raster::discard(id);
            let old = WINDOWS.with_borrow_mut(|m| m.remove(&id));
            if let Some(Slot::Live(handle, _)) = old {
                let _ = handle.update(cx, |_, w, _| w.remove_window());
            }
            retired(id);
            return;
        }
        Message::Refresh(id, frame) => {
            if tool_owner(id).is_none() {
                receive(Message::Close(id), cx);
                return;
            }
            let live = WINDOWS.with_borrow_mut(|m| match m.get_mut(&id)? {
                Slot::Live(handle, view) => Some((*handle, view.clone(), frame)),
                Slot::Opening(queue) => {
                    queue.push(frame);
                    None
                }
            });
            if let Some((handle, view, frame)) = live {
                let _ = handle.update(cx, |_, w, cx| {
                    if let Some(view) = view.upgrade() {
                        view.update(cx, |surface, cx| (surface.update)(frame, w, cx));
                    }
                });
            }
            return;
        }
        Message::Resize(id, desired) => {
            if tool_owner(id).is_none() {
                return;
            }
            #[cfg(windows)]
            if platform::tips::resize(id, desired.width.into(), desired.height.into()) {
                return;
            }
            let handle = WINDOWS.with_borrow(|m| match m.get(&id) {
                Some(Slot::Live(h, _)) => Some(*h),
                _ => None,
            });
            if let Some(handle) = handle {
                let _ = handle.update(cx, |_, w, cx| {
                    let Some(display) = w.display(cx) else {
                        return;
                    };
                    let extent = desired.min(&display.visible_bounds().size);
                    if extent.width > px(0.) && extent.height > px(0.) && w.bounds().size != extent
                    {
                        w.resize(extent);
                        #[cfg(target_os = "macos")]
                        platform::fit_popup(w);
                    }
                });
            }
            return;
        }
    };
    let Some(tool) = tool_owner(token) else {
        receive(Message::Close(token), cx);
        return;
    };
    if width <= 0. || height <= 0. {
        retired(token);
        return;
    }
    WINDOWS.with_borrow_mut(|m| m.insert(token, Slot::Opening(vec![frame])));
    let script = tool == Tool::Script;
    let canvas = matches!(tool, Tool::Markup | Tool::Stage);
    let desired = size(px(width), px(height));
    let (display_id, bounds) = placement(cx, desired, token);
    if resizable {
        cx.activate(true);
    }
    let mut options = WindowOptions {
        display_id,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: resizable.then(|| {
            if canvas {
                return crate::capture::host::minimum(token);
            }
            if tool == Tool::Recording {
                size(px(560.), px(410.))
            } else if tool == Tool::Pin {
                size(px(310.), px(430.))
            } else if script {
                size(px(565.), px(445.))
            } else {
                size(px(390.), px(355.))
            }
        }),
        kind: match resizable {
            true if !script && !canvas => WindowKind::Floating,
            true => WindowKind::Normal,
            false => WindowKind::PopUp,
        },
        focus: resizable,
        show: matches!(tool, Tool::Chat | Tool::Script) && (resizable || !cfg!(windows)),
        is_movable: resizable,
        is_minimizable: resizable,
        is_resizable: resizable,
        window_background: if resizable {
            WindowBackgroundAppearance::Opaque
        } else {
            WindowBackgroundAppearance::Transparent
        },
        ..crate::chrome::options("AndThen")
    };
    if tool == Tool::Pin && crate::pin::managed::is_body(token) {
        // Pins normally stay inactive. The default 30 Hz cap can defer
        // their resize repaint just after the final animation frame.
        options.inactive_frame_interval = None;
    }
    let opened = cx.open_window(options, move |w, cx| {
        #[cfg(target_os = "macos")]
        w.set_native_titlebar_visibility(false);
        w.on_window_should_close(cx, allow_close);
        let pending = WINDOWS.with_borrow_mut(|m| m.remove(&token));
        let Some(Slot::Opening(queue)) = pending else {
            w.remove_window();
            let empty = cx.new(|_| Empty);
            return cx.new(|cx| Root::new(empty, w, cx));
        };
        let view = cx.new(|cx| Surface::new(token, tool, w, cx));
        #[cfg(target_os = "macos")]
        if view.read(cx).editor.is_some() {
            platform::overlay_window(token, w);
        }
        WINDOWS
            .with_borrow_mut(|m| m.insert(token, Slot::Live(w.window_handle(), view.downgrade())));
        view.update(cx, |surface, cx| {
            for frame in queue {
                (surface.update)(frame, w, cx)
            }
        });
        let root = cx.new(|cx| Root::new(view.clone(), w, cx).bg(transparent_black()));
        let ready = match tool {
            Tool::Notice => true,
            Tool::Stage => crate::capture::stage::ready(token, w),
            Tool::Markup => crate::capture::host::ready(token, w),
            Tool::Recording => platform::recording::ready(token, w),
            Tool::Readout => crate::recognition::ready(token, w),
            Tool::Pin => crate::pin::managed::ready(token, w),
            Tool::Input => crate::quick::active::ready(token, w, cx),
            Tool::Chat | Tool::Script if resizable => true,
            Tool::Chat | Tool::Script => {
                #[cfg(target_os = "macos")]
                {
                    platform::watch_outside(token, w);
                    true
                }
                #[cfg(windows)]
                {
                    platform::tips::attach(token, w, cx, width, height)
                }
            }
        };
        if !ready {
            w.remove_window();
        }
        #[cfg(windows)]
        if ready && matches!(tool, Tool::Readout | Tool::Pin) {
            view.update(cx, |_, cx| {
                cx.observe_window_activation(w, move |_, w, _| {
                    if !w.is_window_active() {
                        if tool == Tool::Pin {
                            crate::pin::managed::outside(token, platform::pin_panel::foreground());
                        } else {
                            outside(token);
                        }
                    }
                })
                .detach();
            });
        }
        root
    });
    cx.spawn(async move |_| {
        if opened.await.is_err() && WINDOWS.with_borrow_mut(|m| m.remove(&token)).is_some() {
            crate::raster::discard(token);
            retired(token);
        }
    })
    .detach();
}

pub(crate) fn target(id: u64, cx: &mut App) -> Option<u64> {
    let (handle, state) = WINDOWS.with_borrow(|m| match m.get(&id)? {
        Slot::Live(handle, state) => Some((*handle, state.upgrade()?)),
        _ => None,
    })?;
    handle
        .update(cx, |_, w, cx| {
            state.update(cx, |view, cx| view.target(w, cx))
        })
        .ok()
        .flatten()
}
pub(crate) fn paste(token: u64, text: &str, cx: &mut App) -> bool {
    if text.is_empty() {
        return false;
    }
    let owner = WINDOWS.with_borrow(|m| {
        m.values().find_map(|s| match s {
            Slot::Live(handle, state) => {
                let state = state.upgrade()?;
                state
                    .read(cx)
                    .paste
                    .as_ref()?
                    .matches(token)
                    .then_some((*handle, state))
            }
            _ => None,
        })
    });
    let Some((handle, state)) = owner else {
        return false;
    };
    handle
        .update(cx, |_, w, cx| {
            state.update(cx, |view, cx| {
                if view.target(w, cx) != Some(token) {
                    return false;
                }
                let Some((field, _)) = view.editor.as_ref().and_then(|f| f(w, cx)) else {
                    return false;
                };
                view.paste = None;
                match field {
                    Editor::Input(e) => e.update(cx, |f, cx| f.replace(text.to_owned(), w, cx)),
                    Editor::Area(e) => e.update(cx, |f, cx| f.replace(text.to_owned(), w, cx)),
                }
                true
            })
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::near_pointer;
    use gpui::{Bounds, point, px, size};
    #[test]
    fn floating_windows_fit_the_pointer_display_including_negative_origins() {
        let area = Bounds {
            origin: point(px(-920.), px(-600.)),
            size: size(px(900.), px(580.)),
        };
        let tip = near_pointer(area, point(px(-22.), px(-24.)), size(px(336.), px(46.)));
        assert_eq!(tip.right(), area.right());
        assert!(tip.bottom() < px(-24.));
        assert_eq!(
            near_pointer(area, area.origin, size(px(960.), px(720.))),
            area
        );
    }
}
