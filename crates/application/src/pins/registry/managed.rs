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
use super::{Key, Registry, manager::Row};
pub use crate::pins::layout::Monitor;
pub use crate::pins::recovery::BytesRef;
use crate::{
    pins::{
        layout::{Anchors, Placement},
        recovery::journal::Journal,
        travel::{Sample, Travel, andthen_pin_travel},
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
pub(crate) use picture::{from_library, present_capture};
pub use publication::RasterInfo;
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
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
    pub(super) rows: HashMap<Key, Instance>,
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
    flush(&app.pins, None)
}

pub fn visibility(op: &str) -> bool {
    let Some(app) = DesktopWorkspace::application() else {
        return false;
    };
    let mut r = app.pins.borrow_mut();
    let hidden = match op {
        "pins.hide" => Some(true),
        "pins.show" => Some(false),
        "pins.toggle" => Some(r.managed.rows.values().any(|p| !p.sheet.hidden)),
        "pins.interactive" => None,
        _ => return false,
    };
    let mut changed = Vec::new();
    // Showing each window brings it forward. Queue updates in presentation order.
    let Registry {
        windows, managed, ..
    } = &mut *r;
    for &id in windows.iter() {
        let Some(pin) = managed.rows.get_mut(&id) else {
            continue;
        };
        match hidden {
            Some(hidden) if hidden != pin.sheet.hidden => pin.sheet.hidden = hidden,
            None if pin.sheet.pass && !pin.composing => pin.sheet.pass = false,
            _ => continue,
        }
        pin.schedule();
        changed.push(id);
    }
    drop(r);
    if let Some(host) = HOST.get() {
        for id in changed {
            (host.refresh)(&id.name());
        }
    }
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
    fn new(
        id: Key,
        source: Option<Key>,
        placement: Placement,
        hidden: bool,
        content: &Content,
    ) -> Self {
        Self {
            id: id.name(),
            created: std::time::SystemTime::now().into(),
            source: source.map(Key::name),
            bound_note: matches!(content, Content::Text(_, Some(_))),
            placement,
            icon: None,
            opacity: 1.,
            font_size: 15.,
            pass: false,
            hidden,
            text: None,
            video: if let Content::Movie(v) = content {
                Some(v.clone())
            } else {
                None
            },
            sampling: picture::defaults(),
            direction: Default::default(),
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

pub(super) struct Instance {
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
    thumbnail: Option<Arc<[u8]>>,
    generation: u64,
    pending: bool,
    travel: Travel,
    frame: Rect,
    pub(super) note: Option<Key>,
    pub(super) closing: bool,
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
    let key = sheet.id.clone();
    {
        let mut r = app.pins.borrow_mut();
        if r.managed.journal.is_none() {
            return false;
        }
        if r.managed.rows.contains_key(&id) {
            return !created;
        }
        if !r.install(id, sheet, content, screens, on_mount) {
            return false;
        }
    }
    if (host.open)(&key) {
        return true;
    }
    // A synchronous rejection is returned directly to the caller.
    drop(unregister(&mut app.pins.borrow_mut(), id, false));
    false
}

impl Registry {
    fn install(
        &mut self,
        id: Key,
        sheet: Sheet,
        content: Content,
        screens: &[Monitor],
        on_mount: Option<MountReceipt>,
    ) -> bool {
        let mut sample = false;
        let mut note = None;
        let mut image = None;
        let mut picture = None;
        match content {
            Content::Text(text, version) => {
                if self.texts.put(id, text, version).is_none() {
                    return false;
                }
                if version.is_some() {
                    note = sheet.source.as_deref().and_then(Key::parse);
                }
            }
            Content::Image(pic, show) => {
                let Some(size) = pic.size() else { return false };
                sample = show;
                image = Some(size);
                picture = Some(pic);
                self.images += 1;
            }
            Content::Movie(_) => {}
        }
        let frame = sheet.anchors().project(screens);
        self.windows.push(id);
        self.managed.rows.insert(
            id,
            Instance {
                number: self.images,
                image,
                picture_editor: Default::default(),
                picture_dirty: on_mount.is_some() && picture.is_some(),
                turning: None,
                picture,
                sample,
                progress_dirty: false,
                sheet,
                thumbnail: None,
                generation: 0,
                pending: false,
                travel: Travel::default(),
                frame,
                note,
                closing: false,
                conversion: None,
                mounted: false,
                on_mount,
                editing: false,
                composing: false,
                insertion: 0,
                speed: None,
            },
        );
        true
    }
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
    let sheet = Sheet::new(
        Key {
            bytes: Uuid::new_v4().into_bytes(),
        },
        source,
        placement,
        hidden,
        &content,
    );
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

impl Instance {
    fn schedule(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = true;
    }

    pub(super) fn source(&self) -> Option<Key> {
        self.sheet.source.as_deref().and_then(Key::parse)
    }

    fn title(&self, r: &Registry, id: Key) -> String {
        if self.image.is_some() {
            self.number.to_string()
        } else if let Some(video) = &self.sheet.video {
            video.name().to_owned()
        } else {
            r.texts.get(id).map(|body| body.title()).unwrap_or_default()
        }
    }

    pub(super) fn row(&self, r: &Registry, id: Key) -> Row {
        let size = self.image.unwrap_or_default();
        Row {
            id: self.sheet.id.clone(),
            title: self.title(r, id),
            hidden: self.sheet.hidden,
            pass: self.sheet.pass,
            note: self.note.is_some(),
            folded: self.sheet.icon.is_some(),
            mode: self.travel.mode,
            custom_speed: self.speed.map(|v| v as f32),
            editable: self.image.is_some(),
            width: size.x as u32,
            height: size.y as u32,
            video: self.sheet.video.is_some(),
            effect: match self
                .sheet
                .sampling
                .get("effect")
                .and_then(plist::Value::as_string)
            {
                Some("gray") => 1,
                Some("proof") => 2,
                _ => 0,
            },
            thumbnail: self.thumbnail.clone(),
        }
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
    let source = p.source();
    p.pending = false;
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
    r.inspector.cancel(id);
    r.windows.retain(|&key| key != id);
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
        let mut r = app.pins.borrow_mut();
        let Some(p) = r.managed.rows.get_mut(&id) else {
            return false;
        };
        if p.composing || p.closing {
            return false;
        }
        p.closing = true;
        p.note
    };
    // Flushing can reenter the host or detach this note from its pin.
    let saved = note.is_none_or(|note| {
        let key = Uuid::from_bytes(note.bytes);
        app.library
            .handle_note(key, &crate::commands::BrowserEffect::SaveNote);
        app.library
            .drafts()
            .note(key)
            .is_none_or(|n| n.failure.is_none())
    });
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    if !std::mem::take(&mut p.closing) || !saved || p.composing || p.note != note {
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
        mode: p.travel.mode,
        speed: p.speed.unwrap_or(motion.speed),
        custom_speed: p.speed.is_some(),
        pause: motion.pause,
        pending: p.pending.then_some(p.generation),
    })
}

pub fn expire(owner: &str, generation: u64) {
    let (Some(app), Some(id)) = (DesktopWorkspace::application(), Key::parse(owner)) else {
        return;
    };
    let mut r = app.pins.borrow_mut();
    if r.managed
        .rows
        .get(&id)
        .is_some_and(|p| p.pending && p.generation == generation)
    {
        save(&mut r, id);
    }
}

pub(super) fn changed(r: &mut Registry, id: Key) {
    if let Some(p) = r.managed.rows.get_mut(&id) {
        p.schedule();
        // Enqueue only. The desktop presenter looks up its current view
        // after the note writer releases the registry borrow.
        if let Some(host) = HOST.get() {
            (host.refresh)(&id.name());
        }
    }
}

pub(in crate::pins) fn drain(registry: &RefCell<Registry>) {
    registry.borrow_mut().managed.drain()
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
    let Ok(save) = crate::notes::Save::submit(&app.tasks, previous.as_ref(), || {
        request.clone().selection()
    }) else {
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
    let screens = if matches!(op, "fold" | "toggleEdit" | "mode") {
        (host.screens)()
    } else {
        Vec::new()
    };
    let mut r = app.pins.borrow_mut();
    let Some(p) = r.managed.rows.get_mut(&id) else {
        return false;
    };
    // A toolbar toggles the live state. The manager and keyboard request a
    // specific value, which may already have been applied while queued.
    let toggles = |current: bool| value.is_empty() || value.parse() == Ok(!current);
    match op {
        "pass" if !p.composing && toggles(p.sheet.pass) => p.sheet.pass = !p.sheet.pass,
        "opacity" | "font" => {
            let (slot, limits) = if op == "opacity" {
                (&mut p.sheet.opacity, 0.15..=1.)
            } else {
                (&mut p.sheet.font_size, 10.0..=48.)
            };
            let Ok(value) = value.parse::<f64>() else {
                return false;
            };
            if !limits.contains(&value) || *slot == value {
                return false;
            }
            *slot = value;
        }
        "hide" if toggles(p.sheet.hidden) => p.sheet.hidden = !p.sheet.hidden,
        "fold" if !p.composing && toggles(p.sheet.icon.is_some()) => {
            if p.sheet.icon.is_none() {
                p.editing = false;
            }
            if !p.adjust(3, p.frame, &screens) {
                return false;
            }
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
            if andthen_pin_travel(&mut p.travel, Activity::default(), next, false).restore {
                p.frame = p.sheet.anchors().project(&screens);
            }
            return true;
        }
        "speedDefault" => {
            p.speed = None;
            return true;
        }
        "speed" => {
            let Ok(speed) = value.parse::<f64>() else {
                return false;
            };
            if !(0.25..=3.).contains(&speed) || (speed * 4.).fract() != 0. {
                return false;
            }
            p.speed = Some(speed);
            return true;
        }
        _ => return false,
    };
    p.schedule();
    true
}

impl Instance {
    fn adjust(&mut self, command: u8, frame: Rect, screens: &[Monitor]) -> bool {
        let mut a = self.sheet.anchors();
        if a.change(command, frame, screens, self.travel.mode != 0)
            .is_none()
        {
            return false;
        }
        self.frame = a.project(screens);
        self.sheet.placement = a.placement;
        self.sheet.icon = a.icon;
        let mode = self.travel.mode;
        andthen_pin_travel(&mut self.travel, Activity::default(), mode, true);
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
        p.schedule();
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
    let next = p.travel.advance(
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
    unlink(&app.pins, &HashSet::from([note.into_bytes()]));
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
        if playing {
            p.progress_dirty = true;
        } else {
            p.schedule();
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
        let mode = p.travel.mode;
        andthen_pin_travel(&mut p.travel, Activity::default(), mode, true);
    }
}

pub fn web_link(value: &str) -> bool {
    reqwest::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "https" | "http") && url.host_str().is_some())
}

pub fn title(owner: &str) -> Option<String> {
    let app = DesktopWorkspace::application()?;
    let r = app.pins.borrow();
    let id = Key::parse(owner)?;
    Some(r.managed.rows.get(&id)?.title(&r, id))
}

/// Deletion only waits on pins attached to the affected records. Shutdown
/// also retries pending removals, even if the last window has gone away.
pub(crate) fn preserve(registry: &RefCell<Registry>, sources: &HashSet<[u8; 16]>) -> bool {
    flush(registry, Some(sources))
}

fn flush(registry: &RefCell<Registry>, sources: Option<&HashSet<[u8; 16]>>) -> bool {
    let (targets, journal) = {
        let r = registry.borrow();
        let targets = r
            .instances()
            .filter_map(|(id, p)| {
                let source = p.source();
                sources
                    .is_none_or(|set| source.is_some_and(|key| set.contains(&key.bytes)))
                    .then_some((id, source))
            })
            .collect::<Vec<_>>();
        (targets, r.managed.journal.clone())
    };
    if sources.is_some() {
        if targets.is_empty() {
            return true;
        }
        if journal.is_none() {
            return false;
        }
    }

    let mut ready = true;
    for &(id, source) in &targets {
        // A failed editor must not prevent sibling writes or the retry drain.
        let image = {
            let r = registry.borrow();
            let Some(pin) = r
                .managed
                .rows
                .get(&id)
                .filter(|p| !p.composing && (sources.is_none() || p.mounted))
            else {
                ready = false;
                continue;
            };
            pin.image.is_some() && pin.mounted
        };
        if image && HOST.get().is_none_or(|host| !(host.checkpoint)(&id.name())) {
            ready = false;
            continue;
        }
        let mut r = registry.borrow_mut();
        let Some(p) = r
            .managed
            .rows
            .get(&id)
            .filter(|p| !p.composing && p.source() == source && (!image || p.mounted))
        else {
            ready = false;
            continue;
        };
        if p.pending || p.progress_dirty {
            save(&mut r, id);
        }
    }
    drain(registry);
    if let Some(journal) = journal {
        let affected = sources.map(|_| {
            targets
                .iter()
                .filter_map(|(_, source)| *source)
                .collect::<Vec<_>>()
        });
        ready &= journal.retry(affected.as_deref()).is_ok();
    }
    let r = registry.borrow();
    let copies = r.managed.copies.lock().unwrap();
    ready
        && if sources.is_some() {
            targets.iter().all(|(id, _)| !copies.contains_key(id))
        } else {
            copies.is_empty()
        }
}

pub(crate) fn unlink(registry: &RefCell<Registry>, sources: &HashSet<[u8; 16]>) {
    let mut r = registry.borrow_mut();
    let linked = r
        .instances()
        .filter_map(|(id, p)| {
            p.note
                .filter(|note| sources.contains(&note.bytes))
                .map(|_| id)
        })
        .collect::<Vec<_>>();
    for id in linked {
        let Some(p) = r.managed.rows.get_mut(&id) else {
            continue;
        };
        p.note = None;
        p.sheet.bound_note = false;
        p.sheet.source = None;
        p.editing = false;
        p.composing = false;
        changed(&mut r, id);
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

#[cfg(test)]
mod tests;
