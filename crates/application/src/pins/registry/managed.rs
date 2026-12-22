//! Window identity, durable state, and gesture transitions are shared across
//! media types. The desktop renderer resolves a live instance on demand.
mod content;
#[cfg(test)]
pub(crate) use content::REPAIR;
pub use content::SelectionRequest;
pub(crate) use content::{Payload, append_pending, available, unresolved_copies};
mod inspector;
pub use inspector::{Change, Sampling, sampling};
mod orientation;
pub use orientation::{Direction, orient};
mod picture;
mod publication;
use super::{Action, Key, Member, Registry, close, manager::Row, open};
pub use crate::pins::layout::Monitor;
pub use crate::pins::recovery::BytesRef;
use crate::{
    pins::{
        Command, Editor, Settings, Window, Write,
        layout::{Anchors, Placement},
        recovery::journal::Journal,
        travel::{Sample, andthen_pin_travel},
    },
    recording::media::playback::MovieStamp,
    workspace::{Application, DesktopWorkspace},
};
use andthen_core::{
    Point, Rect,
    pins::session::{Activity, andthen_pin_access},
};
pub(in crate::pins) use picture::Picture;
#[cfg(test)]
pub(in crate::pins) use picture::fixture_image;
pub use picture::{
    ImageSession, ImageSource, colors, effect, original, set_effect, set_grayscale, store_colors,
    thumbnail,
};
pub(crate) use picture::{PreparedPin, from_library};
pub use publication::RasterInfo;
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::{Arc, mpsc},
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub struct Host {
    pub screens: fn() -> Vec<Monitor>,
    pub mouse: fn() -> Point,
    pub english: fn() -> bool,
    pub open: fn(&str) -> bool,
    pub checkpoint: fn(&str) -> bool,
    pub refresh: fn(&str),
}
thread_local! {static HOST:Cell<Option<Host>> = const {Cell::new(None)};}
pub(crate) fn english() -> bool {
    HOST.get().is_some_and(|host| (host.english)())
}
pub fn attach(port: Host) {
    HOST.set(Some(port));
}

#[derive(Default)]
pub(super) struct Sessions {
    pub(super) journal: Option<Arc<Journal>>,
    rows: HashMap<Key, Instance>,
    writer: Option<mpsc::Sender<WriteJob>>,
    thread: Option<std::thread::JoinHandle<()>>,
    copies: Copies,
}

impl Drop for Sessions {
    fn drop(&mut self) {
        // Release the journal's last catalog lease before a subsequent
        // workspace opens the same files and verifies their identity.
        self.writer.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(in crate::pins) fn connect(registry: &mut Registry, journal: Arc<Journal>) {
    if registry.managed.journal.is_none() {
        registry.managed.journal = Some(journal);
    }
}

pub(super) fn register(app: &Application) {
    if app.pins.borrow().managed.journal.is_none()
        && let Some(store) = app.store()
    {
        let journal = Arc::new(Journal::new(store));
        connect(&mut app.pins.borrow_mut(), journal);
    }
}

/// Recover the current workspace before mounting its GPUI pin windows.
pub fn restore_workspace() -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    register(&app);
    recover(&app.pins) == 0
}

/// Reuse the same drain/retry barrier as native shutdown. Never proceed if
/// a window editor is composing or its last durable write failed.
pub fn checkpoint_workspace() -> bool {
    DesktopWorkspace::application().is_some_and(|app| checkpoint(&app))
}

/// Shutdown cuts off public workspace lookup before it drains native work.
/// Do not reacquire the application from a UI session at this boundary.
pub(crate) fn checkpoint(app: &Application) -> bool {
    let mut ready = true;
    super::Driver {
        registry: &app.pins,
        deliver: |event: super::Event| {
            ready &= !matches!(
                event.action,
                Action::Composition | Action::Markup | Action::WriteFailed
            );
            true
        },
    }
    .run(1, &[]);
    ready && app.pins.borrow().managed.copies.lock().unwrap().is_empty()
}

pub fn visibility(op: &str) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let code = match op {
        "pins.hide" => 4,
        "pins.show" => 5,
        "pins.toggle" => 6,
        "pins.interactive" => 7,
        _ => return false,
    };
    super::Driver {
        registry: &app.pins,
        deliver: |_| true,
    }
    .run(code, &[]);
    true
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Sheet {
    id: String,
    created: plist::Date,
    #[serde(rename = "sourceID")]
    source: Option<String>,
    #[serde(default)]
    bound_note: bool,
    placement: Placement,
    icon: Option<Placement>,
    opacity: f64,
    font_size: f64,
    pass: bool,
    hidden: bool,
    // Only populated while reading/writing the standalone plist. The live
    // string is shared by the draft, registry and asynchronous save.
    text: Option<String>,
    video: Option<Movie>,
    sampling: plist::Dictionary,
    #[serde(default)]
    direction: orientation::Position,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Movie {
    pub(crate) path: String,
    pub(crate) stamp: MovieStamp,
    pub(crate) seconds: f64,
    pub(crate) muted: bool,
    #[serde(default)]
    pub(crate) looping: bool,
}

impl Movie {
    fn name(&self) -> &str {
        std::path::Path::new(&self.path)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
    }
}

impl Sheet {
    fn settings(&self) -> Settings {
        Settings {
            opacity: self.opacity,
            font: self.font_size,
            hidden: self.hidden,
            pass: self.pass,
        }
    }
    fn anchors(&self) -> Anchors {
        Anchors {
            placement: self.placement.clone(),
            icon: self.icon.clone(),
        }
    }
}

enum Job {
    Save(
        Key,
        Option<Key>,
        Box<Sheet>,
        Option<Arc<str>>,
        Option<Picture>,
    ),
    Remove(Key),
    Barrier(mpsc::Sender<()>),
}
type Copies = Arc<std::sync::Mutex<HashMap<Key, (Uuid, Option<Job>)>>>;

/// A revision changes as soon as a new document, layout or removal is
/// enqueued. Only that revision may be offered for retry by the workspace.
struct WriteJob {
    job: Job,
    receipt: Option<(Key, Uuid, Copies, async_channel::Sender<()>)>,
}
impl WriteJob {
    fn run(self, journal: &Journal) {
        if let Some((id, version, updates, _)) = &self.receipt
            && updates
                .lock()
                .unwrap()
                .get(id)
                .is_none_or(|(current, _)| current != version)
        {
            return;
        }
        let result = self.job.run(journal);
        let Some((id, version, updates, done)) = self.receipt else {
            return;
        };
        let mut pending = updates.lock().unwrap();
        if pending.get(&id).is_some_and(|(v, _)| *v == version) {
            if result.is_ok() {
                pending.remove(&id);
            } else {
                pending.insert(id, (version, Some(self.job)));
            }
        }
        drop(pending);
        if result.is_err() {
            let _ = done.try_send(());
        }
    }
}
impl Job {
    fn run(&self, j: &Journal) -> Result<(), i32> {
        match self {
            Self::Barrier(done) => {
                let _ = done.send(());
                Ok(())
            }
            Self::Remove(id) => j.submit(*id, None, None),
            Self::Save(id, source, sheet, text, picture) => {
                let mut doc = (**sheet).clone();
                doc.text = text.as_ref().map(|s| s.to_string());
                let mut bytes = Vec::new();
                plist::to_writer_binary(&mut bytes, &doc).map_err(|_| -2)?;
                if let Some(pic) = picture {
                    j.save_picture(*id, *source, &bytes, pic)
                } else {
                    j.submit(*id, *source, Some(&bytes))
                }
            }
        }
    }
}
impl Sessions {
    // Drain before the native-media journal retries the common outbox.
    // In particular no old Save can overtake a close or a library switch.
    fn submit(&mut self, job: Job) {
        let Some(j) = self.journal.as_ref() else {
            return;
        };
        let receipt = match &job {
            Job::Barrier(_) => None,
            Job::Save(id, ..) | Job::Remove(id) => {
                let version = Uuid::new_v4();
                self.copies.lock().unwrap().insert(*id, (version, None));
                let (done, wait) = async_channel::bounded(1);
                let origin = Arc::downgrade(j);
                crate::workspace::jobs::task(async move {
                    if wait.recv().await.is_ok()
                        && let Some(app) = DesktopWorkspace::application()
                        && let Some(active) = origin.upgrade()
                        && connected(&active)
                    {
                        app.library.notify_commit();
                    }
                    Ok(())
                });
                Some((*id, version, self.copies.clone(), done))
            }
        };
        let job = WriteJob { job, receipt };
        if self.writer.is_none() {
            let (tx, rx) = mpsc::channel::<WriteJob>();
            let writer = j.clone();
            if let Ok(thread) = std::thread::Builder::new()
                .name("pin recovery".into())
                .spawn(move || {
                    for job in rx {
                        job.run(&writer);
                    }
                })
            {
                self.writer = Some(tx);
                self.thread = Some(thread);
            }
        }
        let job = if let Some(w) = &self.writer {
            match w.send(job) {
                Ok(()) => return,
                Err(e) => e.0,
            }
        } else {
            job
        };
        job.run(j);
    }
    fn drain(&mut self) {
        if self.writer.is_some() {
            let (tx, rx) = mpsc::channel();
            self.submit(Job::Barrier(tx));
            let _ = rx.recv();
        }
    }
}
type MountReceipt = Box<dyn FnOnce(bool)>;
enum Content {
    Text(Arc<str>, Option<i64>),
    Movie(Movie),
    Image(Picture, bool),
}

struct Instance {
    number: usize,
    image: Option<Point>,
    // The journal borrows immutable Arc-backed layers. Completing a write
    // must not consume the only copy available to the next pin command.
    picture: Option<Picture>,
    picture_editor: std::rc::Weak<ImageSession>,
    picture_dirty: bool,
    turning: Option<Uuid>,
    sample: bool,
    progress_dirty: bool,
    sheet: Sheet,
    lifecycle: Window,
    frame: Rect,
    note: Option<Key>,
    conversion: Option<(u64, crate::notes::Save)>,
    editing: bool,
    composing: bool,
    insertion: u64,
    speed: Option<f64>,
    mounted: bool,
    on_mount: Option<MountReceipt>,
}

fn insert(
    app: &Application,
    sheet: Sheet,
    content: Content,
    screens: &[Monitor],
    on_mount: Option<MountReceipt>,
) -> bool {
    // Only a replay can enter without a first-frame receipt.
    let created = on_mount.is_some();
    let Some(host) = HOST.get() else { return false };
    let Some(id) = Key::parse(&sheet.id) else {
        return false;
    };
    let source = sheet.source.as_deref().and_then(Key::parse);
    let key = sheet.id.clone();
    let note = source.filter(|_| matches!(content, Content::Text(_, Some(_))));
    let mut sample = false;
    let mut image = None;
    let mut picture = None;
    {
        let mut r = app.pins.borrow_mut();
        if r.managed.journal.is_none() {
            return false;
        }
        if r.windows.iter().any(|w| w.id == id) {
            return !created;
        }
        match content {
            Content::Text(text, version) => {
                if r.texts.put(id, text, version).is_none() {
                    return false;
                }
            }
            Content::Image(pic, show) => {
                let Some(size) = pic.size() else { return false };
                sample = show;
                image = Some(size);
                picture = Some(pic);
            }
            Content::Movie(_) => {}
        }
        let number = open(
            &mut r,
            Member {
                id,
                source: source.unwrap_or_default(),
                has_source: source.is_some(),
                note: note.unwrap_or_default(),
                has_note: note.is_some(),
                hidden: sheet.hidden,
                pass: sheet.pass,
            },
            image.is_some(),
        );
        let frame = sheet.anchors().project(screens);
        let lifecycle = Window::new(sheet.settings());
        r.managed.rows.insert(
            id,
            Instance {
                number,
                image,
                picture_editor: Default::default(),
                picture_dirty: created && picture.is_some(),
                turning: None,
                picture,
                sample,
                progress_dirty: false,
                sheet,
                lifecycle,
                frame,
                note,
                conversion: None,
                mounted: false,
                on_mount,
                editing: false,
                composing: false,
                insertion: 0,
                speed: None,
            },
        );
        publish(&mut r, id);
    }
    if (host.open)(&key) {
        return true;
    }
    // A synchronous rejection is returned directly to the caller.
    drop(unregister(&mut app.pins.borrow_mut(), id, false));
    false
}

pub(crate) fn report_mount(shown: bool) {
    if shown {
        return;
    }
    let message = if english() {
        "Could not display the pin. Try again."
    } else {
        "贴出失败，请重试。"
    };
    crate::workspace::jobs::task(async move { Err(message.to_owned()) });
}

/// The return value confirms queueing. A first-frame receipt is delivered
/// only for an accepted window, after GPUI draws or abandons its content.
#[cfg(test)]
pub(crate) fn pin_text_observed(
    text: Arc<str>,
    source: Option<Uuid>,
    anchor: Option<Rect>,
    done: Box<dyn FnOnce(bool)>,
) -> bool {
    create(text, source, anchor, None, done)
}

pub(crate) fn create(
    text: Arc<str>,
    source: Option<Uuid>,
    anchor: Option<Rect>,
    note_version: Option<i64>,
    on_mount: MountReceipt,
) -> bool {
    if text.is_empty() && note_version.is_none() {
        return false;
    }
    let (w, h) = crate::pins::text::viewport(&text);
    open_content(
        Content::Text(text, note_version),
        source,
        anchor,
        false,
        Point::new(w, h),
        on_mount,
    )
}

fn open_content(
    content: Content,
    source: Option<Uuid>,
    anchor: Option<Rect>,
    hidden: bool,
    size: Point,
    on_mount: MountReceipt,
) -> bool {
    let (Some(app), Some(host)) = (DesktopWorkspace::application(), HOST.get()) else {
        return false;
    };
    let screens = (host.screens)();
    let source = source.map(|v| Key {
        bytes: *v.as_bytes(),
    });
    let placement = match &content {
        Content::Image(pic, ..) if pic.capture.is_some() => {
            let Some(placement) = pic.capture.and_then(|r| Placement::captured(r, &screens)) else {
                return false;
            };
            placement
        }
        Content::Image(..) if anchor.is_some() => {
            let Some(frame) = anchor else { return false };
            let Some(home) = Monitor::best(frame, &screens) else {
                return false;
            };
            let occupied = app
                .pins
                .borrow()
                .managed
                .rows
                .values()
                .filter(|p| p.frame != frame && p.sheet.hidden == hidden)
                .map(|p| p.frame)
                .collect::<Vec<_>>();
            let beside = andthen_core::graphics::layout::comparison(home.area(), frame, &occupied);
            Placement::placed(
                home,
                beside,
                Point::new(beside.width, beside.height),
                false,
                false,
            )
        }
        _ => {
            let displays = screens.iter().map(Monitor::display).collect::<Vec<_>>();
            let kind = match &content {
                Content::Text(..) => 0,
                Content::Image(..) => 1,
                Content::Movie(..) => 2,
            };
            let (preview, preferred, display) = crate::pins::travel::Launch::pin(
                size,
                (host.mouse)(),
                anchor,
                app.pins.borrow().windows.len(),
                kind,
                &displays,
            );
            let Some(monitor) = screens.get(display) else {
                return false;
            };
            Placement::placed(monitor, preview, preferred, false, false)
        }
    };
    let sheet = Sheet {
        id: Key {
            bytes: *Uuid::new_v4().as_bytes(),
        }
        .name(),
        created: std::time::SystemTime::now().into(),
        source: source.map(Key::name),
        bound_note: matches!(&content, Content::Text(_, Some(_))),
        placement,
        icon: None,
        opacity: 1.,
        font_size: 15.,
        pass: false,
        hidden,
        text: None,
        video: if let Content::Movie(v) = &content {
            Some(v.clone())
        } else {
            None
        },
        sampling: picture::defaults(),
        direction: Default::default(),
    };
    insert(&app, sheet, content, &screens, Some(on_mount))
}

pub(in crate::pins) fn connected(journal: &Journal) -> bool {
    HOST.get().is_some()
        && DesktopWorkspace::application().is_some_and(|a| {
            a.pins
                .borrow()
                .managed
                .journal
                .as_deref()
                .is_some_and(|j| std::ptr::eq(j, journal))
        })
}
pub(in crate::pins) fn restore(journal: &Journal, bytes: &[u8], picture: Option<Picture>) -> bool {
    let (Some(app), Some(host)) = (DesktopWorkspace::application(), HOST.get()) else {
        return false;
    };
    let Ok(mut sheet) = plist::from_bytes::<Sheet>(bytes) else {
        return false;
    };
    if [
        sheet.text.is_some(),
        sheet.video.is_some(),
        picture.is_some(),
    ]
    .into_iter()
    .filter(|b| *b)
    .count()
        != 1
    {
        return false;
    }
    if !sheet.direction.valid() {
        return false;
    }
    let text = sheet.text.take().unwrap_or_default();
    // A validated replay has already checked each anchor and its UUID.
    let controls = andthen_core::pins::session::andthen_pin_restore(sheet.font_size, sheet.opacity);
    sheet.font_size = controls.font;
    sheet.opacity = controls.opacity;
    let source = sheet.source.as_deref().and_then(Key::parse);
    let note = source
        .filter(|_| sheet.bound_note && sheet.video.is_none() && picture.is_none())
        .and_then(|id| journal.note(id, app.library.drafts()).ok().flatten());
    let content = if let Some(pic) = picture {
        Content::Image(pic, false)
    } else if let Some(video) = &sheet.video {
        Content::Movie(video.clone())
    } else if let Some((note, version)) = note {
        Content::Text(note, Some(version))
    } else {
        Content::Text(text.into(), None)
    };
    insert(&app, sheet, content, &(host.screens)(), None)
}

fn publish(r: &mut Registry, id: Key) {
    let Some(p) = r.managed.rows.get(&id) else {
        return;
    };
    let Some(member) = r.windows.iter_mut().find(|w| w.id == id) else {
        return;
    };
    let s = &p.sheet;
    member.hidden = s.hidden;
    member.pass = s.pass;
    member.note = p.note.unwrap_or_default();
    member.has_note = p.note.is_some();
    member.has_source = false;
    if let Some(source) = s.source.as_deref().and_then(Key::parse) {
        member.source = source;
        member.has_source = true;
    }
    let row = r.views.entry(id).or_insert_with(|| Row {
        id: id.name(),
        ..Row::default()
    });
    row.hidden = s.hidden;
    row.pass = s.pass;
    row.note = p.note.is_some();
    row.folded = s.icon.is_some();
    row.mode = p.lifecycle.travel.mode;
    row.custom_speed = p.speed.map(|v| v as f32);
    if let Some(size) = p.image {
        row.editable = true;
        row.width = size.x as u32;
        row.height = size.y as u32;
        row.effect = match p
            .sheet
            .sampling
            .get("effect")
            .and_then(plist::Value::as_string)
        {
            Some("gray") => 1,
            Some("proof") => 2,
            _ => 0,
        };
        row.title = p.number.to_string();
    } else if let Some(video) = &s.video {
        row.video = true;
        row.title = video.name().to_owned()
    } else if let Some(body) = r.texts.get(id) {
        row.title = body.title()
    }
}

fn save(r: &mut Registry, id: Key) {
    let Some(p) = r.managed.rows.get_mut(&id).filter(|p| p.mounted) else {
        return;
    };
    let text = r.texts.get(id).map(|b| b.text);
    if text.is_none() && p.sheet.video.is_none() && p.image.is_none() {
        return;
    }
    let source = p.sheet.source.as_deref().and_then(Key::parse);
    p.progress_dirty = false;
    let job = Job::Save(
        id,
        source,
        Box::new(p.sheet.clone()),
        text,
        if std::mem::take(&mut p.picture_dirty)
            || r.managed.copies.lock().unwrap().contains_key(&id)
        {
            p.picture.clone()
        } else {
            None
        },
    );
    r.managed.submit(job);
}

/// Newly opened pins wait for the first frame before reporting success or saving.
pub fn awaiting_frame(owner: &str) -> bool {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return false;
    };
    app.pins
        .borrow()
        .managed
        .rows
        .get(&id)
        .is_some_and(|p| p.on_mount.is_some())
}

/// Consume the one-time sampling intent only after a GPUI window and
/// decoder have successfully mounted. Restoration never replays the intent.
pub fn mounted(owner: &str) -> bool {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return false;
    };
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    if p.mounted {
        return false;
    }
    p.mounted = true;
    let receipt = p.on_mount.take();
    let sample = std::mem::take(&mut p.sample);
    if receipt.is_some() {
        save(&mut r, id);
    }
    drop(r);
    if let Some(receipt) = receipt {
        receipt(true);
    }
    sample
}

fn unregister(r: &mut Registry, id: Key, forget: bool) -> Option<MountReceipt> {
    let instance = r.managed.rows.remove(&id)?;
    close(r, id);
    r.texts.forget(id);
    if forget && instance.on_mount.is_none() {
        r.managed.submit(Job::Remove(id));
    }
    instance.on_mount
}

pub fn failed(owner: &str) {
    if let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) {
        let receipt = unregister(&mut app.pins.borrow_mut(), id, false);
        if let Some(receipt) = receipt {
            receipt(false);
        }
    }
}
pub fn remove(owner: &str) -> bool {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return false;
    };
    let note = {
        let r = app.pins.borrow();
        let Some(p) = r.managed.rows.get(&id) else {
            return false;
        };
        if p.composing {
            return false;
        }
        p.note
    };
    if let Some(note) = note {
        let key = Uuid::from_bytes(note.bytes);
        app.library
            .handle_note(key, &crate::commands::BrowserEffect::SaveNote);
        if app
            .library
            .drafts()
            .note(key)
            .is_some_and(|n| n.failure.is_some())
        {
            return false;
        }
    }
    let mut r = app.pins.borrow_mut();
    if r.managed
        .rows
        .get(&id)
        .is_none_or(|p| p.composing || p.note != note)
    {
        return false;
    }
    let receipt = unregister(&mut r, id, true);
    drop(r);
    if let Some(receipt) = receipt {
        receipt(false);
    }
    true
}

pub struct View {
    pub frame: Rect,
    pub opacity: f64,
    pub font: f64,
    pub hidden: bool,
    pub pass: bool,
    pub folded: bool,
    pub note: Option<String>,
    pub editing: bool,
    pub composing: bool,
    pub insertion: u64,
    pub mode: u8,
    pub speed: f64,
    pub custom_speed: bool,
    pub pause: u8,
    pub pending: Option<u64>,
    pub video: bool,
    pub image: Option<Point>,
    pub turning: bool,
    pub reoriented: bool,
}

pub fn view(owner: &str) -> Option<View> {
    let app = DesktopWorkspace::application()?;
    let r = app.pins.borrow();
    let p = r.managed.rows.get(&Key::parse(owner)?)?;
    let motion = app
        .preferences
        .get()
        .map(|prefs| prefs.motion())
        .unwrap_or_default();
    Some(View {
        frame: p.frame,
        video: p.sheet.video.is_some(),
        image: p.image,
        turning: p.turning.is_some(),
        reoriented: p.sheet.direction != orientation::Position::default(),
        opacity: p.sheet.opacity,
        font: p.sheet.font_size,
        pass: p.sheet.pass,
        folded: p.sheet.icon.is_some(),
        hidden: p.sheet.hidden,
        note: p.note.map(Key::name),
        editing: p.editing,
        composing: p.composing,
        insertion: p.insertion,
        mode: p.lifecycle.travel.mode,
        speed: p.speed.unwrap_or(motion.speed),
        custom_speed: p.speed.is_some(),
        pause: motion.pause,
        pending: p.lifecycle.pending.then_some(p.lifecycle.generation),
    })
}

fn apply(r: &mut Registry, id: Key, cmd: Command) {
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return;
    };
    let step = p.lifecycle.apply(
        cmd,
        Editor {
            revision: -1,
            composing: p.composing,
            ..Default::default()
        },
    );
    let settings = step.settings;
    p.sheet.opacity = settings.opacity;
    p.sheet.font_size = settings.font;
    p.sheet.hidden = settings.hidden;
    p.sheet.pass = settings.pass;
    if matches!(step.write, Write::State | Write::Document) {
        save(r, id);
    }
    publish(r, id);
}

pub fn expire(owner: &str, generation: u64) {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    apply(&mut app.pins.borrow_mut(), id, Command::Timer(generation))
}

pub(super) fn changed(r: &mut Registry, id: Key) {
    if let Some(p) = r.managed.rows.get(&id) {
        let cmd = Command::Changed(p.sheet.settings());
        apply(r, id, cmd);
        // Enqueue only. The desktop presenter looks up its current view
        // after the note writer releases the registry borrow.
        if let Some(host) = HOST.get() {
            (host.refresh)(&id.name());
        }
    }
}

pub(super) fn route(registry: &RefCell<Registry>, id: Key, action: Action) -> bool {
    let mut r = registry.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    let cmd = match action {
        Action::Checkpoint => {
            p.lifecycle.pending |= p.progress_dirty;
            Command::Checkpoint
        }
        Action::Hide => Command::Visibility(true),
        Action::Show => Command::Visibility(false),
        Action::ClearPass => Command::Pass(false),
        Action::SyncNote => Command::Changed(p.sheet.settings()),
        Action::DetachNote => {
            p.note = None;
            p.sheet.bound_note = false;
            p.sheet.source = None;
            p.editing = false;
            p.composing = false;
            Command::Changed(p.sheet.settings())
        }
        _ => return false,
    };
    apply(&mut r, id, cmd);
    drop(r);
    if !matches!(action, Action::Checkpoint)
        && let Some(host) = HOST.get()
    {
        (host.refresh)(&id.name());
    }
    true
}

pub(in crate::pins) fn drain(registry: &RefCell<Registry>) {
    registry.borrow_mut().managed.drain()
}

pub fn manager(owner: &str, op: &str, value: &str) -> Option<(u8, f64)> {
    let app = DesktopWorkspace::application()?;
    let r = app.pins.borrow();
    let id = Key::parse(owner)?;
    r.managed.rows.get(&id)?;
    let action = r.views.get(&id)?.change(op, value).unwrap_or_default();
    Some((action.command, action.value))
}

fn convert(app: &Application, id: Key, host: Host) -> bool {
    let en = (host.english)();
    let owner = id.name();
    let Ok(request) = SelectionRequest::new(&owner) else {
        return false;
    };
    let (revision, previous) = {
        let r = app.pins.borrow();
        let Some(p) = r.managed.rows.get(&id).filter(|p| p.note.is_none()) else {
            return false;
        };
        let Some(body) = r.texts.get(id).filter(|b| !b.text.trim().is_empty()) else {
            return false;
        };
        let saved = p
            .conversion
            .as_ref()
            .filter(|(revision, _)| *revision == body.revision);
        (body.revision, saved.map(|(_, save)| save.clone()))
    };
    let Ok(save) =
        crate::notes::Save::submit(app, previous.as_ref(), || request.clone().selection())
    else {
        return false;
    };
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    p.conversion = Some((revision, save.clone()));
    drop(r);
    crate::workspace::jobs::task(async move {
        let result = save.receipt().await;
        let screens = (host.screens)();
        if !request.current() {
            return Ok(());
        }
        let reference = result.map_err(|error| error.message(en))?;
        let version = reference
            .version()
            .ok_or_else(|| crate::workspace::tasks::Error::Stale.message(en))?;
        let Some(app) = DesktopWorkspace::application() else {
            return Ok(());
        };
        let mut r = app.pins.borrow_mut();
        let Some(p) = r.managed.rows.get_mut(&id).filter(|p| p.note.is_none()) else {
            return Ok(());
        };
        let note = Key {
            bytes: reference.id().into_bytes(),
        };
        p.note = Some(note);
        p.conversion = None;
        p.sheet.source = Some(note.name());
        p.sheet.bound_note = true;
        p.editing = true;
        if p.sheet.icon.is_some() {
            p.adjust(3, p.frame, &screens);
        }
        r.texts.set_version(id, version as i64);
        changed(&mut r, id);
        Ok(())
    })
}

pub fn command(owner: &str, op: &str, value: &str) -> bool {
    let (Some(app), Some(id), Some(host)) = (
        DesktopWorkspace::application(),
        Key::parse(owner),
        HOST.get(),
    ) else {
        return false;
    };
    if op == "convert" {
        return convert(&app, id, host);
    }
    let screens = (host.screens)();
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    let moving = p.lifecycle.travel.mode != 0;
    let cmd = match op {
        "pass" => Command::Pass(!p.sheet.pass),
        "opacity" => Command::Opacity(value.parse().unwrap_or_default()),
        "font" => Command::Font(value.parse().unwrap_or_default()),
        "hide" => Command::Visibility(!p.sheet.hidden),
        "fold" if !p.composing => {
            if p.sheet.icon.is_none() {
                p.editing = false;
            }
            if !p.adjust(3, p.frame, &screens) {
                return false;
            }
            Command::Changed(p.sheet.settings())
        }
        "toggleEdit" if p.note.is_some() && !p.composing => {
            if p.sheet.icon.is_some() && !p.adjust(3, p.frame, &screens) {
                return false;
            }
            p.editing = !p.editing;
            return true;
        }
        "compose" if p.note.is_some() => {
            p.composing = value == "1";
            return true;
        }
        "task" if p.editing && !p.composing => {
            p.insertion = p.insertion.wrapping_add(1);
            return true;
        }
        "mode" => {
            let Ok(next @ 0..=3) = value.parse::<u8>() else {
                return false;
            };
            andthen_pin_travel(&mut p.lifecycle, Activity::default(), next, false);
            if moving && next == 0 {
                p.frame = p.sheet.anchors().project(&screens);
            }
            publish(&mut r, id);
            return true;
        }
        "speed" | "speedDefault" => {
            p.speed = value
                .parse::<f64>()
                .ok()
                .filter(|v| (0.25..=3.).contains(v));
            publish(&mut r, id);
            return true;
        }
        _ => return false,
    };
    apply(&mut r, id, cmd);
    true
}

impl Instance {
    fn adjust(&mut self, command: u8, frame: Rect, screens: &[Monitor]) -> bool {
        let mut a = self.sheet.anchors();
        if a.change(command, frame, screens, self.lifecycle.travel.mode != 0)
            .is_none()
        {
            return false;
        }
        self.frame = a.project(screens);
        self.sheet.placement = a.placement;
        self.sheet.icon = a.icon;
        let mode = self.lifecycle.travel.mode;
        andthen_pin_travel(&mut self.lifecycle, Activity::default(), mode, true);
        true
    }
}

pub fn position(owner: &str, frame: Rect, resize: bool) {
    let (Some(app), Some(id), Some(host)) = (
        DesktopWorkspace::application(),
        Key::parse(owner),
        HOST.get(),
    ) else {
        return;
    };
    let screens = (host.screens)();
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return;
    };
    if p.adjust(if resize { 2 } else { 1 }, frame, &screens) {
        let settings = p.sheet.settings();
        apply(&mut r, id, Command::Changed(settings));
    }
}

pub fn motion(
    owner: &str,
    screens: &[Monitor],
    activity: Activity,
    mouse: Point,
    elapsed: f64,
    speed: f64,
) -> Option<Rect> {
    if !andthen_pin_access(activity).moving {
        return None;
    }
    let app = DesktopWorkspace::application()?;
    let mut r = app.pins.borrow_mut();
    let p = r.managed.rows.get_mut(&Key::parse(owner)?)?;
    let screens = screens.iter().map(Monitor::display).collect::<Vec<_>>();
    let frame = p.frame;
    let preferred = Point::new(frame.width, frame.height);
    let next = p.lifecycle.travel.advance(
        Sample {
            activity,
            frame,
            preferred,
            pointer: mouse,
            elapsed,
            speed,
        },
        &screens,
    )?;
    p.frame = next.0;
    Some(p.frame)
}

pub fn detach(note: Uuid) {
    let Some(app) = DesktopWorkspace::application() else {
        return;
    };
    let ids = app
        .pins
        .borrow_mut()
        .plan(
            super::Batch::Notes,
            &[Key {
                bytes: note.into_bytes(),
            }],
        )
        .1;
    for id in ids {
        route(&app.pins, id, Action::DetachNote);
    }
}

/// All video pins enter through a verified recording playback ticket.
fn pin_verified_movie(video: Movie, source: Option<Uuid>, size: Point, done: MountReceipt) -> bool {
    if !std::path::Path::new(&video.path).is_absolute()
        || video.path.as_bytes().contains(&0)
        || !video.seconds.is_finite()
        || video.seconds < 0.
    {
        return false;
    }
    open_content(Content::Movie(video), source, None, false, size, done)
}

pub fn movie(owner: &str) -> Option<Movie> {
    let app = DesktopWorkspace::application()?;
    let r = app.pins.borrow();
    let video = r
        .managed
        .rows
        .get(&Key::parse(owner)?)?
        .sheet
        .video
        .as_ref()?;
    Some(video.clone())
}

pub fn progress(owner: &str, seconds: f64, muted: bool, looping: bool, playing: bool) {
    if !seconds.is_finite() || seconds < 0. {
        return;
    }
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return;
    };
    let Some(v) = p.sheet.video.as_mut() else {
        return;
    };
    let changed = v.seconds != seconds || v.muted != muted || v.looping != looping;
    v.seconds = seconds;
    v.muted = muted;
    v.looping = looping;
    // Never write at the player's 4 Hz progress cadence. A pause or an
    // explicit checkpoint advances the durable playhead.
    if changed || !playing && p.progress_dirty {
        let settings = p.sheet.settings();
        if playing {
            p.progress_dirty = true;
        } else {
            apply(&mut r, id, Command::Changed(settings));
        }
    }
}

pub fn reposition(owner: &str, screens: &[Monitor]) {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    let mut r = app.pins.borrow_mut();
    if let Some(p) = r.managed.rows.get_mut(&id) {
        p.frame = p.sheet.anchors().project(screens);
        let mode = p.lifecycle.travel.mode;
        andthen_pin_travel(&mut p.lifecycle, Activity::default(), mode, true);
    }
}

pub fn web_link(value: &str) -> bool {
    reqwest::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
}

pub fn title(owner: &str) -> Option<String> {
    let app = DesktopWorkspace::application()?;
    app.pins
        .borrow()
        .views
        .get(&Key::parse(owner)?)
        .map(|r| r.title.clone())
}

pub(super) fn blocked(registry: &RefCell<Registry>, id: Key) -> Option<Action> {
    let image = {
        let r = registry.borrow();
        let p = r.managed.rows.get(&id)?;
        if p.composing {
            return Some(Action::Composition);
        }
        p.image.is_some() && p.mounted
    };
    (image && HOST.get().is_none_or(|host| !(host.checkpoint)(&id.name())))
        .then_some(Action::Markup)
}

/// Deletion is a barrier for the affected windows, including a newly edited
/// image whose durable copy may still be in the writer's queue. Work is
/// proportional to open pins, even when clearing a large clipboard history.
pub(crate) fn preserve(
    registry: &RefCell<Registry>,
    sources: &std::collections::HashSet<[u8; 16]>,
) -> bool {
    let (targets, journal) = {
        let r = registry.borrow();
        let targets = r
            .windows
            .iter()
            .filter(|m| m.has_source && sources.contains(&m.source.bytes))
            .map(|m| (m.id, m.source))
            .collect::<Vec<_>>();
        (targets, r.managed.journal.clone())
    };
    if targets.is_empty() {
        return true;
    }
    let Some(journal) = journal else { return false };
    let mut ready = true;
    for &(id, _) in &targets {
        if !registry
            .borrow()
            .managed
            .rows
            .get(&id)
            .is_some_and(|p| p.mounted)
            || blocked(registry, id).is_some()
            || !route(registry, id, Action::Checkpoint)
        {
            ready = false;
        }
    }
    drain(registry);
    let affected = targets
        .iter()
        .map(|(_, source)| *source)
        .collect::<Vec<_>>();
    let blocked = {
        let registry = registry.borrow();
        let copies = registry.managed.copies.lock().unwrap();
        targets.iter().any(|(id, _)| copies.contains_key(id))
    };
    !blocked && journal.retry(Some(&affected)).is_ok() && ready
}

pub(crate) fn unlink(registry: &RefCell<Registry>, sources: &std::collections::HashSet<[u8; 16]>) {
    let linked = registry
        .borrow()
        .windows
        .iter()
        .filter(|w| w.has_note && sources.contains(&w.note.bytes))
        .map(|w| w.id)
        .collect::<Vec<_>>();
    for id in linked {
        route(registry, id, Action::DetachNote);
    }
}

impl Registry {
    pub(crate) fn composing(&self) -> bool {
        self.managed.rows.values().any(|p| p.composing)
    }
}

fn recover(registry: &RefCell<Registry>) -> i32 {
    let Some(journal) = registry.borrow().managed.journal.clone() else {
        return -2;
    };
    if !connected(&journal) {
        return -2;
    }
    if registry.borrow().restored {
        return 0;
    }
    registry.borrow_mut().restored = true;
    let mut issue = 0;
    let result = journal.restore_layout(|_| issue = -2);
    if let Err(code) = result {
        registry.borrow_mut().restored = false;
        return code;
    }
    issue
}
