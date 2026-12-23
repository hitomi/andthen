//! Library text never makes a native round trip. Freeze the exact visible
//! card, copy event and draft, then verify them off the UI thread. Only a
//! platform clipboard write needs the resulting bytes.
use super::*;
use crate::{
    BrowserEffect, delivery::Outcome, editor::pad, input::output::Receipt, input::output::Write,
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
    reader: crate::content::Reader,
}

pub enum TextEffect {
    Copied(Receipt),
    Qr(crate::content::Selection),
    Saving(crate::workspace::tasks::Subscription),
    Opened,
}

impl TextJob {
    pub fn is_copy(&self) -> bool {
        matches!(self.op, Operation::Copy)
    }
    /// None means that the action requires a different handler (binary
    /// content, a file path or a native rich-text representation).
    pub fn plan(id: Uuid, effect: &BrowserEffect) -> Option<Result<Self, i32>> {
        let (op, want) = match effect {
            BrowserEffect::CopyPaths => {
                return Some(Self::prepare(id, Operation::Copy, Want::Paths));
            }
            BrowserEffect::Copy | BrowserEffect::CopyPlain => (Operation::Copy, Want::Text),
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
        // Original-format and multi-item history uses the native replay
        // request on both platforms. Never substitute the display caption.
        if matches!(op, Operation::Copy) && card.kind == "clipboard" {
            return None;
        }
        Some(Self::prepare(id, op, want))
    }

    fn prepare(id: Uuid, op: Operation, want: Want) -> Result<Self, i32> {
        let library = DesktopWorkspace::library().ok_or(STALE)?;
        let store = DesktopWorkspace::store().ok_or(STALE)?;
        let job = Job::prepare(&library, store, id, want).ok_or(STALE)?;
        let reader = DesktopWorkspace::application()
            .ok_or(STALE)?
            .tasks
            .reader()
            .map_err(|_| STALE)?;
        Ok(Self { job, op, reader })
    }

    // Called by a background executor with no GPUI or library owner borrowed.
    pub(in crate::pages) fn load(&self) -> Result<crate::content::Selection, i32> {
        let mut input = self.job.selection(&self.reader)?;
        let item = input.single().ok_or(STALE)?;
        if self.job.want == Want::Paths {
            input = item
                .clone()
                .represent(crate::content::Representation::FilePaths)
                .map_err(|_| STALE)?
                .into();
        } else if item.text().is_none() {
            return Err(INVALID);
        }
        Ok(input)
    }

    /// Only the final system write needs the originating foreground window.
    /// An accepted save belongs to the workspace even if its view closes.
    pub async fn execute(
        self,
        current: impl Fn() -> bool,
        write: impl FnOnce(&str) -> Write,
    ) -> Result<TextEffect, i32> {
        let (task, input) = crate::workspace::jobs::runtime()
            .ok_or(INVALID)?
            .spawn_blocking(move || self.load().map(|input| (self, input)))
            .await
            .map_err(|_| INVALID)??;
        let TextJob { job, op, .. } = task;
        let app = DesktopWorkspace::application()
            .filter(|app| {
                app.store()
                    .is_some_and(|live| Arc::ptr_eq(&live, &job.store))
            })
            .ok_or(STALE)?;
        if !matches!(op, Operation::Save { .. }) && !current() {
            return Err(STALE);
        }
        Ok(match op {
            Operation::Copy => {
                let transfer = app.tasks.prepare_copy(input).await.map_err(|_| STALE)?;
                // A draft may have been saved while preparing this copy. Use the
                // accepted text. Only file paths still depend on a live file event.
                if !current() || (job.want == Want::Paths && !job.is_current(&app.library, false)) {
                    transfer.abandon().settle_background();
                    return Err(STALE);
                }
                let (receipt, report) = transfer
                    .dispatch(|_, source| {
                        let Some(text) = source.text() else {
                            return (Receipt::Failed, Outcome::Failed);
                        };
                        let receipt = if source.retention() == crate::content::Retention::Session {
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
                if pad::open(pad::Request::default(), input).is_err() {
                    return Err(INVALID);
                }
                TextEffect::Opened
            }
            Operation::Save { .. } => {
                TextEffect::Saving(app.save_selection(input).map_err(|_| STALE)?)
            }
        })
    }
}
