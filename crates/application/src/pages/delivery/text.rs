//! Library text never makes a native round trip. Freeze the exact visible
//! card, copy event and draft, then verify them off the UI thread. Only a
//! platform clipboard write needs the resulting bytes.
use super::*;
use crate::{
    BrowserEffect, delivery::Outcome, delivery::Transfer, editor::pad, input::output::Receipt,
    input::output::Write,
};

enum Operation {
    Copy,
    Qr,
    Save { _lease: media::Activity },
    Script,
}

pub struct TextJob {
    job: Job,
    op: Operation,
    focused: bool,
    reader: crate::content::Reader,
}

pub enum TextEffect {
    Copied(Receipt),
    Qr(crate::content::Selection),
    Saving(crate::workspace::tasks::Subscription),
    Opened,
}

/// A verified clipboard request or an application effect. The clipboard
/// write runs on the foreground thread immediately after the last check.
pub struct Prepared {
    task: TextJob,
    input: crate::content::Selection,
    transfer: Armed,
}

/// Dropping a prepared write before dispatch is a definite failure,
/// distinct from losing a receipt after calling the device.
struct Armed(Option<Transfer>);
impl Drop for Armed {
    fn drop(&mut self) {
        if let Some(transfer) = self.0.take() {
            transfer.abandon().settle_background();
        }
    }
}

impl TextJob {
    pub fn is_copy(&self) -> bool {
        matches!(self.op, Operation::Copy)
    }
    /// None means that the action requires a different handler (binary
    /// content, a file path or a native rich-text representation).
    pub fn plan(id: Uuid, effect: &BrowserEffect, rich_text: bool) -> Option<Result<Self, i32>> {
        let (op, want) = match effect {
            BrowserEffect::CopyPaths => {
                return Some(Self::prepare(id, Operation::Copy, Want::Paths, false));
            }
            BrowserEffect::Copy | BrowserEffect::CopyPlain => (Operation::Copy, Want::Plain),
            BrowserEffect::Script => (Operation::Script, Want::Text),
            BrowserEffect::Qr => (Operation::Qr, Want::Qr),
            BrowserEffect::AsNote => (
                Operation::Save {
                    _lease: DesktopWorkspace::library()?.begin_transfer(),
                },
                Want::Text,
            ),
            _ => return None,
        };
        let library = DesktopWorkspace::library()?;
        let frame = library.frame()?;
        let card = frame.lookup(id)?;
        if card.picture || card.files || matches!(card.kind.as_str(), "recording" | "conversation")
        {
            return None;
        }
        if rich_text && matches!(effect, BrowserEffect::Copy) && card.kind == "clipboard" {
            let Some(event) = library.event(card) else {
                return Some(Err(STALE));
            };
            if event.is_some_and(|e| e.format.as_deref() != Some("纯文本")) {
                return None;
            }
        }
        Some(Self::prepare(id, op, want, false))
    }

    fn prepare(id: Uuid, op: Operation, want: Want, focused: bool) -> Result<Self, i32> {
        let library = DesktopWorkspace::library().ok_or(STALE)?;
        let store = DesktopWorkspace::store().ok_or(STALE)?;
        let job = Job::prepare(&library, store, id, want).ok_or(STALE)?;
        let reader = DesktopWorkspace::application()
            .ok_or(STALE)?
            .tasks
            .reader()
            .map_err(|_| STALE)?;
        Ok(Self {
            job,
            op,
            focused,
            reader,
        })
    }

    pub fn ocr(source: &ActiveSource, qr: bool) -> Result<Self, i32> {
        Self::prepare(
            source.current().ok_or(STALE)?,
            if qr { Operation::Qr } else { Operation::Copy },
            Want::OcrText,
            true,
        )
    }

    // Called by a background executor with no GPUI or library owner borrowed.
    pub fn load(self) -> Result<Prepared, i32> {
        let item = self.job.load()?;
        self.job.check(&item, false)?;
        let text = if self.job.want == Want::Paths {
            if item.paths.is_empty() {
                return Err(STALE);
            }
            item.paths.join("\n")
        } else if self.job.want == Want::OcrText {
            item.ocr.filter(|s| !s.is_empty()).ok_or(STALE)?
        } else {
            if item.image.is_some() || !item.paths.is_empty() {
                return Err(STALE);
            }
            self.job
                .note
                .as_deref()
                .map(str::to_owned)
                .unwrap_or(item.text)
        };
        let id = Uuid::from_bytes(self.job.card.key);
        let event = self.job.event.as_ref().map(|ev| ev.id);
        let version = self.job.note_version.unwrap_or(self.job.card.version);
        let input = match self.job.want {
            Want::Paths => {
                let reference =
                    crate::content::ContentRef::new(id, version.try_into().map_err(|_| STALE)?)
                        .map_err(|_| STALE)?;
                let selected = if self.job.card.kind == "clipboard" {
                    self.reader.history(reference, event)
                } else {
                    self.reader.select(reference, event, None)
                }
                .map_err(|_| STALE)?;
                let paths = selected
                    .single()
                    .ok_or(STALE)?
                    .clone()
                    .represent(crate::content::Representation::FilePaths)
                    .map_err(|_| STALE)?;
                if paths.text() != Some(&text) {
                    return Err(STALE);
                }
                paths.into()
            }
            Want::OcrText => self
                .reader
                .temporary(text, crate::content::Origin::Operation)
                .map_err(|_| STALE)?,
            _ => self
                .reader
                .stored_text(id, version, event, &text)
                .map_err(|_| STALE)?,
        };
        Ok(Prepared {
            task: self,
            input,
            transfer: Armed(None),
        })
    }
}

impl Prepared {
    /// Submit the resolved selection on the owning event loop. The durable
    /// intent is prepared in the background before the final focus check.
    pub async fn arm(mut self) -> Result<Self, i32> {
        if !self.task.is_copy() {
            return Ok(self);
        }
        if self.transfer.0.is_some() {
            return Err(STALE);
        }
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        if !self.task.job.is_current(&app.library, self.task.focused) {
            return Err(STALE);
        }
        let caps = crate::operations::Capabilities {
            clipboard_write: true,
            ..Default::default()
        };
        let choice = app
            .tasks
            .available(&self.input, &caps)
            .into_iter()
            .find(|c| {
                c.offer.id
                    == crate::operations::OperationId::Builtin(crate::operations::Builtin::Copy)
            })
            .ok_or(STALE)?;
        let batch = app
            .tasks
            .begin_delivery(Uuid::new_v4(), &choice, self.input.clone(), &caps)
            .map_err(|_| STALE)?;
        app.tasks.release(batch.id());
        let runtime = crate::workspace::jobs::runtime().ok_or(STALE)?;
        self.transfer.0 = Some(
            runtime
                .spawn_blocking(move || batch.prepare(0))
                .await
                .map_err(|_| STALE)?
                .map_err(|_| STALE)?,
        );
        Ok(self)
    }
    /// An accepted write continues even if its originating view has closed.
    pub fn saving(&self) -> bool {
        matches!(self.task.op, Operation::Save { .. })
    }

    pub fn finish(self, write: impl FnOnce(&str) -> Write) -> Result<TextEffect, i32> {
        let Self {
            task: TextJob {
                job, op, focused, ..
            },
            input,
            mut transfer,
        } = self;
        let app = DesktopWorkspace::application().ok_or(STALE)?;
        if !app
            .store()
            .is_some_and(|live| Arc::ptr_eq(&live, &job.store))
        {
            return Err(STALE);
        }
        if matches!(op, Operation::Save { .. }) {
            return app
                .save_selection(input)
                .map(TextEffect::Saving)
                .map_err(|_| STALE);
        }
        if !job.is_current(&app.library, focused) {
            return Err(STALE);
        }
        Ok(match op {
            Operation::Copy => {
                let (receipt, report) = transfer
                    .0
                    .take()
                    .ok_or(STALE)?
                    .dispatch(|_, source| {
                        let Some(text) = source.text() else {
                            return (Receipt::Failed, Outcome::Failed);
                        };
                        let receipt = if job.card.kind == "clipboard" && job.want == Want::Plain {
                            app.copy_history(
                                text,
                                job.card.id.clone(),
                                job.card.version,
                                source.event(),
                                write,
                            )
                        } else if source.retention() == crate::content::Retention::Session {
                            app.copy_temporary(text, write)
                        } else {
                            app.copy_output(text, write)
                        };
                        let outcome = receipt.outcome();
                        (receipt, outcome)
                    })
                    .map_err(|_| STALE)?;
                report.settle_background();
                TextEffect::Copied(receipt)
            }
            Operation::Qr => TextEffect::Qr(input),
            Operation::Script => {
                presenter::dismiss();
                if !pad::open(pad::Request::default(), input) {
                    return Err(INVALID);
                }
                TextEffect::Opened
            }
            Operation::Save { .. } => unreachable!(),
        })
    }
}
