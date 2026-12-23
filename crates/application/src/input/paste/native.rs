//! Resolve, publish, and record a single history entry. The system adapter
//! owns the target and calls the final gate *inside* native delivery, after
//! rechecking AX focus or switching the key window, before posting any key.
use super::*;
use crate::{
    content::Selection, delivery::Outcome as Fact, delivery::Transfer, input::archive::load,
    input::archive::port, input::output::Write, pages::delivery::media::Output,
    workspace::DesktopWorkspace,
};
use crate::{operations::Builtin, workspace::tasks::Error};
use std::cell::Cell;
use uuid::Uuid;

type Encode = fn(&[u8]) -> Option<Vec<u8>>;
#[derive(Clone, Copy)]
pub struct Board {
    /// Optional secondary native image representation, e.g. a Windows DIB.
    pub bitmap: Option<Encode>,
    pub group: fn(&crate::workspace::Application, CopyIntent, ClipboardWrite<'_>) -> Write,
    pub write: fn(&Output, Option<&[u8]>, CopyIntent) -> Write,
    pub png: fn(&[u8]) -> Option<Vec<u8>>,
    pub generation: fn() -> i64,
    pub readable: fn(&str) -> bool,
    pub copied: fn(),
}
use crate::{
    input::output::{ClipboardWrite, CopyIntent, Layout, Position},
    platform::Sequence,
};
impl Board {
    fn intent(self) -> CopyIntent {
        CopyIntent::observe(|| Some(Sequence((self.generation)() as u64)))
    }
}
thread_local! { static BOARD: Cell<Option<Board>>=const{Cell::new(None)}; }
pub fn install(board: Board) {
    BOARD.set(Some(board));
}

pub(in crate::input) trait Destination {
    fn validate(&self) -> Result<(), i32>;
    fn active(&self) -> bool;
    fn name(&self) -> &str;
    fn bundle(&self) -> Option<&str>;
    fn local(&self) -> bool;
    fn insert(&self, text: Option<&Selection>, check: &dyn Fn() -> bool) -> Fact;
}
const STALE: i32 = -14;
const FAILED: i32 = -605;
const OFFLINE: i32 = -601;
const FORMAT: i32 = -602;
const UNKNOWN: i32 = -617;
const UNKNOWN_INSERTION: i32 = -618;
const CHANGED: i32 = -615;
const COPY_ONLY: i32 = -616;
const COPIED_STALE: i32 = -619;
const COPIED_OFFLINE: i32 = -620;

fn delivery_error(error: Error) -> i32 {
    match error {
        Error::Stale | Error::Retired | Error::Deleted => STALE,
        Error::Missing | Error::UnreadableFile => OFFLINE,
        Error::Invalid | Error::Encoding => FORMAT,
        _ => FAILED,
    }
}

/// Only immutable identity and thread-safe encoders cross the worker boundary.
/// No OS handles, window or editor leases can escape the foreground task.
#[derive(Clone)]
pub(crate) struct Request {
    reader: Option<crate::content::Reader>,
    intent: Option<CopyIntent>,
    delivery_id: Uuid,
    session: u64,
    entry: Entry,
    board: Option<Board>,
}
pub(in crate::input) struct Packet {
    session: u64,
    generation: Cell<Option<i64>>,
    error: Cell<i32>,
    intent: Option<CopyIntent>,
    group: Vec<port::Port>,
    value: Output,
    bitmap: Option<Vec<u8>>,
    source: Selection,
    permit: Option<Transfer>,
}
impl Drop for Packet {
    fn drop(&mut self) {
        // A prepared, unused permit proves no device step took place.
        if let Some(permit) = self.permit.take() {
            permit.abandon().settle_background();
        }
    }
}
impl Request {
    pub(crate) fn replay(entry: Entry, intent: Option<CopyIntent>) -> Self {
        Self::new(entry, intent.or_else(|| BOARD.get().map(Board::intent)))
    }

    pub(in crate::input) fn selected(entry: Entry, local: bool) -> Self {
        let intent = (!local).then(|| {
            CopyIntent::observe(|| BOARD.get().map(|b| Sequence((b.generation)() as u64)))
        });
        Self::new(entry, intent)
    }

    fn new(entry: Entry, intent: Option<CopyIntent>) -> Self {
        Self {
            reader: DesktopWorkspace::application().and_then(|app| app.tasks.reader().ok()),
            session: DesktopWorkspace::worker_token().unwrap_or_default(),
            entry,
            board: BOARD.get(),
            intent,
            delivery_id: Uuid::new_v4(),
        }
    }
    pub(in crate::input) async fn prepare(self, operation: Builtin) -> Result<Packet, i32> {
        let runtime = crate::workspace::jobs::runtime().ok_or(FAILED)?;
        let intent = self.delivery_id;
        let mut packet = runtime
            .spawn_blocking(move || self.load())
            .await
            .map_err(|_| FAILED)??;
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        let batch = app
            .tasks
            .reserve_clipboard(intent, operation, packet.source.clone())
            .map_err(delivery_error)?;
        if DesktopWorkspace::history_paused() {
            batch.no_trace();
        }
        packet.permit = Some(
            runtime
                .spawn_blocking(move || batch.prepare(0))
                .await
                .map_err(|_| FAILED)?
                .map_err(delivery_error)?,
        );
        Ok(packet)
    }

    /// History already resolves the exact copy event, including its format
    /// and ordered members. Never re-read the current card as a second input.
    fn load(self) -> Result<Packet, i32> {
        use crate::content::{ContentRef, Kind, Representation};
        let id = Uuid::from_bytes(self.entry.id);
        let reference = ContentRef::new(id, self.entry.version.try_into().map_err(|_| STALE)?)
            .map_err(|_| STALE)?;
        let event = self
            .entry
            .has_event
            .then(|| Uuid::from_bytes(self.entry.event));
        let reader = self.reader.ok_or(STALE)?;
        let selection = reader.history(reference, event).map_err(delivery_error)?;
        let local = self.intent.is_none();
        let original = !local && !self.entry.plain;
        let mut members = Vec::with_capacity(selection.items().len());
        for item in selection.items() {
            let representation = if original && item.supports(Representation::RichText) {
                Representation::RichText
            } else if item.kind() == Kind::Text {
                Representation::PlainText
            } else {
                item.representation()
            };
            members.push(item.clone().restrict(representation).map_err(|_| FORMAT)?);
        }
        let source = Selection::new(members).map_err(|_| FORMAT)?;
        let mut value = Output {
            id,
            history_event: event,
            version: self.entry.version,
            log_copy: true,
            ..Default::default()
        };
        let mut group = Vec::new();
        let mut bitmap = None;
        if let Some(item) = source.single().filter(|i| i.kind() == Kind::Text) {
            if !local {
                value.text = Some(item.text().ok_or(FORMAT)?.to_owned());
                value.rich = item.rich().map(<[u8]>::to_vec);
                if original && self.entry.original && value.rich.is_none() {
                    return Err(FORMAT);
                }
            }
        } else if local {
            return Err(FORMAT);
        } else {
            let board = self.board.ok_or(FAILED)?;
            if source
                .single()
                .is_some_and(|item| item.kind() == Kind::Image)
            {
                // macOS history preserves TIFF, JPEG and HEIC originals. Check
                // the seal against the PNG that will actually be published.
                let frame = reader.frozen_render(&source).map_err(delivery_error)?;
                crate::operations::processors::Budget::default()
                    .image(frame.pixels.len())
                    .map_err(delivery_error)?;
                value.composite = frame.pixels.to_vec();
                drop(frame.pixels);
                load::normalize(&mut value, board.png)?;
                crate::content::media::checked_seal(&value.composite, frame.markup.as_deref())
                    .map_err(delivery_error)?;
                if let Some(encode) = board.bitmap {
                    bitmap = Some(encode(&value.composite).ok_or(FORMAT)?);
                }
            } else {
                group = reader.native_items(&source).map_err(delivery_error)?;
                if group.len() == 1 {
                    let port::Port::Files { paths, .. } = group.pop().ok_or(FORMAT)? else {
                        return Err(FORMAT);
                    };
                    value.files = paths;
                }
            }
        }
        Ok(Packet {
            session: self.session,
            generation: Cell::new(None),
            error: Cell::new(FAILED),
            source,
            permit: None,
            value,
            bitmap,
            group,
            intent: self.intent,
        })
    }
}

impl Packet {
    pub(in crate::input) fn send(mut self, target: Option<&dyn Destination>) -> Result<(), i32> {
        let permit = self.permit.take().ok_or(STALE)?;
        if let Some(target) = target {
            if target.local() != self.intent.is_none() {
                return Err(STALE);
            }
            self.paste(permit, target)
        } else {
            let (result, report) = permit
                .dispatch_many(|_, _| {
                    let result = self.publish();
                    (result, result)
                })
                .map_err(delivery_error)?;
            report.settle_background();
            if result == Fact::Confirmed {
                Ok(())
            } else {
                Err(self.error.get())
            }
        }
    }
    fn current_board(&self) -> bool {
        BOARD
            .get()
            .is_some_and(|board| Some((board.generation)()) == self.generation.get())
            && self.intent.is_some_and(|intent| intent.latest())
    }
    fn paste(&self, permit: Transfer, target: &dyn Destination) -> Result<(), i32> {
        let local = target.local();
        let result = Cell::new(Fact::Failed);
        let insert = || {
            let check = || {
                target.active() && self.live() && self.readable() && (local || self.current_board())
            };
            let source = &self.source;
            let text = source
                .single()
                .is_some_and(|item| item.kind() == crate::content::Kind::Text)
                .then_some(source);
            let fact = if check() {
                target.insert(text, &check)
            } else {
                Fact::Failed
            };
            result.set(fact);
            fact
        };
        let report = if local {
            permit.insert_local(insert)
        } else {
            permit.paste(
                || {
                    if let Err(code) = target.validate() {
                        self.error.set(code);
                        return Fact::Failed;
                    }
                    if !target.active() {
                        return Fact::Failed;
                    }
                    self.publish()
                },
                insert,
            )
        }
        .map_err(delivery_error)?;
        report.settle_background();
        match result.get() {
            Fact::Confirmed | Fact::Sent => {
                if let Some(app) = DesktopWorkspace::application().filter(|_| self.live()) {
                    port::usage(
                        &app.clipboard(self.generation.get().unwrap_or(0)),
                        &self.value,
                        target.name(),
                        target.bundle(),
                        !self.group.is_empty(),
                    );
                }
                Ok(())
            }
            Fact::Unknown if self.generation.get().is_some() => Err(UNKNOWN_INSERTION),
            Fact::Unknown => Err(UNKNOWN),
            Fact::Failed if local || self.generation.get().is_none() => Err(self.error.get()),
            Fact::Failed if !self.current_board() => Err(CHANGED),
            Fact::Failed if self.error.get() == STALE => Err(COPIED_STALE),
            Fact::Failed if self.error.get() == OFFLINE => Err(COPIED_OFFLINE),
            Fact::Failed => Err(COPY_ONLY),
        }
    }
    fn live(&self) -> bool {
        // Admission checked the persisted event. Deletion revokes the
        // selected versions in memory before it can touch the database.
        let valid = DesktopWorkspace::worker_token() == Some(self.session) && self.source.valid();
        if !valid {
            self.error.set(STALE)
        }
        valid
    }
    fn readable(&self) -> bool {
        let readable = |p: &String| BOARD.get().is_some_and(|board| (board.readable)(p));
        let available = self.value.files.iter().all(readable)
            && self.group.iter().all(|item| match item {
                port::Port::Files { paths, .. } => paths.iter().all(readable),
                _ => true,
            });
        if !available {
            self.error.set(OFFLINE)
        }
        available
    }
    fn publish(&self) -> Fact {
        let (Some(board), Some(intent), Some(app)) =
            (BOARD.get(), self.intent, DesktopWorkspace::application())
        else {
            return Fact::Failed;
        };
        if !self.readable() || !self.live() {
            return Fact::Failed;
        }
        let result = if self.group.is_empty() {
            publish(
                &self.value,
                self.bitmap.as_deref(),
                board,
                intent,
                None,
                || self.source.valid() && DesktopWorkspace::worker_token() == Some(self.session),
            )
        } else {
            let materials = ClipboardWrite {
                items: &self.group,
                selected: self.source.items(),
            };
            match (board.group)(&app, intent, materials) {
                Write::Published { generation, .. } => Ok(generation),
                Write::Unknown(_) => Err(UNKNOWN),
                Write::Unsupported => Err(FORMAT),
                _ => Err(FAILED),
            }
        };
        match result {
            Ok(generation) => {
                self.generation.set(Some(generation));
                Fact::Confirmed
            }
            Err(code) => {
                self.error.set(code);
                if code == UNKNOWN {
                    Fact::Unknown
                } else {
                    Fact::Failed
                }
            }
        }
    }
}

fn publish(
    value: &Output,
    bitmap: Option<&[u8]>,
    board: Board,
    intent: CopyIntent,
    preview: Option<Vec<Position>>,
    permitted: impl FnOnce() -> bool,
) -> Result<i64, i32> {
    let app = DesktopWorkspace::application().ok_or(STALE)?;
    let before = (board.generation)();
    let monitor = app.clipboard(before);
    let _writing = monitor.writing().ok_or(STALE)?;
    if !permitted()
        || !DesktopWorkspace::application().is_some_and(|owner| std::rc::Rc::ptr_eq(&owner, &app))
        || app.tasks.check_open().is_err()
        || !intent.consume(Some(Sequence(before as u64)))
    {
        return Err(STALE);
    }
    let generation = match (board.write)(value, bitmap, intent) {
        Write::Published { generation, .. } => generation,
        Write::Unknown(count) => {
            monitor.published(count, vec![]);
            return Err(UNKNOWN);
        }
        Write::Cleared(count) => {
            app.clipboard(count).own_write(count);
            return Err(FAILED);
        }
        Write::Failed => return Err(FAILED),
        Write::Unsupported => return Err(FORMAT),
    };
    if generation < 0 || generation == before {
        monitor.published(generation, vec![]);
        return Err(UNKNOWN);
    }
    if let Some(positions) = preview {
        monitor.published(generation, positions);
    } else if !value.composite.is_empty() {
        monitor.published_image(generation);
    } else {
        monitor.own_write(generation);
    }
    Ok(generation)
}

/// A pin, palette or QR preview authorizes one write, with no history observation.
pub fn copy_temporary_image(
    mut value: Output,
    bitmap: Option<&[u8]>,
    intent: CopyIntent,
) -> crate::input::output::Receipt {
    use crate::input::output::Receipt;
    let Some(board) = BOARD.get() else {
        return Receipt::Failed;
    };
    if value.composite.is_empty()
        || value.text.is_some()
        || !value.files.is_empty()
        || load::normalize(&mut value, board.png).is_err()
    {
        return Receipt::Failed;
    }
    value.markup = None;
    match publish(&value, bitmap, board, intent, None, || true) {
        Ok(_) => Receipt::Copied,
        Err(UNKNOWN) => Receipt::Unknown,
        Err(FORMAT) => Receipt::Unsupported,
        Err(_) => Receipt::Failed,
    }
}

pub(crate) async fn copy_entry(request: Request, current: impl Fn() -> bool) -> Result<(), i32> {
    let packet = request.prepare(Builtin::Copy).await?;
    if !current() {
        return Err(STALE);
    }
    packet.send(None)?;
    (BOARD.get().ok_or(FAILED)?.copied)();
    Ok(())
}

pub(in crate::input) fn preview_intent() -> Result<CopyIntent, i32> {
    BOARD.get().map(Board::intent).ok_or(FAILED)
}

pub(in crate::input) async fn copy_preview(
    intent: CopyIntent,
    frame: u64,
    capture: Option<port::Port>,
) -> Result<(), i32> {
    use crate::input::{ClipboardFrame, bubbles::andthen_peek_selected};
    let selected = ClipboardFrame::get(frame).ok_or(STALE)?;
    let session = selected.session;
    let board = BOARD.get().ok_or(FAILED)?;
    if !intent.accepts(Some(Sequence((board.generation)() as u64))) {
        return Err(STALE);
    }
    let runtime = crate::workspace::jobs::runtime().ok_or(FAILED)?;
    let current =
        || andthen_peek_selected(frame) && DesktopWorkspace::worker_token() == Some(session);
    if selected.ephemeral {
        let capture = capture.ok_or(STALE)?;
        let layout = if cfg!(windows) {
            Layout::Windows
        } else {
            Layout::Mac
        };
        let positions = layout
            .positions(std::slice::from_ref(&capture))
            .ok_or(FORMAT)?;
        let snapshot = runtime
            .spawn_blocking(move || capture.prepare(board.png))
            .await
            .map_err(|_| FAILED)??;
        if !current() {
            return Err(STALE);
        }
        // This is a replay of a transient preview. The original observation
        // already had its own history decision. This gesture grants none.
        if !snapshot
            .value
            .files
            .iter()
            .all(|path| (board.readable)(path))
        {
            return Err(OFFLINE);
        }
        publish(
            &snapshot.value,
            None,
            board,
            intent,
            Some(positions),
            current,
        )?;
    } else {
        let entry = selected.descriptor()?;
        let request = Request::replay(entry, Some(intent));
        return copy_entry(request, current).await;
    }
    (board.copied)();
    Ok(())
}

#[cfg(test)]
mod tests;
