//! Conversation jobs belong to a workspace. GPUI windows are replaceable views
//! of a job; a worker never needs an AppKit handle or a borrowed GPUI context.
mod media;
#[cfg(windows)]
pub(crate) use media::decode as decode_image;

use crate::{overlay, platform};
use andthen_application::ai::{
    delivery::{Clipboard, System},
    directory, presenter,
    runner::{Runner, View},
};
use andthen_application::workspace::DesktopWorkspace;
use gpui::App;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

enum Event {
    Wake(u64),
    Refresh,
    Images(u64),
    Project(u64),
    Reveal(u64),
    Navigate(&'static str),
}

struct Services {
    session: u64,
    tx: async_channel::Sender<Event>,
}

impl System for Services {
    fn thumbnail(&self, bytes: &[u8]) -> Option<Arc<[u8]>> {
        media::thumbnail(bytes)
    }
    fn inline(&self, _: usize) -> Option<Vec<u8>> {
        None
    }
    fn convert(&self, bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
        media::convert(bytes)
    }
    fn time_label(&self, created: f64) -> String {
        jiff::Timestamp::from_second((created + 978_307_200.) as i64)
            .map(|t| {
                t.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%H:%M")
                    .to_string()
            })
            .unwrap_or_default()
    }
    fn key(&self, id: uuid::Uuid, endpoint: &str) -> Result<String, String> {
        platform::credential(id, endpoint)
    }
    fn wake(&self) {
        let _ = self.tx.try_send(Event::Wake(self.session));
    }
}

struct Conversation {
    key: u64,
    id: String,
    owner: Cell<u64>,
    runner: Rc<RefCell<Runner>>,
    selecting: Cell<bool>,
    window: Cell<bool>,
    queued: Cell<bool>,
    mounted: Cell<Option<async_channel::Sender<()>>>,
}

thread_local! {
    static LIVE:RefCell<HashMap<u64,Rc<Conversation>>>=RefCell::new(HashMap::new());
    static EVENTS: RefCell<Option<async_channel::Sender<Event>>>=const {RefCell::new(None)};
}

fn post(event: Event) {
    EVENTS.with_borrow(|q| {
        if let Some(tx) = q {
            let _ = tx.try_send(event);
        }
    });
}

pub(crate) fn has_windows() -> bool {
    LIVE.with_borrow(|m| {
        m.values().any(|s| {
            s.window.get()
                || !DesktopWorkspace::conversations().is_some_and(|d| d.can_release(s.key))
        })
    })
}

fn current(token: u64) -> Option<Rc<Conversation>> {
    let directory = DesktopWorkspace::conversations()?;
    LIVE.with_borrow(|m| {
        m.values()
            .find(|s| s.owner.get() == token && directory.owns(s.key))
            .cloned()
    })
}

pub(crate) fn install(cx: &mut App) {
    presenter::install(Some(presenter::Present {
        open: present,
        dismiss: overlay::dismiss_tips,
    }));
    let (tx, rx) = async_channel::unbounded();
    EVENTS.with_borrow_mut(|q| *q = Some(tx));
    cx.on_app_quit(|_| {
        presenter::install(None);
        EVENTS.with_borrow_mut(Option::take);
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            match event {
                Event::Wake(key) => {
                    let Some(session) = LIVE.with_borrow(|m| m.get(&key).cloned()) else {
                        continue;
                    };
                    if session.runner.borrow().is_removed()
                        || !andthen_application::workspace::DesktopWorkspace::conversations()
                            .is_some_and(|d| d.owns(key))
                    {
                        LIVE.with_borrow_mut(|m| m.remove(&key));
                        if session.window.get() {
                            overlay::close(session.owner.get());
                        }
                        post(Event::Refresh);
                        continue;
                    }
                    session.runner.borrow_mut().wake();
                    session.update();
                }
                Event::Refresh => cx.update(crate::library::refresh),
                Event::Navigate(route) => cx.update(|cx| crate::shell::show(route, true, cx)),
                Event::Reveal(key) => cx.update(|cx| {
                    let Some(session) = LIVE.with_borrow(|m| m.get(&key).cloned()) else {
                        return;
                    };
                    if let Ok(id) = session.id.parse()
                        && DesktopWorkspace::conversations()
                            .is_some_and(|d| d.expose(key, crate::english()))
                    {
                        crate::library::show_conversation(id, cx);
                    }
                }),
                Event::Project(key) => cx.update(|cx| {
                    let Some(session) = LIVE.with_borrow(|m| m.get(&key).cloned()) else {
                        return;
                    };
                    session.queued.set(false);
                    if current(session.owner.get()).is_none() {
                        return;
                    }
                    crate::shell::with_library(cx, |library, w, cx| {
                        library.apply_conversation(
                            &session.id,
                            || session.runner.borrow().view().frame,
                            w,
                            cx,
                        )
                    });
                }),
                Event::Images(token) => cx.update(|cx| media::select(token, cx)),
            }
        }
    })
    .detach();
}

impl Conversation {
    fn refresh_library(&self) {
        if self.runner.borrow_mut().take_refresh() {
            post(Event::Refresh);
        }
    }

    fn update(&self) {
        if !self.window.get()
            && let Some(directory) = DesktopWorkspace::conversations()
        {
            directory.update_draft(self.key);
        }
        self.refresh_library();
        if self.window.get() {
            overlay::refresh(self.owner.get());
        }
        if !self.queued.replace(true) {
            post(Event::Project(self.key));
        }
    }
}

pub(crate) fn new_draft() {
    let Some(tx) = EVENTS.with_borrow(Clone::clone) else {
        return;
    };
    let Some(ticket) = directory::stage_blank() else {
        return;
    };
    let token = overlay::reserve();
    let Some(scene) = directory::open_text(token, &ticket, crate::english()) else {
        return;
    };
    if attach(
        token,
        scene.id,
        false,
        Arc::new(Services { session: token, tx }),
        false,
    ) {
        post(Event::Reveal(token));
    }
}

pub(crate) fn discard(id: &str) -> bool {
    if library_token(id).is_none() {
        return false;
    }
    if let Ok(uuid) = id.parse()
        && let Some(directory) = DesktopWorkspace::conversations()
        && directory.discard_draft(uuid)
    {
        post(Event::Refresh);
        return true;
    }
    false
}

pub(crate) fn leave(id: &str) {
    let Some(token) = library_token(id) else {
        return;
    };
    let Some(session) = current(token) else {
        return;
    };
    if !session.window.get()
        && !session.selecting.get()
        && DesktopWorkspace::conversations().is_some_and(|d| d.can_release(session.key))
    {
        closed(token);
    }
}

pub(crate) fn open(ticket: String) {
    if let Ok(ticket) = ticket.parse() {
        presenter::open(ticket, None, None, true);
    }
}

fn present(request: presenter::Request) -> bool {
    let Some(tx) = EVENTS.with_borrow(Clone::clone) else {
        return false;
    };
    let token = overlay::reserve();
    let Some(scene) = directory::launch(
        token,
        &request.ticket.to_string(),
        crate::english(),
        request.template,
        request.arguments,
        request.offer,
    ) else {
        return false;
    };
    let tip = scene.tip;
    if !attach(
        token,
        scene.id,
        tip,
        Arc::new(Services { session: token, tx }),
        true,
    ) {
        return false;
    }
    if let Some(session) = current(token) {
        session.mounted.set(request.mounted);
    } else {
        closed(token);
        return false;
    }
    let (width, height) = if tip { (336., 46.) } else { (492., 540.) };
    if overlay::launch(token, !tip, width, height) {
        return true;
    }
    closed(token);
    false
}

fn clipboard() -> Option<Clipboard> {
    Some(Clipboard {
        text: Some(platform::clipboard_text()?),
        app: None,
    })
}

/// Do not start a request on launch failure or before a user can see it.
pub(crate) fn ready(token: u64) {
    let Some(session) = current(token) else {
        return;
    };
    if let Some(ready) = session.mounted.take()
        && ready.try_send(()).is_err()
    {
        // The requesting preview retired before this frame was accepted.
        // Release the staged material without starting the conversation.
        closed(token);
        overlay::close(token);
        return;
    }
    if session.runner.borrow_mut().start(clipboard) {
        session.update();
    }
}

fn attach(token: u64, id: String, tip: bool, service: Arc<Services>, window: bool) -> bool {
    let Some(directory) = andthen_application::workspace::DesktopWorkspace::conversations() else {
        return false;
    };
    let Some(runner) = Runner::attach(&id, crate::english(), tip, service)
        .and_then(|r| directory.activate(token, r))
    else {
        directory::abandon(token);
        return false;
    };
    let conversation = Rc::new(Conversation {
        key: token,
        id,
        runner,
        window: Cell::new(window),
        queued: Cell::new(false),
        mounted: Cell::default(),
        owner: Cell::new(token),
        selecting: Cell::new(false),
    });
    LIVE.with_borrow_mut(|m| m.insert(token, conversation));
    true
}

pub(crate) fn library_token(id: &str) -> Option<u64> {
    let directory = DesktopWorkspace::conversations()?;
    LIVE.with_borrow(|m| {
        m.values()
            .find(|s| s.id == id && directory.owns(s.key))
            .map(|s| s.owner.get())
    })
}

pub(crate) fn library_frame(id: &str) -> Option<andthen_application::ai::chat::Frame> {
    Some(view(library_token(id)?)?.frame)
}

/// A concurrent floating job always wins over the older disk image.
pub(crate) fn loaded(id: &str, result: directory::Loaded) -> andthen_application::ai::chat::Frame {
    if let Some(frame) = library_frame(id) {
        return frame;
    }
    let token = overlay::reserve();
    if let Some(tx) = EVENTS.with_borrow(Clone::clone) {
        let service = Arc::new(Services { session: token, tx });
        if result.install(token, |stamp| service.time_label(stamp))
            && attach(token, id.to_owned(), false, service, false)
            && let Some(frame) = library_frame(id)
        {
            return frame;
        }
    }
    Arc::new(andthen_application::ai::chat::Chat {
        issue: crate::library::label("无法读取会话", "Cannot read conversation").into(),
        ..Default::default()
    })
}

pub(crate) fn view(token: u64) -> Option<View> {
    let session = current(token)?;
    let view = session.runner.borrow().view();
    Some(view)
}

pub(crate) fn allow_close(token: u64) -> bool {
    let Some(session) = current(token) else {
        return true;
    };
    let Ok(mut runner) = session.runner.try_borrow_mut() else {
        return false;
    };
    let approved = runner.close();
    drop(runner);
    if approved {
        session.refresh_library();
    } else {
        session.update();
    }
    approved
}

pub(crate) fn closed(token: u64) {
    let Some(session) = current(token) else {
        return;
    };
    LIVE.with_borrow_mut(|m| m.remove(&session.key));
    session.runner.borrow_mut().close();
    session.refresh_library();
    directory::abandon(session.key);
}

pub(crate) fn command(token: u64, op: &str, id: &str, value: &str) {
    let Some(session) = current(token) else {
        return;
    };
    if id != session.id && !(id.is_empty() && matches!(op, "chat.new" | "close")) {
        return;
    }
    match op {
        "close" => {
            if allow_close(token) {
                overlay::close(token);
            }
        }
        "chat.new" => {
            if let Some(ticket) = directory::stage_blank() {
                open(ticket);
            }
        }
        "chat.manage" => post(Event::Navigate("followUps")),
        "chat.settings" => post(Event::Navigate("tab.ai")),
        "chat.images" if value == "add" => {
            if !session.selecting.replace(true) {
                post(Event::Images(token));
            }
        }
        "pin" => {
            let Some(v) = view(token) else {
                return;
            };
            if v.actionable && !value.is_empty() && value == v.output {
                andthen_application::pins::registry::managed::pin_result(&v.answer);
            }
        }
        "editor" | "expand" => {
            if !session.runner.borrow().view().tip {
                if session.window.replace(false) {
                    session.owner.set(overlay::reserve());
                    post(Event::Reveal(session.key));
                    overlay::close(token);
                }
                return;
            }
            let next = overlay::reserve();
            if overlay::launch(next, true, 492., 540.) {
                session.owner.set(next);
                session.runner.borrow_mut().command("expand", "", || None);
                overlay::close(token);
            }
        }
        _ => {
            let changed = session.runner.borrow_mut().command(op, value, clipboard);
            if changed {
                session.update();
            }
        }
    }
}
