//! Explicit text and image output. A click authorizes one synchronous write,
//! never a simulated paste or an implicit read of the previous clipboard.
mod board;
use super::archive::port::Port;
use crate::workspace::Application;
use crate::{content::Retention, content::Selection};
use andthen_core::content::{Permission, UseGrant};
use async_channel::Receiver;
pub(in crate::input) use board::Proof;
pub use board::{
    ClipboardDevice, ClipboardItem, Format, Layout, NativeRead, NativeWrite, Position,
};

/// Keep the original positions alive across the device's reentrant sequence
/// query. A device adapter only hands the write back to the shared publisher.
pub struct ClipboardWrite<'a> {
    pub(crate) items: &'a [Port],
    pub(in crate::input) selected: &'a [crate::content::Selected],
}
#[cfg(test)]
impl<'a> ClipboardWrite<'a> {
    pub(in crate::input) fn fixture(items: &'a [Port]) -> Self {
        Self {
            items,
            selected: &[],
        }
    }
}

/// The native writer identifies *its own* generation, even when it could
/// clear but not publish. A later external owner must not be suppressed.
pub enum Write {
    Failed,
    Cleared(i64),
    Unknown(i64),
    Published {
        generation: i64,
        application: Option<String>,
    },
    Unsupported,
}

pub enum Receipt {
    Failed,
    /// The device may have published material. Never offer a resend.
    Unknown,
    Unsupported,
    Copied,
    Recording(Receiver<bool>),
}

impl Receipt {
    /// Recording concerns only the optional history append. The device
    /// outcome is final before that work starts.
    pub fn outcome(&self) -> crate::delivery::Outcome {
        use crate::delivery::Outcome;
        match self {
            Self::Copied | Self::Recording(_) => Outcome::Confirmed,
            Self::Unknown => Outcome::Unknown,
            Self::Failed | Self::Unsupported => Outcome::Failed,
        }
    }
}

impl Application {
    /// Resolve the actual result, including private trials. Keep durable
    /// validation and journal preparation off the UI thread.
    pub async fn copy_selected_text(
        &self,
        input: &Selection,
        write: impl FnOnce(&str) -> Write,
    ) -> Receipt {
        let Some(rt) = crate::workspace::jobs::runtime() else {
            return Receipt::Failed;
        };
        let access = self.tasks.history_access();
        let Some(batch) = self.text_copy_batch(input) else {
            return Receipt::Failed;
        };
        let Ok(Ok(transfer)) = rt.spawn_blocking(move || batch.prepare(0)).await else {
            return Receipt::Failed;
        };
        let history = input
            .single()
            .is_some_and(|s| s.retention() == Retention::Library);
        self.write_selection(transfer, history.then_some(access), write)
    }

    // The capture command must settle before Return can commit its shot.
    // Only a workspace-issued, memory-only text result may use this path.
    pub(crate) fn copy_readout(
        &self,
        input: &Selection,
        write: impl FnOnce(&str) -> Write,
    ) -> Receipt {
        if !input.single().is_some_and(|s| {
            s.retention() == Retention::Session && s.files().is_none() && s.asset().is_none()
        }) {
            return Receipt::Failed;
        }
        let Some(transfer) = self
            .text_copy_batch(input)
            .and_then(|batch| batch.prepare(0).ok())
        else {
            return Receipt::Failed;
        };
        self.write_selection(transfer, None, write)
    }

    fn text_copy_batch(&self, input: &Selection) -> Option<crate::delivery::Batch> {
        input.single()?.text()?;
        self.tasks
            .reserve_clipboard(
                uuid::Uuid::new_v4(),
                crate::operations::Builtin::Copy,
                input.clone(),
            )
            .ok()
    }

    fn write_selection(
        &self,
        transfer: crate::delivery::Transfer,
        history: Option<crate::workspace::tasks::WriteSnapshot>,
        write: impl FnOnce(&str) -> Write,
    ) -> Receipt {
        let Ok((receipt, report)) = transfer.dispatch(|_, source| {
            let receipt = match (source.text(), source.use_grant()) {
                (Some(text), Some(grant)) => self.write_once(
                    Some(grant),
                    || write(text),
                    || {
                        (history.is_some_and(|access| access.valid())
                            && source.allows(Permission::Save))
                        .then(|| {
                            Log::New(Port::plain(text.to_owned()), (Some("AndThen".into()), None))
                        })
                    },
                ),
                _ => Receipt::Failed,
            };
            let outcome = receipt.outcome();
            (receipt, outcome)
        }) else {
            return Receipt::Failed;
        };
        report.settle_background();
        receipt
    }

    pub fn copy_output(&self, text: &str, write: impl FnOnce(&str) -> Write) -> Receipt {
        self.copy_attributed(text, write, (Some("AndThen".into()), None))
    }

    pub(in crate::input) fn copy_attributed(
        &self,
        text: &str,
        write: impl FnOnce(&str) -> Write,
        origin: (Option<String>, Option<String>),
    ) -> Receipt {
        if text.is_empty() {
            return Receipt::Failed;
        }
        self.write_once(
            None,
            || write(text),
            || Some(Log::New(Port::plain(text.to_owned()), origin)),
        )
    }

    pub fn copy_temporary(&self, text: &str, write: impl FnOnce(&str) -> Write) -> Receipt {
        if text.is_empty() {
            return Receipt::Failed;
        }
        self.write_once(None, || write(text), || None)
    }

    pub(in crate::input) fn copy_preview_text(
        &self,
        text: &str,
        grant: &UseGrant,
        write: impl FnOnce(&str) -> Write,
    ) -> Receipt {
        if text.is_empty() {
            return Receipt::Failed;
        }
        self.write_once(Some(grant), || write(text), || None)
    }

    /// Forward the reviewed file identities to the history queue. Never
    /// recapture a replacement at the same path or publish a text fallback.
    pub(crate) fn copy_file_card(
        &self,
        access: crate::workspace::tasks::WriteSnapshot,
        material: &andthen_core::content::Selected,
        value: &crate::pages::delivery::media::Output,
        write: impl FnOnce(&crate::pages::delivery::media::Output) -> Write,
    ) -> Receipt {
        let Some(files) = material.files() else {
            return Receipt::Failed;
        };
        if files.is_empty()
            || !files
                .iter()
                .map(|f| f.path.to_str())
                .eq(value.files.iter().map(|p| Some(p.as_str())))
        {
            return Receipt::Failed;
        }
        let monitor = self.clipboard(0);
        let Some(_guard) = monitor.writing() else {
            return Receipt::Failed;
        };
        let result = self.copy_materials(
            true,
            access.clone(),
            std::slice::from_ref(material),
            vec![Port::Files {
                paths: value.files.clone(),
                describe: |_| None,
            }],
            |_| write(value),
        );
        self.finish_write(result, access, false, None, || None)
    }

    /// History entries keep their original event payload. Capture copies
    /// preserve their redaction envelope even if recording is disabled.
    pub fn copy_library(
        &self,
        value: crate::pages::delivery::media::Output,
        write: impl FnOnce(&crate::pages::delivery::media::Output) -> Write,
    ) -> Receipt {
        if value
            .markup
            .as_deref()
            .is_some_and(|masks| super::archive::validate_seal(masks).is_err())
        {
            return Receipt::Failed;
        }
        if !value.log_copy && value.composite.is_empty() {
            return self.copy_output(value.text.as_deref().unwrap_or_default(), |_| write(&value));
        }
        if value.log_copy {
            let id = value.id.to_string().to_ascii_uppercase();
            if !self.single_history(&id, value.version, value.history_event) {
                return Receipt::Failed;
            }
        }
        let monitor = self.clipboard(0);
        let Some(_guard) = monitor.writing() else {
            return Receipt::Failed;
        };
        let access = self.tasks.history_access();
        let capture = self.recording_allowed();
        let grant = self.tasks.recognition_grant();
        let result = write(&value);
        let protected = match &result {
            Write::Published { generation, .. } if !value.composite.is_empty() => {
                Some(Proof::single(
                    *generation,
                    &value.composite,
                    value.markup.as_deref(),
                    grant.into(),
                ))
            }
            _ => None,
        };
        self.finish_write(result, access, capture, protected, || {
            Some(if value.log_copy {
                Log::Replay(Box::new(value))
            } else {
                Log::image(value.composite.into(), value.markup)
            })
        })
    }

    fn recording_allowed(&self) -> bool {
        self.preferences
            .get()
            .is_some_and(|profile| profile.allowed(false, ""))
    }
    fn write_once(
        &self,
        grant: Option<&UseGrant>,
        write: impl FnOnce() -> Write,
        log: impl FnOnce() -> Option<Log>,
    ) -> Receipt {
        let monitor = self.clipboard(0);
        let Some(_guard) = monitor.writing() else {
            return Receipt::Failed;
        };
        let access = self.tasks.history_access();
        let capture = self.recording_allowed();
        if grant.is_some_and(|g| !g.allows(Permission::Clipboard)) {
            return Receipt::Failed;
        }
        let result = write();
        let proof = match (&result, grant) {
            (Write::Published { generation, .. }, Some(grant)) => {
                Some(Proof::plain(*generation, grant.clone()))
            }
            _ => None,
        };
        self.finish_write(result, access, capture, proof, log)
    }

    fn finish_write(
        &self,
        result: Write,
        access: crate::workspace::tasks::WriteSnapshot,
        capture: bool,
        proof: Option<Proof>,
        log: impl FnOnce() -> Option<Log>,
    ) -> Receipt {
        let (generation, source) = match result {
            Write::Failed => return Receipt::Failed,
            Write::Unsupported => return Receipt::Unsupported,
            Write::Unknown(generation) => {
                self.clipboard(generation)
                    .remember_proof(Proof::unknown(generation));
                return Receipt::Unknown;
            }
            Write::Cleared(generation) => {
                self.clipboard(generation).own_write(generation);
                return Receipt::Failed;
            }
            Write::Published {
                generation,
                application,
            } => (generation, application),
        };
        let monitor = self.clipboard(generation);
        let uses = if let Some(proof) = proof {
            let uses = proof.grants.clone();
            monitor.remember_proof(proof);
            uses
        } else {
            monitor.own_write(generation);
            Default::default()
        };
        let Some(bundle) = source.filter(|id| {
            capture
                && access.valid()
                && !id.is_empty()
                && self.preferences.get().is_some_and(|p| p.allowed(false, id))
        }) else {
            return Receipt::Copied;
        };
        let Some(log) = log() else {
            return Receipt::Copied;
        };
        let Ok(hold) = monitor.orders.reserve() else {
            return Receipt::Copied;
        };
        match log {
            Log::New(item, origin) => {
                self.record_copy(hold, access, bundle, origin, vec![(item, None)], uses)
            }
            Log::Replay(value) => {
                let (tx, rx) = async_channel::bounded(1);
                if let Some(store) = self.store() {
                    let hold = hold.accepted();
                    monitor.journal.submit(move || {
                        let _hold = hold;
                        let _ = tx.try_send(
                            access.valid() && super::archive::library_usage(&store, *value),
                        );
                    });
                }
                Receipt::Recording(rx)
            }
        }
    }
}

enum Log {
    New(Port, (Option<String>, Option<String>)),
    Replay(Box<crate::pages::delivery::media::Output>),
}
impl Log {
    fn image(data: std::sync::Arc<Vec<u8>>, masks: Option<Vec<u8>>) -> Self {
        Self::New(
            Port::Image {
                data,
                masks,
                preview: |bytes| {
                    crate::local::decode(bytes)
                        .and_then(|image| crate::local::preview(&image))
                        .ok()
                },
            },
            (Some("AndThen".into()), None),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::Profile;
    use andthen_storage::{clipboard::index::match_key, live::Live};
    use std::rc::Rc;

    #[test]
    fn one_plain_copy_obeys_consent_and_never_archives_by_default() {
        let root = std::env::temp_dir().join(crate::library::new_record_id());
        let db = Live::open(&root, false, 4096).unwrap();
        let app = Application::new(db.clone());
        let settings = app
            .preferences
            .get_or_init(|| Rc::new(Profile::open(&root.join("options"))));
        let text = "\u{feff} 原文\n𐐀 ";
        let written = |s: &str| {
            assert_eq!(s, text);
            Write::Published {
                generation: 99,
                application: Some("org.test.local".into()),
            }
        };
        let initial = db.revision();
        assert!(matches!(
            app.copy_output("", |_| unreachable!()),
            Receipt::Failed
        ));
        assert!(matches!(app.copy_output(text, written), Receipt::Copied));
        settings.remember(true);
        assert!(matches!(
            app.copy_output(text, |_| Write::Failed),
            Receipt::Failed
        ));
        assert!(matches!(
            app.copy_output(text, |_| Write::Unknown(97)),
            Receipt::Unknown
        ));
        assert_eq!(db.revision(), initial);
        assert!(matches!(
            app.copy_output(text, |_| Write::Unsupported),
            Receipt::Unsupported
        ));
        assert!(matches!(
            app.copy_output(text, |_| Write::Published {
                generation: 98,
                application: None,
            }),
            Receipt::Copied
        ));
        assert_eq!(db.revision(), initial);
        let Receipt::Recording(done) = app.copy_output(text, written) else {
            panic!("explicit recording was authorized");
        };
        assert_eq!(done.recv_blocking(), Ok(true));
        assert_eq!(db.revision(), initial + 1);
        let key = match_key(text, None, None).unwrap();
        db.read(|catalog, _| {
            let (owner, _) = catalog.clipboard_match(&key)?.unwrap();
            let id = uuid::Uuid::from_bytes(owner)
                .to_string()
                .to_ascii_uppercase();
            let mut events = 0;
            catalog.usage_page(&id, None, 10, |_, body| {
                let usage: serde_json::Value = serde_json::from_slice(body).unwrap();
                assert_eq!(usage["action"], "copy");
                assert_eq!(usage["app"], "AndThen");
                assert_eq!(usage["format"], "纯文本");
                assert!(usage.get("url").is_none());
                events += 1;
                Ok(())
            })?;
            assert_eq!(events, 1);
            Ok(())
        })
        .unwrap();
        drop(app);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}

/// Issued on the UI thread when a clipboard gesture is accepted. A second
/// intent supersedes the first even while both are still encoding and the
/// system change counter is unchanged. Never read clipboard contents here.
#[derive(Clone, Copy, Debug)]
pub struct CopyIntent {
    owner: Option<u64>,
    serial: u64,
    expected: Option<crate::platform::Sequence>,
}
thread_local! {
    static CONSUMED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static LATEST: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
impl CopyIntent {
    /// Reserve the gesture *before* calling a potentially reentrant device.
    pub fn observe(read: impl FnOnce() -> Option<crate::platform::Sequence>) -> Self {
        let mut intent = Self::issue(None);
        intent.expected = read();
        intent
    }
    pub fn issue(expected: Option<crate::platform::Sequence>) -> Self {
        let serial = LATEST.get().wrapping_add(1);
        LATEST.set(serial);
        Self {
            owner: crate::workspace::DesktopWorkspace::generation(),
            serial,
            expected,
        }
    }
    pub fn sequence(self) -> Option<crate::platform::Sequence> {
        self.expected
    }
    pub fn current(self, source: &impl crate::platform::ClipboardSource) -> bool {
        self.accepts(source.sequence().ok())
    }
    pub(in crate::input) fn consume(self, observed: Option<crate::platform::Sequence>) -> bool {
        self.accepts(observed) && CONSUMED.replace(self.serial) != self.serial
    }
    pub(in crate::input) fn latest(self) -> bool {
        self.owner.is_some()
            && self.owner == crate::workspace::DesktopWorkspace::generation()
            && self.serial == LATEST.get()
    }
    pub(crate) fn accepts(self, observed: Option<crate::platform::Sequence>) -> bool {
        self.latest() && self.expected.is_some() && self.expected == observed
    }
    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self::issue(Some(crate::platform::Sequence(14)))
    }
}

#[cfg(test)]
#[test]
fn delayed_copies_require_both_the_original_board_and_the_latest_intent() {
    use crate::{platform::Sequence, workspace::DesktopWorkspace};
    use andthen_storage::live::Live;
    let root = std::env::temp_dir().join(crate::library::new_record_id());
    let latest = {
        let _owner = DesktopWorkspace::isolated(Live::open(&root, false, 1 << 28).unwrap());
        let old = CopyIntent::fixture();
        let latest = CopyIntent::fixture();
        assert!(!old.accepts(Some(Sequence(14))));
        assert!(latest.accepts(Some(Sequence(14))));
        assert!(!latest.accepts(Some(Sequence(15))));
        assert!(!latest.accepts(None));
        latest
    };
    assert!(!latest.accepts(Some(Sequence(14))));
    assert!(!CopyIntent::issue(None).accepts(None));
    std::fs::remove_dir_all(root).unwrap();
}
