//! Resolve, publish, and record a single history entry. The system adapter
//! owns the target and calls the final gate *inside* native delivery, after
//! rechecking AX focus or switching the key window, before posting any key.
use super::*;
use crate::{
    content::Selection, delivery::Outcome as Fact, delivery::Transfer, input::archive::load,
    input::archive::port, input::output::Write, pages::delivery::media::Output,
    workspace::DesktopWorkspace,
};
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
    input::output::{ClipboardWrite, CopyIntent, Layout, Position, Proof},
    platform::Sequence,
};
use andthen_core::content::{Permission, UseGrant};
impl Board {
    fn intent(self) -> CopyIntent {
        CopyIntent::observe(|| Some(Sequence((self.generation)() as u64)))
    }
}
thread_local! { static BOARD: Cell<Option<Board>>=const{Cell::new(None)}; }
pub fn install(board: Board) {
    BOARD.set(Some(board));
}

pub(in crate::input) trait Destination: Host {
    fn name(&self) -> &str;
    fn bundle(&self) -> Option<&str>;
    fn local(&self) -> bool;
    fn insert(&self, text: Option<&Selection>, check: &dyn Fn() -> bool) -> Fact;
    fn reject(&self, code: i32);
}
const STALE: i32 = -14;
const FAILED: i32 = -605;
const OFFLINE: i32 = -601;
const FORMAT: i32 = -602;
const UNKNOWN: i32 = -617;
const UNKNOWN_INSERTION: i32 = -618;
const COPIED_STALE: i32 = -619;
const COPIED_OFFLINE: i32 = -620;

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
pub(in crate::input) struct Prepared {
    session: u64,
    pub(in crate::input) entry: Entry,
    packet: Result<Packet, i32>,
}
struct Packet {
    intent: Option<CopyIntent>,
    delivery_id: Uuid,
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
impl Prepared {
    /// The owner admits one queue member. Disk work, including reserving
    /// its delivery intent, precedes host target validation.
    pub(in crate::input) async fn reserve(mut self) -> Self {
        if let Ok(packet) = &mut self.packet {
            match packet.reserve(crate::operations::Builtin::Paste).await {
                Ok(permit) => packet.permit = Some(permit),
                Err(error) => self.packet = Err(error),
            }
        }
        self
    }
}
impl Packet {
    async fn reserve(&mut self, operation: crate::operations::Builtin) -> Result<Transfer, i32> {
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        let source = self.source.clone();
        let batch = app
            .tasks
            .reserve_clipboard(self.delivery_id, operation, source)
            .map_err(|_| STALE)?;
        if DesktopWorkspace::history_paused() {
            batch.no_trace();
        }
        crate::workspace::jobs::runtime()
            .ok_or(FAILED)?
            .spawn_blocking(move || batch.prepare(0))
            .await
            .map_err(|_| FAILED)?
            .map_err(|_| STALE)
    }
}
impl Request {
    pub(crate) fn replay(entry: Entry, intent: Option<CopyIntent>) -> Self {
        Self {
            reader: DesktopWorkspace::application().and_then(|app| app.tasks.reader().ok()),
            session: DesktopWorkspace::worker_token().unwrap_or_default(),
            entry,
            board: BOARD.get(),
            intent: intent.or_else(|| BOARD.get().map(Board::intent)),
            delivery_id: Uuid::new_v4(),
        }
    }

    pub(in crate::input) fn selected(entry: Entry, local: bool) -> Self {
        let intent = (!local).then(|| {
            CopyIntent::observe(|| BOARD.get().map(|b| Sequence((b.generation)() as u64)))
        });
        Self {
            reader: DesktopWorkspace::application().and_then(|app| app.tasks.reader().ok()),
            session: DesktopWorkspace::worker_token().unwrap_or_default(),
            entry,
            board: BOARD.get(),
            intent,
            delivery_id: Uuid::new_v4(),
        }
    }
    pub(in crate::input) fn unavailable(self) -> Prepared {
        Prepared {
            session: self.session,
            entry: self.entry,
            packet: Err(FAILED),
        }
    }
    pub(in crate::input) fn prepare(self) -> Prepared {
        let packet = (|| {
            let id = Uuid::from_bytes(self.entry.id);
            let reference = crate::content::ContentRef::new(
                id,
                self.entry.version.try_into().map_err(|_| STALE)?,
            )
            .map_err(|_| STALE)?;
            let event = self
                .entry
                .has_event
                .then(|| Uuid::from_bytes(self.entry.event));
            let reader = self.reader.ok_or(STALE)?;
            let selection = reader.history(reference, event).map_err(|_| STALE)?;
            let local = self.intent.is_none();
            if local
                && selection
                    .single()
                    .is_none_or(|item| item.kind() != crate::content::Kind::Text)
            {
                return Err(FORMAT);
            }
            let mut members = Vec::with_capacity(selection.items().len());
            for item in selection.items() {
                let representation = if !local
                    && !self.entry.plain
                    && item.supports(crate::content::Representation::RichText)
                {
                    crate::content::Representation::RichText
                } else {
                    item.representation()
                };
                members.push(item.clone().restrict(representation).map_err(|_| STALE)?);
            }
            let source = Selection::new(members).map_err(|_| STALE)?;
            let mut value = Output {
                id,
                history_event: event,
                version: self.entry.version,
                ..Default::default()
            };
            let mut group = Vec::new();
            let mut bitmap = None;
            if local {
                value.text = Some(
                    source
                        .single()
                        .and_then(crate::content::Selected::text)
                        .ok_or(FORMAT)?
                        .into(),
                );
            } else {
                let board = self.board.ok_or(FAILED)?;
                if let Some(item) = source.single() {
                    let event = item.occurrence().ok_or(STALE)?.id;
                    value = load::delivery(
                        self.session,
                        Entry {
                            event: event.into_bytes(),
                            has_event: true,
                            ..self.entry
                        },
                        board.png,
                    )?;
                    if item.member() != Some(0)
                        || value.history_event != Some(event)
                        || item.kind() == crate::content::Kind::Text
                            && (item.text() != value.text.as_deref()
                                || item.rich() != value.rich.as_deref())
                    {
                        return Err(STALE);
                    }
                    if let Some(encode) = board.bitmap
                        && !value.composite.is_empty()
                    {
                        bitmap = Some(encode(&value.composite).ok_or(FORMAT)?);
                    }
                } else {
                    group = reader.native_items(&source).map_err(|_| FORMAT)?;
                }
            }
            Ok(Packet {
                source,
                permit: None,
                value,
                bitmap,
                group,
                delivery_id: self.delivery_id,
                intent: self.intent,
            })
        })();
        Prepared {
            session: self.session,
            entry: self.entry,
            packet,
        }
    }
}

pub(super) struct Attempt<'a> {
    session: u64,
    expected: Entry,
    material: Cell<Option<Result<Packet, i32>>>,
    port: Option<&'a dyn Destination>,
}
impl<'a> Attempt<'a> {
    pub(super) fn new(prepared: Prepared, target: &'a dyn Destination) -> Self {
        Self {
            session: prepared.session,
            expected: prepared.entry,
            material: Cell::new(Some(prepared.packet)),
            port: Some(target),
        }
    }

    fn send(&self, mut packet: Packet) -> Result<(), i32> {
        let permit = packet.permit.take().ok_or(STALE)?;
        let job = Publication {
            attempt: self,
            packet,
            generation: Cell::new(None),
            error: Cell::new(FAILED),
        };
        if let Some(target) = self.port {
            if target.local() != job.packet.intent.is_none() {
                return Err(STALE);
            }
            job.paste(permit, target)
        } else {
            let (outcome, report) = permit
                .dispatch_many(|_, _| {
                    let result = job.publish();
                    (result, result)
                })
                .map_err(|_| STALE)?;
            report.settle_background();
            if outcome == Fact::Confirmed {
                Ok(())
            } else {
                Err(job.error.get())
            }
        }
    }
}

impl Host for Attempt<'_> {
    fn call(&self, op: Operation, cursor: Cursor) -> i32 {
        let Some(target) = self.port else {
            return -1;
        };
        let result = match op {
            Operation::Resolve => self
                .material
                .take()
                .ok_or(STALE)
                .and_then(|result| result.map(|value| self.material.set(Some(Ok(value))))),
            Operation::Write => self
                .material
                .take()
                .ok_or(STALE)
                .and_then(|result| self.send(result?)),
            Operation::Missing => match load::caption(self.session, self.expected) {
                Ok(_) => return 0,
                Err(STALE) => return 1,
                Err(code) => Err(code),
            },
            _ => return target.call(op, cursor),
        };
        if let Err(code) = result {
            // A second native validation can itself supply the typed error.
            if code != 0 {
                target.reject(code)
            }
            return -1;
        }
        1
    }
}

struct Publication<'a> {
    attempt: &'a Attempt<'a>,
    packet: Packet,
    generation: Cell<Option<i64>>,
    error: Cell<i32>,
}
impl Publication<'_> {
    fn current_board(&self) -> bool {
        BOARD
            .get()
            .is_some_and(|board| Some((board.generation)()) == self.generation.get())
            && self.packet.intent.is_some_and(|intent| intent.latest())
    }
    fn paste(&self, permit: Transfer, target: &dyn Destination) -> Result<(), i32> {
        let call = |op| target.call(op, Cursor::default()) == 1;
        let local = target.local();
        let authorized = || call(Operation::Authorized) && self.live() && self.readable();
        let result = Cell::new(Fact::Failed);
        let insert = || {
            let check = || authorized() && (local || self.current_board());
            let value = &self.packet.value;
            let text =
                (value.text.is_some() && value.files.is_empty() && value.composite.is_empty())
                    .then_some(&self.packet.source);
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
                    if !call(Operation::Validate) || !authorized() {
                        return Fact::Failed;
                    }
                    self.publish()
                },
                insert,
            )
        }
        .map_err(|_| STALE)?;
        report.settle_background();
        match result.get() {
            Fact::Confirmed | Fact::Sent => {
                if let Some(app) = DesktopWorkspace::application().filter(|_| self.live()) {
                    port::usage(
                        &app.clipboard(self.generation.get().unwrap_or(0)),
                        &self.packet.value,
                        target.name(),
                        target.bundle(),
                        !self.packet.group.is_empty(),
                    );
                }
                Ok(())
            }
            Fact::Unknown if self.generation.get().is_some() => Err(UNKNOWN_INSERTION),
            Fact::Unknown => Err(UNKNOWN),
            Fact::Failed if local || self.generation.get().is_none() => Err(self.error.get()),
            Fact::Failed if !self.current_board() => Err(Outcome::Changed as i32),
            Fact::Failed if self.error.get() == STALE => Err(COPIED_STALE),
            Fact::Failed if self.error.get() == OFFLINE => Err(COPIED_OFFLINE),
            Fact::Failed => Err(Outcome::CopyOnly as i32),
        }
    }
    fn live(&self) -> bool {
        let value = &self.packet.value;
        let id = value.id.to_string().to_ascii_uppercase();
        let valid = DesktopWorkspace::worker_token() == Some(self.attempt.session)
            && DesktopWorkspace::store().is_some_and(|live| {
                live.read(|db, _| {
                    if !db.is_current_delivery(&id, value.version, "clipboard")? {
                        return Ok(false);
                    }
                    let source = &self.packet.source;
                    let Some(event) = source.items()[0].occurrence() else {
                        return Ok(false);
                    };
                    Ok(source.valid()
                        && db.clipboard_owner(&event.id.to_string().to_ascii_uppercase())?
                            == Some(value.id.into_bytes())
                        && db.history_event(event.id)?.iter().copied().eq(source
                            .items()
                            .iter()
                            .map(crate::content::Selected::reference)))
                })
                .unwrap_or(false)
            });
        if !valid {
            self.error.set(STALE)
        }
        valid
    }
    fn readable(&self) -> bool {
        let readable = |p: &String| BOARD.get().is_some_and(|board| (board.readable)(p));
        let available = self.packet.value.files.iter().all(readable)
            && self.packet.group.iter().all(|item| match item {
                port::Port::Files { paths, .. } => paths.iter().all(readable),
                _ => true,
            });
        if !available {
            self.error.set(OFFLINE)
        }
        available
    }
    fn publish(&self) -> Fact {
        let (Some(board), Some(intent), Some(app)) = (
            BOARD.get(),
            self.packet.intent,
            DesktopWorkspace::application(),
        ) else {
            return Fact::Failed;
        };
        if !self.readable() || !self.live() {
            return Fact::Failed;
        }
        let result = if self.packet.group.is_empty() {
            publish(
                &self.packet.value,
                self.packet.bitmap.as_deref(),
                board,
                intent,
                None,
                || self.packet.source.allows(Permission::Clipboard),
            )
        } else {
            let materials = ClipboardWrite {
                items: &self.packet.group,
                selected: self.packet.source.items(),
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
                let grants = self
                    .packet
                    .source
                    .items()
                    .iter()
                    .filter_map(|item| item.use_grant().cloned())
                    .collect();
                app.clipboard(generation).restrict_write(generation, grants);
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
    preview: Option<(Vec<Position>, UseGrant)>,
    permitted: impl FnOnce() -> bool,
) -> Result<i64, i32> {
    let app = DesktopWorkspace::application().ok_or(STALE)?;
    let before = (board.generation)();
    let monitor = app.clipboard(before);
    let _writing = monitor.writing().ok_or(STALE)?;
    if !permitted()
        || preview
            .as_ref()
            .is_some_and(|(_, grant)| !grant.allows(Permission::Clipboard))
        || !intent.consume(Some(Sequence(before as u64)))
    {
        return Err(STALE);
    }
    let grant = app.tasks.recognition_grant();
    let generation = match (board.write)(value, bitmap, intent) {
        Write::Published { generation, .. } => generation,
        Write::Unknown(count) => {
            monitor.remember_proof(Proof::unknown(count));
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
        monitor.remember_proof(Proof::unknown(generation));
        return Err(UNKNOWN);
    }
    if value.composite.is_empty() {
        if let Some((positions, original)) = preview {
            monitor.remember_proof(Proof::non_image(generation, positions, original));
        } else {
            monitor.own_write(generation);
        }
    } else {
        monitor.remember_proof(Proof::single(
            generation,
            &value.composite,
            value.markup.as_deref(),
            preview.map_or_else(|| grant.into(), |(_, original)| original),
        ));
    }
    Ok(generation)
}

/// A pin, palette or QR preview authorizes one write, with no history
/// observation. Keep the proof for the exact PNG even when no journal runs.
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
    match publish(&value, bitmap, board, intent, None, || true) {
        Ok(_) => Receipt::Copied,
        Err(UNKNOWN) => Receipt::Unknown,
        Err(FORMAT) => Receipt::Unsupported,
        Err(_) => Receipt::Failed,
    }
}

pub(crate) async fn copy_entry(request: Request, current: impl Fn() -> bool) -> Result<(), i32> {
    let prepared = crate::workspace::jobs::runtime()
        .ok_or(FAILED)?
        .spawn_blocking(move || request.prepare())
        .await
        .map_err(|_| FAILED)?;
    let mut packet = prepared.packet?;
    packet.permit = Some(packet.reserve(crate::operations::Builtin::Copy).await?);
    if !current() {
        return Err(STALE);
    }
    Attempt {
        session: prepared.session,
        expected: prepared.entry,
        material: Cell::default(),
        port: None,
    }
    .send(packet)?;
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
        let grant = selected
            .transient
            .as_ref()
            .and_then(|source| source.grant())
            .ok_or(STALE)?;
        publish(
            &snapshot.value,
            None,
            board,
            intent,
            Some((positions, grant)),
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
