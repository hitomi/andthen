//! Clipboard, selection and nonactivating input overlays share one GPUI tree.
//! Content actions are bound to immutable source IDs. Only the host touches
//! accessibility, original transfer formats, the pasteboard or destinations.
mod actions;
pub(crate) mod active;
mod frames;
pub(crate) mod palette;
mod photo;
pub(crate) use actions::{action_width, choose_result, result_strip};
mod history;
mod invalidation;
pub(crate) use invalidation::removed;
mod list;
use crate::{
    library::style,
    overlay::{floating_tool as tool, send, toolbar},
};
#[cfg(not(windows))]
use actions::Menu;
#[cfg(windows)]
pub(crate) use actions::{Menu, resolve as popup_menu};
use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme, Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    spinner::Spinner,
    text::TextView,
};
use gpui_kit_assets::IconName as I;
use std::{collections::HashMap, sync::Arc};

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if crate::english() { en } else { zh }
}
fn thumbnail_image(bytes: Vec<u8>) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    let format = if bytes.starts_with(&[0xff, 0xd8]) {
        ImageFormat::Jpeg
    } else {
        ImageFormat::Png
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}
fn surface(cx: &App) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .rounded(px(17.))
        .border_1()
        .border_color(style::edge(cx))
        .bg(style::paper(cx))
        .text_size(px(13.))
        .text_color(cx.theme().foreground)
        .overflow_hidden()
}
fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(6.))
}
fn subtle(cx: &App) -> Div {
    div()
        .text_size(px(11.))
        .text_color(cx.theme().muted_foreground)
}
fn simple(t: u64, op: &'static str, title: &'static str) -> Button {
    Button::new(op)
        .small()
        .label(title)
        .on_click(move |_, _, _| send(t, op, "", ""))
}
fn action(t: u64, op: &'static str, icon: I, title: &'static str, id: &str) -> Button {
    let id = id.to_owned();
    tool(op, icon, title).on_click(move |_, _, _| send(t, op, &id, ""))
}
fn picture(image: &Arc<Image>) -> impl IntoElement {
    img(image.clone())
        .size_full()
        .object_fit(ObjectFit::Contain)
}
fn kind_icon(s: &str) -> I {
    match s {
        "files" => I::Files,
        "image" => I::Image,
        _ => I::TextAlignStart,
    }
}

#[derive(Default)]
pub(crate) struct State {
    mode: String,
    kind: String,
    menu: String,
    rows: Vec<Entry>,
    queue: Option<Vec<Queued>>,
    preview: Option<Preview>,
    review: Option<u64>,
    deletion: Option<Removal>,
    selected: String,
    error: String,
    retry_plain: Option<uuid::Uuid>,
    retry_progress: bool,
    query: String,
    category: String,
    cycle: String,
    target: String,
    empty: String,
    count: String,
    access: bool,
    more: bool,
    previous: bool,
    searching: bool,
    filtered: bool,
    paste: bool,
    focus: usize,
    serial: usize,
    caption: Option<u64>,
    next: String,
    text: String,
    status: String,
}
#[derive(Default)]
struct Entry {
    frame: Option<u64>,
    id: String,
    text: String,
    kind: String,
    app: String,
    date: String,
    code: bool,
    pinned: bool,
    favorite: bool,
    version: i64,
}
struct Queued {
    frame: Option<u64>,
    id: String,
    title: String,
    drag: String,
    format: String,
}
struct Removal {
    id: String,
    title: String,
    details: String,
    review_ids: Vec<String>,
    all: bool,
}
#[derive(Default)]
struct Preview {
    target: Option<std::rc::Rc<actions::Bound>>,
    frame: Option<u64>,
    id: String,
    kind: String,
    title: String,
    text: String,
    url: String,
    created: String,
    last: String,
    format: String,
    issue: String,
    rich: String,
    suggestion: String,
    suggested: String,
    top: bool,
    favorite: bool,
    video: bool,
    can_disable: bool,
    qr: bool,
    events: Vec<Event>,
    event_total: usize,
    event_offset: usize,
    files: Vec<File>,
    pinned: usize,
    actions: Vec<Choice>,
}
struct Event {
    id: String,
    app: String,
    format: String,
    date: String,
    copy: bool,
    selected: bool,
}
struct File {
    path: String,
    detail: String,
    readable: bool,
}
pub(crate) use andthen_application::editor::menu::Button as Choice;

pub(crate) enum Update {
    State(Box<State>),
    Thumbnail(Vec<u8>),
}
impl Update {
    pub(crate) fn state(state: State) -> Self {
        Self::State(Box::new(state))
    }
}

pub(crate) struct Quick {
    token: u64,
    processing: Option<Entity<crate::operations::Panel>>,
    data: State,
    field: Entity<InputState>,
    serial: usize,
    scroll: UniformListScrollHandle,
    queue: ScrollHandle,
    menu: Menu,
    images: HashMap<String, Arc<Image>>,
    image: Option<Arc<Image>>,
    loading: usize,
    photo: photo::Photo,
}
impl Quick {
    pub(crate) fn new(token: u64, w: &mut Window, cx: &mut Context<Self>) -> Self {
        invalidation::observe(token, cx);
        active::bind(token, w.window_handle(), cx.weak_entity());
        #[cfg(windows)]
        {
            let owner = w.window_handle().window_id();
            let weak = cx.weak_entity();
            let interceptor = cx.intercept_keystrokes(move |event, w, cx| {
                // GPUI may not have processed the activation notification yet.
                // Dispatch is already scoped to the window receiving this key.
                if w.window_handle().window_id() != owner {
                    return;
                }
                let Some(view) = weak.upgrade() else {
                    return;
                };
                let s = view.read(cx);
                if s.processing.is_some() {
                    if event.keystroke.key == "escape"
                        && matches!(s.data.mode.as_str(), "selection" | "special")
                    {
                        crate::platform::processing_escape();
                    }
                    return;
                }
                let stroke = &event.keystroke;
                use andthen_application::preferences::{
                    hotkeys::windows::{ALT, CTRL, SHIFT},
                    tools::Shortcut,
                };
                use andthen_core::input::{self, Event};
                let mode = match s.data.mode.as_str() {
                    "quick" => 1,
                    "history" => 2,
                    "cycle" => 3,
                    "peek" => 4,
                    _ => return,
                };
                let key = match stroke.key.as_str() {
                    "escape" => input::ESCAPE,
                    "enter" => input::ENTER,
                    "up" => input::UP,
                    "down" => input::DOWN,
                    "left" => input::LEFT,
                    "right" => input::RIGHT,
                    "f" => input::FIND,
                    "v" => input::PASTE,
                    _ => 0,
                };
                let m = stroke.modifiers;
                let modifiers = (u32::from(m.control) * CTRL)
                    | (u32::from(m.alt) * ALT)
                    | (u32::from(m.shift) * SHIFT);
                let event = Event {
                    mode,
                    key,
                    marked: s.field.read(cx).is_composing(),
                    modified: modifiers != 0 || m.platform || m.function,
                    command_only: modifiers == CTRL && !m.platform && !m.function,
                    ..Event::default()
                };
                let code = if stroke.key.len() == 1 {
                    u32::from(stroke.key.as_bytes()[0].to_ascii_uppercase())
                } else {
                    0
                };
                if palette::key(s.token, event, Shortcut { code, modifiers }) {
                    cx.stop_propagation();
                }
            });
            cx.on_release(move |_, _| drop(interceptor)).detach();
        }
        cx.on_release(|s, cx| {
            s.photo.clear(cx);
            if let Some(old) = s.image.take() {
                old.release_asset(cx);
            }
            for (_, image) in s.images.drain() {
                image.release_asset(cx);
            }
        })
        .detach();
        let field = cx.new(|cx| {
            InputState::new(w, cx).placeholder(tr("搜索剪贴板历史", "Search clipboard history"))
        });
        cx.subscribe_in(&field, w, |s, field, event: &InputEvent, _, cx| {
            let f = field.read(cx);
            if matches!(event, InputEvent::Change)
                && !f.is_composing()
                && s.data.deletion.is_none()
                && (s.data.mode == "history" || s.data.searching)
                && f.value() != s.data.query
            {
                s.serial += 1;
                send(
                    s.token,
                    "query",
                    &s.data.focus.to_string(),
                    &format!("{}:{}", s.serial, f.value()),
                )
            }
        })
        .detach();
        Self {
            token,
            processing: None,
            data: State::default(),
            field,
            serial: 0,
            scroll: UniformListScrollHandle::new(),
            queue: ScrollHandle::new(),
            menu: Menu::default(),
            images: HashMap::new(),
            image: None,
            loading: 0,
            photo: photo::Photo::default(),
        }
    }
    fn replace_image(&mut self, next: Option<Arc<Image>>, cx: &mut App) {
        // Claim first: the old and new preview may share a decoded asset.
        if let Some(image) = &next {
            image.claim_asset(cx);
        }
        if let Some(old) = std::mem::replace(&mut self.image, next) {
            old.release_asset(cx);
        }
    }

    pub(crate) fn apply(&mut self, update: Update, w: &mut Window, cx: &mut Context<Self>) {
        let mut data = match update {
            Update::State(state) => *state,
            Update::Thumbnail(bytes) => {
                if matches!(self.data.mode.as_str(), "hint" | "special")
                    && (bytes.starts_with(&[0xff, 0xd8]) || bytes.starts_with(b"\x89PNG"))
                    && let Some(pic) = thumbnail_image(bytes)
                {
                    self.replace_image(Some(pic), cx);
                    cx.notify();
                }
                return;
            }
        };
        if let Some(ticket) = data.review {
            let id = ticket.to_string();
            data.deletion =
                if let Some(previous) = self.data.deletion.as_ref().filter(|p| p.id == id) {
                    Some(Removal {
                        id,
                        title: previous.title.clone(),
                        details: previous.details.clone(),
                        all: previous.all,
                        review_ids: Vec::new(),
                    })
                } else {
                    andthen_application::input::ClipboardFrame::deletion(ticket, crate::english())
                        .map(|r| Removal {
                            id,
                            title: r.title,
                            details: r.details,
                            review_ids: r.owners,
                            all: r.all,
                        })
                };
        }
        if let Some(removal) = data.deletion.as_mut() {
            if let Some(previous) = self.data.deletion.as_ref().filter(|p| p.id == removal.id) {
                removal.details = previous.details.clone();
            } else if let Some(live) = andthen_application::workspace::DesktopWorkspace::store()
                && let Some(review) = andthen_application::removal::Review::selection(
                    live,
                    std::mem::take(&mut removal.review_ids),
                )
            {
                let en = crate::english();
                let token = removal.id.clone();
                cx.spawn(async move |weak, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { review.impact(en) })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        let Some(target) = this.data.deletion.as_mut().filter(|p| p.id == token)
                        else {
                            return;
                        };
                        let mut detail = result.unwrap_or_else(|_| {
                            if en {
                                "Could not verify all original images."
                            } else {
                                "未能核对所有原件。"
                            }
                            .into()
                        });
                        if !detail.is_empty() {
                            detail.push_str(if en {
                                "\nOriginals require separate confirmation in Storage."
                            } else {
                                "\n在存储管理中另行确认清理原件。"
                            });
                            target.details.push('\n');
                            target.details.push_str(&detail);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            removal.review_ids = Vec::new();
        }
        if data.mode == "peek" {
            palette::attach_peek(&mut data);
        }
        if matches!(data.mode.as_str(), "history" | "quick" | "cycle")
            && let Some(page) = andthen_application::input::history::browser::current()
        {
            data.attach_browser(page);
        }
        data.attach_frames();
        self.native_details(&mut data, cx);
        self.load_photo(&mut data, cx);
        if data.deletion.is_none()
            && let Some(preview) = data.preview.as_mut()
        {
            preview.bind(self.token, self.data.preview.as_ref());
        }
        let menu = if data.mode == "menu" {
            actions::resolve(&data.menu)
        } else {
            Menu::default()
        };
        let frame = data.preview.as_ref().and_then(|p| p.frame);
        if frame != self.data.preview.as_ref().and_then(|p| p.frame) {
            if self.processing.take().is_some() {
                active::expand(self.token, false, cx);
            }
            self.replace_image(frames::thumbnail(frame), cx);
        }
        if data.mode == "menu" {
            self.replace_image(menu.picture.clone(), cx);
        }
        self.menu = menu;
        let versions: HashMap<_, _> = self.data.rows.iter().map(|r| (&r.id, r.version)).collect();
        let mut images = HashMap::new();
        for r in &data.rows {
            if let Some(image) = (versions.get(&r.id) == Some(&r.version))
                .then(|| self.images.remove(&r.id))
                .flatten()
                .or_else(|| frames::thumbnail(r.frame).inspect(|image| image.claim_asset(cx)))
            {
                images.insert(r.id.clone(), image);
            }
        }
        for (_, image) in self.images.drain() {
            image.release_asset(cx);
        }
        self.images = images;
        let refocus = data.focus != self.data.focus
            || data.mode != self.data.mode
            || data.searching && !self.data.searching;
        let selected = data.rows.iter().position(|r| r.id == data.selected);
        let scroll = refocus
            || data.selected != self.data.selected
            || data.query != self.data.query
            || data.category != self.data.category
            || selected
                != self
                    .data
                    .rows
                    .iter()
                    .position(|r| r.id == self.data.selected);
        if scroll && let Some(i) = selected {
            self.scroll
                .scroll_to_item(i + data.previous as usize, ScrollStrategy::Nearest);
        }
        if data.query != self.data.query || data.category != self.data.category {
            self.loading = 0
        }
        if let Some(entries) = &data.queue {
            if entries.len() > self.data.queue.as_ref().map_or(0, Vec::len) {
                self.queue.scroll_to_bottom()
            } else if scroll && let Some(i) = entries.iter().position(|e| e.id == data.selected) {
                self.queue.scroll_to_item(i)
            }
        }
        self.data = data;
        if self.data.serial >= self.serial || refocus {
            self.serial = self.data.serial;
            let field = self.field.read(cx);
            if !field.is_composing() && field.value() != self.data.query {
                self.field
                    .update(cx, |f, cx| f.set_value(self.data.query.clone(), w, cx));
            }
        }
        if refocus && (self.data.mode == "history" || self.data.searching) {
            self.field.update(cx, |f, cx| f.focus(w, cx));
            if self.data.mode == "history" && self.data.searching {
                send(self.token, "focused", &self.data.focus.to_string(), "")
            }
        }
        cx.notify();
    }
    fn hint(&self, cx: &App) -> Div {
        let t = self.token;
        surface(cx).justify_center().items_center().child(
            div()
                .id("hint")
                .cursor_pointer()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(4.))
                .rounded(px(13.))
                .hover(|s| s.bg(cx.theme().accent))
                .on_click(move |_, _, _| send(t, "peek", "", ""))
                .when_some(self.image.as_ref(), |d, i| d.child(picture(i)))
                .when(self.image.is_none(), |d| {
                    d.child(Icon::new(kind_icon(&self.data.kind)).size(px(21.)))
                }),
        )
    }
    fn progress(&self, width: f32, cx: &App) -> Div {
        let t = self.token;
        let s = &self.data;
        let (next, title) = match s.next.as_str() {
            "skip" => ("skip", tr("跳过", "Skip")),
            "copy" => ("copy", tr("仅复制", "Copy only")),
            _ => (
                "advance",
                if !s.retry_progress {
                    tr("下一条", "Next")
                } else {
                    tr("重试", "Retry")
                },
            ),
        };
        let info = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(div().truncate().child(s.text.clone()))
            .when(!s.status.is_empty(), |d| {
                d.child(subtle(cx).line_clamp(2).child(s.status.clone()))
            });
        let buttons = || {
            row()
                .flex_shrink_0()
                .when(s.access && next == "copy", |d| {
                    d.child(action(
                        t,
                        "access",
                        I::Accessibility,
                        tr("设置直接粘贴权限", "Allow direct paste"),
                        "",
                    ))
                })
                .child(simple(t, next, title).primary())
                .child(simple(t, "cancel", tr("取消剩余", "Cancel remaining")).ghost())
        };
        surface(cx)
            .p(px(9.))
            .justify_center()
            .gap_1()
            .child(
                row()
                    .child(subtle(cx).child(s.count.clone()))
                    .child(info)
                    .when(width >= 440., |d| d.child(buttons())),
            )
            .when(width < 440., |d| {
                d.child(row().justify_end().child(buttons()))
            })
    }
}
impl Render for Quick {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _tips = crate::overlay::rendering_toolbar(w);
        if let Some(panel) = &self.processing {
            #[cfg(windows)]
            {
                use active::Popup;
                let token = self.token;
                let popup = Popup::current(token);
                // The first frame may still be the toolbar or a loading indicator.
                // Measure against the display limit, never the last window height.
                return div()
                    .w_full()
                    .h(px(popup.map_or(Popup::MAX_HEIGHT, Popup::max_height)))
                    .p(px(Popup::PADDING))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_size(px(13.))
                    .text_color(cx.theme().foreground)
                    .child(panel.clone())
                    .on_children_prepainted(move |children, _, cx| {
                        if let (Some(layout), Some(child)) = (popup, children.first())
                            && child.size.height > px(0.)
                        {
                            layout.fit(token, child.size.height.into(), cx);
                        }
                    });
            }
            #[cfg(target_os = "macos")]
            return surface(cx).child(panel.clone());
        }
        let width = f32::from(w.viewport_size().width);
        match self.data.mode.as_str() {
            "menu" => self.draw_menu(cx),
            "hint" => self.hint(cx),
            "progress" => self.progress(width, cx),
            "history" => self.history(width, cx),
            "quick" | "cycle" => self.quick(cx),
            "peek" => self.peek(width, cx),
            _ => self.bar(width, cx),
        }
    }
}
