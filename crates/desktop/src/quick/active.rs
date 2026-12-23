//! Selection, explicit-copy and hint windows are non-activating. All windows
//! and menu callbacks belong to one exact Rust frame or board generation.
use super::*;
use crate::{
    overlay,
    platform::{self, pin_panel::Panel},
};
use andthen_application::input::{ClipboardFrame, bubbles, monitor::Hint};
use andthen_core::{
    Point as Pt, Rect,
    input::placement::{Metrics, andthen_input_fit, andthen_input_panel},
};
use std::{cell::RefCell, time::Duration};

fn window_number(panel: &Panel) -> Option<i64> {
    #[cfg(windows)]
    {
        panel.screen_id()
    }
    #[cfg(target_os = "macos")]
    {
        panel.screen_id().map(i64::from)
    }
}
#[derive(Clone, Copy)]
pub(super) enum Content {
    Palette(i32),
    Preview(u64),
    Progress,
    Toolbar(u64),
    Menu(u64),
    Hint,
}
pub(super) struct Surface {
    pub(super) id: u64,
    owner: Option<(AnyWindowHandle, WeakEntity<Quick>)>,
    expansion_anchor: Option<Rect>,
    pub(super) processing: Option<EntityId>,
    receiving: Option<Receiver>,
    pub(super) progress: Option<andthen_application::input::paste::Progress>,
    #[cfg(target_os = "macos")]
    pub(super) keys: Option<platform::PaletteKeys>,
    content: Content,
    hint: Option<Hint>,
    pub(super) bounds: Rect,
    pub(super) panel: Option<Panel>,
}
impl Surface {
    pub(super) fn preview_for(&self, owner: u64) -> bool {
        matches!(self.content, Content::Preview(id) if id == owner)
    }
}
#[derive(Default)]
pub(super) struct Windows {
    pub(super) palette: Option<Surface>,
    pub(super) preview: Option<Surface>,
    pub(super) progress: Option<Surface>,
    toolbar: Option<Surface>,
    menu: Option<Surface>,
    hint: Option<Surface>,
}
thread_local! {pub(super) static LIVE:RefCell<Windows>=RefCell::new(Windows::default());}
impl Windows {
    fn find(&self, id: u64) -> Option<&Surface> {
        [
            &self.toolbar,
            &self.menu,
            &self.hint,
            &self.palette,
            &self.preview,
            &self.progress,
        ]
        .into_iter()
        .flatten()
        .find(|s| s.id == id)
    }
    fn slot(&mut self, c: Content) -> &mut Option<Surface> {
        match c {
            Content::Toolbar(_) => &mut self.toolbar,
            Content::Palette(_) => &mut self.palette,
            Content::Preview(_) => &mut self.preview,
            Content::Progress => &mut self.progress,
            Content::Menu(_) => &mut self.menu,
            Content::Hint => &mut self.hint,
        }
    }
}

pub(super) fn hide(window: Option<Surface>) {
    if let Some(s) = window {
        if matches!(s.content, Content::Palette(_)) {
            close_preview(s.id);
        }
        overlay::close(s.id);
    }
}
pub(super) fn close_preview(owner: u64) {
    hide(LIVE.with_borrow_mut(|m| m.preview.take_if(|s| s.preview_for(owner))));
}
pub(crate) fn cancel_hint() {
    hide(LIVE.with_borrow_mut(|m| m.hint.take()));
}
pub(super) fn close_menu() -> bool {
    let item = LIVE.with_borrow_mut(|m| m.menu.take());
    let had = item.is_some();
    hide(item);
    had
}
// The results window takes focus before its first frame can acknowledge
// the transfer. Only this request can keep its source alive during that gap.
struct Receiver {
    window: isize,
    request: std::rc::Weak<()>,
}

impl Receiver {
    fn focused(&self, foreground: isize) -> bool {
        foreground != 0 && self.window == foreground && self.request.upgrade().is_some()
    }
}

pub(crate) fn processing(token: u64, source: EntityId) -> bool {
    LIVE.with_borrow(|m| m.find(token).is_some_and(|s| s.processing == Some(source)))
}

pub(crate) fn processing_toolbar(token: u64) -> bool {
    LIVE.with_borrow(|m| {
        m.toolbar
            .as_ref()
            .is_some_and(|s| s.id == token && s.processing.is_some())
    })
}

pub(crate) fn receiving(
    token: u64,
    source: EntityId,
    request: &std::rc::Rc<()>,
    destination: &Window,
) -> bool {
    #[cfg(windows)]
    let window = platform::hwnd(destination).map(|hwnd| hwnd as isize);
    #[cfg(target_os = "macos")]
    let window = platform::input_window_number(destination);
    let Some(window) = window.filter(|n| *n != 0) else {
        return false;
    };
    LIVE.with_borrow_mut(|m| {
        let Some(toolbar) = m.toolbar.as_mut() else {
            return false;
        };
        if toolbar.id != token || toolbar.processing != Some(source) {
            return false;
        }
        toolbar.receiving = Some(Receiver {
            window,
            request: std::rc::Rc::downgrade(request),
        });
        true
    })
}

pub(crate) fn processing_focus(foreground: isize) -> Option<u64> {
    LIVE.with_borrow(|m| {
        let toolbar = m.toolbar.as_ref()?;
        let Content::Toolbar(frame) = toolbar.content else {
            return None;
        };
        toolbar.processing?;
        if toolbar
            .receiving
            .as_ref()
            .is_some_and(|r| r.focused(foreground))
        {
            return Some(frame);
        }
        let number = window_number(toolbar.panel.as_ref()?)?;
        (number != 0 && number == foreground as i64).then_some(frame)
    })
}

pub(crate) fn retire(frame: u64) {
    let toolbar = LIVE.with_borrow_mut(|m| {
        m.toolbar
            .take_if(|s| matches!(s.content,Content::Toolbar(id) if id==frame))
    });
    if toolbar.is_some() {
        close_menu();
        hide(toolbar);
    }
}

pub(super) fn mount(content: Content, bounds: Rect, state: State) -> Option<u64> {
    let id = overlay::reserve();
    let old = LIVE.with_borrow_mut(|m| {
        m.slot(content).replace(Surface {
            id,
            owner: None,
            expansion_anchor: None,
            processing: None,
            receiving: None,
            hint: None,
            content,
            bounds,
            panel: None,
            progress: None,
            #[cfg(target_os = "macos")]
            keys: None,
        })
    });
    hide(old);
    if overlay::quick_input(id, bounds.width as f32, bounds.height as f32, state) {
        Some(id)
    } else {
        LIVE.with_borrow_mut(|m| m.slot(content).take());
        None
    }
}

pub(super) fn bind(token: u64, window: AnyWindowHandle, owner: WeakEntity<Quick>) {
    LIVE.with_borrow_mut(|m| {
        if let Some(content) = m.find(token).map(|s| s.content)
            && let Some(s) = m.slot(content)
        {
            s.owner = Some((window, owner));
        }
    })
}

pub(super) fn owner(token: u64) -> Option<(AnyWindowHandle, WeakEntity<Quick>)> {
    LIVE.with_borrow(|m| m.find(token)?.owner.clone())
}

#[cfg(feature = "operation-probe")]
pub(crate) fn probe_copy_window(group: bool) -> Option<(u64, AnyWindowHandle)> {
    LIVE.with_borrow(|live| {
        // A group opens Peek and can change the selected member in-place.
        // Observe the surface lifetime independently of that member.
        let view = if group { &live.palette } else { &live.toolbar }.as_ref()?;
        Some((view.id, view.owner.as_ref()?.0))
    })
}

#[cfg(feature = "operation-probe")]
pub(crate) fn probe_preview(cx: &App) -> Option<(AnyWindowHandle, Arc<Image>)> {
    let (handle, view) = LIVE.with_borrow(|live| {
        let preview = live.preview.as_ref()?;
        preview.panel.as_ref()?.screen_id()?;
        preview.owner.clone()
    })?;
    Some((handle, view.upgrade()?.read(cx).image.clone()?))
}

#[cfg(feature = "operation-probe")]
pub(crate) fn operation_panel(
    window: AnyWindowHandle,
    cx: &App,
) -> Option<Entity<crate::operations::Panel>> {
    let view = LIVE.with_borrow(|m| {
        [&m.toolbar, &m.palette]
            .into_iter()
            .flatten()
            .filter_map(|s| s.owner.as_ref())
            .find(|(handle, _)| *handle == window)?
            .1
            .upgrade()
    })?;
    view.read(cx)
        .processing
        .as_ref()
        .map(|(panel, _)| panel.clone())
}

#[derive(Clone, Copy)]
pub(super) struct Popup {
    anchor: Rect,
    area: Rect,
    ratio: f64,
}

impl Popup {
    pub(super) const PADDING: f32 = 12.;
    pub(super) const MAX_HEIGHT: f32 = 620. + 2. * Self::PADDING;

    pub(super) fn max_height(self) -> f32 {
        // GPUI measures the card in local points, rounded up before placement.
        // Round the available space down so the last scroll row always fits.
        Self::MAX_HEIGHT.min((self.area.height / self.ratio).floor() as f32)
    }

    fn measured_frame(self, card_height: f32) -> Rect {
        self.frame(card_height + 2. * Self::PADDING)
    }

    fn frame(self, height: f32) -> Rect {
        let width = f64::from(crate::operations::CARD_WIDTH + 2. * Self::PADDING) * self.ratio;
        let height = f64::from(height.ceil()) * self.ratio;
        andthen_input_fit(
            Rect::new(
                self.anchor.x - width * 0.5,
                self.anchor.y - height,
                width,
                height,
            ),
            self.area,
        )
    }

    fn new(panel: &Panel, anchor: Rect) -> Option<Self> {
        Some(Self {
            anchor,
            area: area(anchor)?,
            ratio: panel.dpi_ratio(),
        })
    }

    pub(super) fn current(token: u64) -> Option<Self> {
        let (panel, anchor) = LIVE.with_borrow(|m| {
            let s = m.find(token)?;
            Some((s.panel.clone()?, s.expansion_anchor?))
        })?;
        Self::new(&panel, anchor)
    }

    pub(super) fn fit(self, token: u64, card_height: f32, cx: &mut App) {
        let Some((panel, owner)) = LIVE.with_borrow(|m| {
            let surface = m.find(token)?;
            Some((surface.panel.clone()?, surface.processing?))
        }) else {
            return;
        };
        let frame = self.measured_frame(card_height);
        if frame == panel.frame() {
            return;
        }
        // AppKit can synchronously call GPUI's resize handler from place().
        // Run after the current borrow ends, like the initial panel placement.
        cx.spawn(async move |_| {
            if processing(token, owner) {
                panel.place(frame);
            }
        })
        .detach();
    }
}

pub(super) fn expand(token: u64, processing: Option<EntityId>, cx: &mut App) {
    let expanded = processing.is_some();
    let anchor = expanded.then(mouse);
    LIVE.with_borrow_mut(|m| {
        if let Some(content) = m.find(token).map(|s| s.content)
            && let Some(s) = m.slot(content)
        {
            s.processing = processing;
            s.receiving = None;
            s.expansion_anchor = anchor;
        }
    });
    cx.spawn(async move |_| {
        let Some((panel, bounds, content)) = LIVE.with_borrow(|m| {
            let s = m.find(token)?;
            (s.processing == processing).then_some((s.panel.clone()?, s.bounds, s.content))
        }) else {
            return;
        };
        let frame = anchor
            .and_then(|point| Popup::new(&panel, point))
            .map_or(bounds, |layout| layout.frame(420.));
        let key = matches!(content, Content::Palette(_));
        panel.input_panel(key || expanded);
        panel.place(frame);
        panel.show(true, 1., false, key || expanded);
        if !expanded && let Content::Toolbar(frame) = content {
            #[cfg(windows)]
            let restore = window_number(&panel)
                .filter(|n| *n != 0 && platform::pin_panel::foreground() as i64 == *n);
            #[cfg(target_os = "macos")]
            let restore = None;
            bubbles::resume_toolbar(frame, restore);
        }
    })
    .detach();
}

pub(crate) fn ready(token: u64, w: &Window, cx: &mut App) -> bool {
    let Some(content) = LIVE.with_borrow(|m| m.find(token).map(|s| s.content)) else {
        return false;
    };
    let Some(panel) = Panel::attach(
        w,
        if matches!(content, Content::Menu(_)) {
            99
        } else {
            98
        },
    ) else {
        return false;
    };
    LIVE.with_borrow_mut(|m| {
        if let Some(s) = m.slot(content) {
            s.panel = Some(panel);
        }
    });
    // Frame changes may synchronously re-enter AppKit. Defer until GPUI has
    // released the window borrow, and verify ownership again before showing.
    cx.spawn(async move |cx| {
        if let Some((panel, bounds)) = LIVE.with_borrow(|m| {
            let s = m.find(token)?;
            Some((s.panel.clone()?, s.bounds))
        }) {
            panel.place(bounds);
            let key = matches!(content, Content::Palette(_));
            panel.input_panel(key);
            panel.show(true, 1., matches!(content, Content::Preview(_)), key);
            if let Content::Palette(mode) = content {
                if let Some(number) = window_number(&panel) {
                    palette::ready(token, number, mode);
                    if let Some(view) = owner(token).and_then(|(_, view)| view.upgrade()) {
                        cx.update(|cx| view.read(cx).sync_preview());
                    }
                } else {
                    palette::command(token, "close", "", "");
                }
            }
        }
    })
    .detach();
    true
}

pub(crate) fn closed(token: u64) {
    let old = LIVE.with_borrow_mut(|m| {
        let content = m.find(token)?.content;
        m.slot(content).take()
    });
    if let Some(content @ (Content::Palette(_) | Content::Progress)) =
        old.as_ref().map(|s| s.content)
    {
        close_preview(token);
        close_menu();
        andthen_application::workspace::jobs::task(async move {
            use bubbles::surface;
            match content {
                Content::Progress => surface::progress_event(token, "close"),
                _ => surface::panel_event(token, "close", ""),
            };
            Ok(())
        });
    }
    if let Some(Surface {
        content: Content::Toolbar(frame),
        ..
    }) = old
    {
        close_menu();
        bubbles::command(frame, "close");
    }
}

pub(crate) fn area(anchor: Rect) -> Option<Rect> {
    platform::input_area(Pt::new(
        anchor.right() - anchor.width.min(0.5),
        anchor.y + anchor.height * 0.5,
    ))
}
pub(super) fn floating(size: (f64, f64), anchor: Rect) -> Option<Rect> {
    let area = area(anchor)?;
    Some(andthen_input_panel(
        size.0,
        size.1,
        anchor,
        area,
        Metrics {
            chrome: 60.,
            row_height: 34.,
        },
        true,
        false,
    ))
}
fn mouse() -> Rect {
    let p = platform::pin_panel::mouse();
    Rect::new(p.x, p.y, 0., 0.)
}

pub(crate) fn present(frame: u64, anchor: Rect) -> bool {
    let Some(data) = ClipboardFrame::get(frame) else {
        return false;
    };
    let Some(view) = bubbles::describe(frame, crate::english()) else {
        return false;
    };
    let kind = if data.image.is_some() {
        "image"
    } else if data.files.is_empty() {
        "text"
    } else {
        "files"
    };
    let snapshot = State {
        mode: if view.special { "special" } else { "selection" }.into(),
        preview: Some(Preview {
            id: frame.to_string(),
            frame: Some(frame),
            can_disable: view.disable,
            kind: kind.into(),
            video: platform::clipboard::movie(&data.files),
            ..Default::default()
        }),
        ..Default::default()
    };
    let Some(bounds) = floating((view.width + 32., 44.), anchor) else {
        return false;
    };
    close_menu();
    let existing = LIVE.with_borrow_mut(|m| {
        let s = m
            .toolbar
            .as_mut()
            .filter(|s| matches!(s.content,Content::Toolbar(id) if id==frame))?;
        s.bounds = bounds;
        Some(s.panel.clone().filter(|_| s.expansion_anchor.is_none()))
    });
    if let Some(panel) = existing {
        if let Some(panel) = panel {
            panel.place(bounds);
        }
        return true;
    }
    mount(Content::Toolbar(frame), bounds, snapshot).is_some()
}

#[cfg(feature = "editor-probe")]
pub(crate) async fn exercise_tooltip(cx: &gpui::AsyncApp) {
    use crate::capture::host::interaction::until;
    let area = platform::pin_panel::screens()[0].area();
    let selection = || State {
        mode: "selection".into(),
        preview: Some(Preview {
            kind: "text".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let id = mount(
        Content::Toolbar(u64::MAX),
        Rect::new(area.x + 6., area.y, 260., 44.),
        selection(),
    )
    .unwrap();
    let info = |token| {
        cx.update(|cx| {
            overlay::probe_window(token)?
                .update(cx, |_, w, _| {
                    (w.bounds(), w.viewport_size(), w.is_window_active())
                })
                .ok()
        })
    };
    until(cx, "selection toolbar", || {
        info(id).is_some_and(|(_, size, _)| size.height == px(44.))
    })
    .await;
    let handle = overlay::probe_window(id).unwrap();
    let tip = || overlay::probe_tooltip(handle.window_id());
    let dispatch = |input| {
        cx.update(|cx| {
            handle
                .update(cx, |_, w, cx| w.dispatch_event(input, cx))
                .unwrap();
        })
    };
    let enter = |x| {
        dispatch(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x), px(22.)),
            ..Default::default()
        }))
    };
    until(cx, "hover copy", || {
        enter(22.);
        tip().is_some()
    })
    .await;
    dispatch(PlatformInput::MouseExited(MouseExitEvent {
        position: point(px(22.), px(-1.)),
        ..Default::default()
    }));
    assert!(tip().is_none());
    enter(22.);
    enter(54.);
    until(cx, "external pin tooltip", || {
        // Streaming results or recording progress must not restart the delay.
        overlay::update(id, overlay::Frame::Input(Update::state(selection())));
        tip()
            .and_then(info)
            .is_some_and(|(_, size, _)| size.height == px(28.))
    })
    .await;
    let token = tip().unwrap();
    let (bubble, _, active) = info(token).unwrap();
    let (bar, _, _) = info(id).unwrap();
    assert!(!active && bubble.bottom() <= bar.top());
    // Remove the button without moving the pointer.
    overlay::update(id, overlay::Frame::Input(Update::state(State::default())));
    until(cx, "retire tooltip with its button", || {
        tip().is_none() && info(token).is_none()
    })
    .await;
    overlay::update(id, overlay::Frame::Input(Update::state(selection())));
    until(cx, "replacement toolbar tooltip", || {
        enter(22.);
        tip().and_then(info).is_some()
    })
    .await;
    let token = tip().unwrap();
    overlay::close(id);
    until(cx, "close selection and tooltip", || {
        tip().is_none() && info(token).is_none() && info(id).is_none()
    })
    .await;
}

pub(crate) fn command(token: u64, op: &str, id: &str, value: &str) {
    let Some(content) = LIVE.with_borrow(|m| m.find(token).map(|s| s.content)) else {
        return;
    };
    let frame = match content {
        Content::Preview(_) => return,
        Content::Hint => {
            if op == "peek" {
                let mut window = LIVE.with_borrow_mut(|m| m.hint.take_if(|s| s.id == token));
                let hint = window.as_mut().and_then(|s| s.hint.take());
                hide(window);
                if let Some(hint) = hint {
                    bubbles::open_hint(hint);
                }
            }
            return;
        }
        Content::Progress => {
            palette::progress_command(token, op);
            return;
        }
        Content::Palette(_) => token,
        Content::Toolbar(frame) | Content::Menu(frame) => frame,
    };
    if matches!(content, Content::Menu(_)) && crate::recognition::owns(frame) {
        close_menu();
        crate::recognition::command(frame, op, id, value);
        return;
    }
    if op == "manage" {
        if matches!(content, Content::Menu(_)) {
            close_menu();
        }
        if LIVE.with_borrow(|m| m.palette.as_ref().is_some_and(|s| s.id == frame)) {
            palette::command(frame, "close", "", "");
        } else {
            bubbles::command(frame, "close");
        }
        crate::platform::manage_follow_ups();
        return;
    }
    if op == "menu" {
        open_menu(frame, id, value);
        return;
    }
    if LIVE.with_borrow(|m| m.palette.as_ref().is_some_and(|s| s.id == frame)) {
        if matches!(content, Content::Menu(_)) {
            close_menu();
        }
        palette::command(frame, op, id, value);
        return;
    }
    if op == "close" || id == frame.to_string() {
        bubbles::command(frame, op);
    }
}

/// A matching native window must not be mistaken for an outside click.
/// Escape closes a nested menu before dismissing its parent.
pub(crate) fn andthen_input_pointer(number: i64) -> bool {
    pointer_hit(number, true)
}

pub(crate) fn pointer_hit(number: i64, dismiss: bool) -> bool {
    if number < 0 {
        return close_menu();
    }
    let hit = LIVE.with_borrow(|m| {
        let owns = |s: &Option<Surface>| {
            s.as_ref().and_then(|s| window_number(s.panel.as_ref()?)) == Some(number)
        };
        (
            owns(&m.menu),
            owns(&m.toolbar),
            owns(&m.hint),
            owns(&m.palette) || owns(&m.progress),
        )
    });
    if dismiss && !hit.0 {
        close_menu();
    }
    hit.0 || hit.1 || hit.2 || hit.3
}

pub(crate) fn hint(
    hint: Hint,
    kind: i32,
    reserved: Rect,
) -> Option<async_channel::Sender<Vec<u8>>> {
    cancel_hint();
    let screen = area(mouse())?;
    let area = Rect::new(
        screen.x + 16.,
        screen.y + 16.,
        screen.width - 32.,
        screen.height - 32.,
    );
    let mut frame = Rect::new(area.right() - 48., area.y, 48., 48.);
    if reserved.width > 0. && frame.intersection(reserved).is_some() {
        frame.y = reserved.top() + 10.;
    }
    let kind = match kind {
        1 => "image",
        3 => "files",
        _ => "text",
    };
    let snapshot = State {
        mode: "hint".into(),
        kind: kind.into(),
        ..Default::default()
    };
    let id = mount(Content::Hint, andthen_input_fit(frame, area), snapshot)?;
    LIVE.with_borrow_mut(|m| {
        m.hint.as_mut().filter(|s| s.id == id)?.hint = Some(hint);
        Some(())
    })?;
    let scheduled = andthen_application::workspace::jobs::task(async move {
        platform::input_delay(Duration::from_secs(5)).await;
        let old = LIVE.with_borrow_mut(|m| m.hint.take_if(|s| s.id == id));
        hide(old);
        Ok(())
    });
    if !scheduled {
        cancel_hint();
        return None;
    }
    if kind != "image" {
        return None;
    }
    let (tx, rx) = async_channel::bounded(1);
    andthen_application::workspace::jobs::task(async move {
        if let Ok(image) = rx.recv().await
            && LIVE.with_borrow(|m| m.hint.as_ref().is_some_and(|s| s.id == id))
        {
            overlay::update(id, overlay::Frame::Input(Update::Thumbnail(image)));
        }
        Ok(())
    });
    Some(tx)
}

pub(crate) fn thumbnail(frame: u64, pixels: Vec<u8>) {
    if let Some(token) = LIVE.with_borrow(|m| {
        m.toolbar
            .as_ref()
            .filter(|s| matches!(s.content,Content::Toolbar(id) if id==frame))
            .map(|s| s.id)
    }) {
        overlay::update(token, overlay::Frame::Input(Update::Thumbnail(pixels)));
    }
}

pub(crate) fn open_menu(frame: u64, id: &str, value: &str) {
    let Ok(n) = id.parse::<usize>() else {
        return;
    };
    let size = if n == 0 {
        (340., 216.)
    } else {
        (272., 14. + 32. * n.min(13) as f64)
    };
    if let Some(bounds) = floating(size, mouse()) {
        let snapshot = State {
            mode: "menu".into(),
            menu: value.into(),
            ..Default::default()
        };
        mount(Content::Menu(frame), bounds, snapshot);
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn close_for(frame: u64) -> bool {
    LIVE.with_borrow(|m| {
        m.menu
            .as_ref()
            .is_some_and(|w| matches!(w.content,Content::Menu(owner) if owner==frame))
    }) && close_menu()
}
#[cfg(target_os = "macos")]
pub(crate) fn menu_hit(frame: u64, number: isize) -> bool {
    LIVE.with_borrow(|m| {
        m.menu.as_ref().is_some_and(|w| {
            matches!(w.content,Content::Menu(owner) if owner==frame)
                && w.panel
                    .as_ref()
                    .and_then(Panel::screen_id)
                    .is_some_and(|n| n as isize == number)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{Popup, Receiver, Rect};

    #[test]
    fn only_the_receiving_window_can_borrow_focus_until_the_request_ends() {
        let ticket = std::rc::Rc::new(());
        let receiver = Receiver {
            window: 17,
            request: std::rc::Rc::downgrade(&ticket),
        };
        assert!(receiver.focused(17));
        assert!(!receiver.focused(18));
        assert!(!receiver.focused(0));
        drop(ticket);
        assert!(!receiver.focused(17));
    }

    #[test]
    fn processing_popup_reserves_shadow_space_on_short_high_dpi_display() {
        let popup = Popup {
            anchor: Rect::new(-12., -190., 0., 0.),
            area: Rect::new(-1280., -720., 1274., 713.),
            ratio: 1.5,
        };
        let card_height = popup.max_height() - 2. * Popup::PADDING;
        assert_eq!(card_height, 451.);
        let frame = popup.measured_frame(card_height);
        assert_eq!(frame.height, 712.5);
        assert_eq!(frame.width, 759.);
        assert!(popup.area.encloses(frame));
    }

    #[test]
    fn processing_popup_can_grow_after_loading_and_shrink_again() {
        let popup = Popup {
            anchor: Rect::new(500., 800., 0., 0.),
            area: Rect::new(0., 0., 1440., 900.),
            ratio: 1.,
        };
        assert_eq!(popup.frame(420.).height, 420.);
        assert_eq!(popup.measured_frame(86.5).height, 111.);
        assert_eq!(popup.max_height(), 644.);
        assert_eq!(popup.measured_frame(620.).height, 644.);
        assert_eq!(popup.measured_frame(151.).height, 175.);
    }
}
