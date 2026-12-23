//! Owned clipboard snapshots. No platform object, borrowed memory or native
//! callback context crosses the FIFO boundary.
use super::*;
use crate::input::output::{Receipt, Write};
use crate::input::{journal::Record, monitor::Monitor};
use crate::{workspace::Application, workspace::DesktopWorkspace, workspace::tasks::WriteSnapshot};
use andthen_core::content::{FileRef, Permission, Retention, Selected, UseGrant};
use andthen_storage::content::CommitFact;
use std::sync::Arc;
use uuid::Uuid;

/// The owner thread takes an immutable snapshot from the OS. All file I/O,
/// thumbnail work, format serialization and protection checks run on the FIFO.
/// Images are shared between the active quick panel and the journal.
#[derive(Clone)]
pub enum Port {
    Group(Vec<Port>),
    Text {
        text: String,
        rtf: Option<Vec<u8>>,
        html: Option<Vec<u8>>,
    },
    Files {
        paths: Vec<String>,
        describe: fn(&str) -> Option<String>,
    },
    Image {
        data: Arc<Vec<u8>>,
        masks: Option<Vec<u8>>,
        preview: Preview,
    },
}
pub type Preview = fn(&[u8]) -> Option<(String, Vec<u8>)>;
impl Port {
    pub fn plain(text: String) -> Self {
        Self::Text {
            text,
            rtf: None,
            html: None,
        }
    }
    pub fn text(&self) -> Option<&str> {
        if let Self::Text { text, .. } = self {
            Some(text)
        } else {
            None
        }
    }
    pub fn kind(&self) -> i32 {
        match self {
            Self::Image { .. } => 1,
            Self::Text { .. } => 2,
            Self::Files { .. } => 3,
            Self::Group(_) => 4,
        }
    }
    pub(in crate::input) fn thumbnail(&self) -> Option<Vec<u8>> {
        match self {
            Self::Image { data, preview, .. } => preview(data).map(|v| v.1),
            _ => None,
        }
    }
}
fn canonical(bytes: [u8; 16]) -> String {
    Uuid::from_bytes(bytes).to_string().to_ascii_uppercase()
}
fn active(monitor: &Monitor) -> Option<Arc<Live>> {
    let app = DesktopWorkspace::application()?;
    if !std::ptr::eq(monitor, app.clipboard(0).as_ref()) {
        return None;
    }
    app.store()
}
type Attribution = (Option<String>, Option<String>);

impl Port {
    /// Read after older copies, including protected images not yet committed
    /// at the time the system delivered this gesture.
    pub(in crate::input) async fn protect(
        self,
        monitor: &Monitor,
    ) -> Result<([u8; 16], Option<Vec<u8>>)> {
        let db = active(monitor).ok_or(INVALID)?;
        if matches!(self, Self::Group(_)) {
            return Ok(([0; 16], None));
        }
        let (tx, rx) = async_channel::bounded(1);
        monitor.journal.submit(move || {
            let (text, pixels, files, masks) = match &self {
                Self::Group(_) => unreachable!(),
                Self::Text { text, .. } => (text.as_str(), None, None, None),
                Self::Image { data, masks, .. } => {
                    ("", Some(data.as_slice()), None, masks.as_deref())
                }
                Self::Files { paths, .. } => ("", None, Some(paths.as_slice()), None),
            };
            let _ = tx.try_send(super::index::match_sample(&db, text, pixels, files, masks));
        });
        rx.recv().await.map_err(|_| INVALID)?
    }
    pub(in crate::input) fn enqueue(
        self,
        session: &Monitor,
        origin: Attribution,
        thumbnail: Option<async_channel::Sender<Vec<u8>>>,
    ) -> Record {
        let event = Record::now();
        if let Some(app) = DesktopWorkspace::application()
            && let Some(live) = active(session)
            && let Ok(grant) = history_grant(Intent::Observe, session.allowed(None))
            && let Ok(hold) = session.orders.reserve()
        {
            let access = app.tasks.history_access();
            let hold = hold.accepted();
            commit::submit(session, live, move |db| {
                let items = match self {
                    Self::Group(items) => items,
                    item => vec![item],
                };
                let mut record = Observation::new(event, origin, None, access, grant);
                for item in items {
                    record.add(item.freeze()?, None)?;
                }
                if let Some(sender) = thumbnail
                    && !sender.is_closed()
                    && let [member] = record.members.as_slice()
                    && let Some(bytes) = &member.frozen.thumbnail
                {
                    let _ = sender.try_send(bytes.clone());
                }
                hold.finish(db, record, false)
            });
        }
        event
    }
    pub(crate) fn rich_formats(
        rtf: Option<Vec<u8>>,
        html: Option<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        let mut formats = plist::Dictionary::new();
        for (id, data) in [("public.rtf", rtf), ("public.html", html)] {
            if let Some(bytes) = data {
                formats.insert(id.into(), plist::Value::Data(bytes));
            }
        }
        if formats.is_empty() {
            return Ok(None);
        }
        let mut encoded = Vec::new();
        plist::Value::Dictionary(formats)
            .to_writer_binary(&mut encoded)
            .map_err(|_| INVALID)?;
        Ok(Some(encoded))
    }
    fn freeze(self) -> Result<Frozen> {
        let mut result = Frozen::default();
        match self {
            Self::Group(_) => return Err(INVALID),
            Self::Text { text, rtf, html } => {
                result.value.text = Some(text);
                result.value.rich = Self::rich_formats(rtf, html)?;
            }
            Self::Files { paths, describe } => {
                if paths.is_empty() {
                    return Err(INVALID);
                }
                let metadata=paths.iter().map(|path|{
                    let path_ref=std::path::Path::new(path);
                    let size=path_ref.metadata().ok().filter(|m|!m.is_dir()).map(|m|m.len());
                    serde_json::json!({"name":path_ref.file_name().and_then(|v|v.to_str()).unwrap_or(path),
                        "type":describe(path),"size":size})
                }).collect::<Vec<_>>();
                result.metadata = Some(serde_json::to_vec(&metadata).map_err(|_| INVALID)?);
                result.value.text = Some(paths.join("\n"));
                result.value.files = paths;
            }
            Self::Image {
                data,
                masks,
                preview,
            } => {
                if data.is_empty() {
                    return Err(INVALID);
                }
                if let Some((dimensions, thumbnail)) = preview(&data) {
                    result.dimensions = Some(dimensions);
                    result.thumbnail = (!thumbnail.is_empty()).then_some(thumbnail);
                }
                result.value.composite = Arc::unwrap_or_clone(data);
                result.value.markup = masks;
            }
        }
        Ok(result)
    }
    /// "Add from clipboard" is an explicit retention gesture even when
    /// background history is paused. Use the exact same per-member encoder.
    pub(crate) fn publish_explicit(
        self,
        db: &Live,
        origin: Attribution,
        access: WriteSnapshot,
        uses: Arc<[UseGrant]>,
    ) -> std::result::Result<(String, Uuid), crate::local::Error> {
        let grant = history_grant(Intent::Copy, access.valid())?;
        let mut record = Observation::new(Record::now(), origin, None, access, grant);
        record.uses = uses;
        let items = match self {
            Self::Group(items) => items,
            one => vec![one],
        };
        for mut item in items {
            let image = if let Self::Image { preview, .. } = &mut item {
                *preview = crate::input::incoming::preview;
                true
            } else {
                false
            };
            let value = item.freeze()?;
            if (image && value.thumbnail.is_none())
                || (!image && value.value.text.as_ref().is_none_or(String::is_empty))
            {
                return Err(crate::local::Error::Invalid);
            }
            record.add(value, None)?;
        }
        Ok((record.publish(db)?, record.key()))
    }

    pub(in crate::input) fn prepare(self, png: fn(&[u8]) -> Option<Vec<u8>>) -> Result<Frozen> {
        let mut snapshot = self.freeze()?;
        super::load::normalize(&mut snapshot.value, png)?;
        Ok(snapshot)
    }
}

struct Member {
    frozen: Frozen,
    files: Vec<FileRef>,
}
/// A confirmed event keeps only its own native payload until acknowledged.
/// Its stable key, timestamp and file witnesses survive accounting retries.
pub(super) struct Observation {
    event: Record,
    origin: Attribution,
    bundle: Option<String>,
    access: WriteSnapshot,
    uses: Arc<[UseGrant]>,
    grant: Option<ReadGrant>,
    members: Vec<Member>,
    attempted: bool,
}
impl Observation {
    fn new(
        event: Record,
        origin: Attribution,
        bundle: Option<String>,
        access: WriteSnapshot,
        grant: ReadGrant,
    ) -> Self {
        Self {
            event,
            origin,
            bundle,
            access,
            uses: Arc::default(),
            grant: Some(grant),
            members: Vec::new(),
            attempted: false,
        }
    }
    pub(super) fn key(&self) -> Uuid {
        Uuid::from_bytes(self.event.id)
    }
    fn can_save(&self) -> bool {
        self.access.valid() && self.uses.iter().all(|grant| grant.allows(Permission::Save))
    }
    fn add(&mut self, frozen: Frozen, witnesses: Option<Vec<FileRef>>) -> Result<()> {
        if let Some(mask) = frozen.value.markup.as_deref() {
            masks::validate(mask)?
        }
        let files = witnesses.unwrap_or_else(|| {
            frozen
                .value
                .files
                .iter()
                .map(|path| freeze_file(path.into()))
                .collect()
        });
        if !files.iter().map(|f| f.path.to_str()).eq(frozen
            .value
            .files
            .iter()
            .map(|path| Some(path.as_str())))
        {
            return Err(INVALID);
        }
        self.members.push(Member { frozen, files });
        Ok(())
    }
    pub(super) fn authorize(&mut self, monitor: &Monitor) -> Result<()> {
        if !self.can_save() {
            return Err(INVALID);
        }
        self.grant = Some(history_grant(
            Intent::Observe,
            monitor.allowed(self.bundle.as_deref()),
        )?);
        Ok(())
    }
    pub(super) fn save(&mut self, db: &Live) -> Result<commit::Commit> {
        let event = self.key();
        if self.attempted && db.commit_fact(event)? != CommitFact::Uncommitted {
            // Receipt lost, retired, or subsequently removed. No replay can
            // make a committed or deleted event into a new observation.
            return Ok(commit::Commit::Saved {
                history: false,
                scan: Ok(None),
            });
        }
        self.attempted = true;
        let owner = self.publish(db)?;
        let image = matches!(self.members.as_slice(), [one] if !one.frozen.value.composite.is_empty())
            && self.uses.iter().all(UseGrant::can_recognize);
        Ok(commit::saved(
            db,
            &owner,
            image.then_some(event),
            self.uses.clone(),
        ))
    }

    fn publish(&mut self, db: &Live) -> Result<String> {
        let event = self.key();
        if !self.can_save() {
            return Err(INVALID);
        }
        let grant = self.grant.take().ok_or(INVALID)?;
        let summary = if let [member] = self.members.as_slice() {
            Some(&member.frozen)
        } else {
            None
        };
        let members = self
            .members
            .iter()
            .map(|member| {
                let value = &member.frozen.value;
                let material = if !member.files.is_empty() {
                    Material::Files(&member.files)
                } else if let Some(text) = value.text.as_deref() {
                    Material::Text(text)
                } else {
                    Material::Image(&value.composite)
                };
                HistoryMember {
                    material,
                    rich: value.rich.as_deref(),
                    markup: value.markup.as_deref(),
                }
            })
            .collect::<Vec<_>>();
        let info = HistoryInfo {
            source: self.origin.0.as_deref(),
            url: self.origin.1.as_deref(),
            dimensions: summary.and_then(|s| s.dimensions.as_deref()),
            thumbnail: summary.and_then(|s| s.thumbnail.as_deref()),
            file_summary: summary.and_then(|s| s.metadata.as_deref()),
            file_caption: summary
                .filter(|s| !s.value.files.is_empty())
                .and_then(|s| s.value.text.as_deref()),
        };
        let receipt = db.save_history(
            event,
            self.event.stamp + REFERENCE,
            info,
            &members,
            grant,
            || !self.can_save(),
        )?;
        Ok(canonical(*receipt.entry.as_bytes()))
    }
}

impl Application {
    /// Only an explicit copy of retainable content may add a new history
    /// observation. Replaying a clipboard event already has a usage receipt.
    pub(crate) fn copy_materials(
        &self,
        recordable: bool,
        access: WriteSnapshot,
        selected: &[Selected],
        items: Vec<Port>,
        write: impl FnOnce(crate::input::output::ClipboardWrite<'_>) -> Write,
    ) -> Write {
        if selected.len() != items.len() {
            return Write::Failed;
        }
        let Some(uses) = selected
            .iter()
            .map(|s| s.use_grant().cloned())
            .collect::<Option<Arc<[_]>>>()
        else {
            return Write::Failed;
        };
        let can_save = || {
            access.valid()
                && selected
                    .iter()
                    .all(|item| item.allows(crate::content::Permission::Save))
        };
        let eligible = recordable
            && can_save()
            && selected
                .iter()
                .all(|item| item.retention() == Retention::Library || item.publication().is_some())
            && selected
                .iter()
                .any(|item| item.origin() != Origin::Clipboard);
        let monitor = self.clipboard(0);
        let write = |items: &[Port]| {
            let result = write(crate::input::output::ClipboardWrite { items, selected });
            if let Write::Published { generation, .. } = &result {
                monitor.restrict_write(*generation, uses.clone());
            }
            result
        };
        if !eligible || !monitor.allowed(None) {
            return write(&items);
        }
        let Ok(hold) = monitor.orders.reserve() else {
            return Write::Failed;
        };
        let result = write(&items);
        if let Write::Published {
            application: Some(bundle),
            ..
        } = &result
            && !bundle.is_empty()
            && can_save()
            && active(&monitor).is_some()
        {
            let files = selected.iter().map(|s| s.files().map(<[FileRef]>::to_vec));
            let _ = self.record_copy(
                hold,
                access,
                bundle.clone(),
                (Some("AndThen".into()), None),
                items.into_iter().zip(files).collect(),
                uses,
            );
        }
        result
    }

    /// Both window writes and prepared delivery use this same event key,
    /// FIFO and failed-observation owner. Replays only append a use.
    pub(in crate::input) fn record_copy(
        &self,
        hold: order::Reservation,
        access: WriteSnapshot,
        bundle: String,
        origin: Attribution,
        materials: Vec<(Port, Option<Vec<FileRef>>)>,
        uses: Arc<[UseGrant]>,
    ) -> Receipt {
        let allowed = !bundle.is_empty()
            && access.valid()
            && self
                .preferences
                .get()
                .is_some_and(|profile| profile.allowed(false, &bundle));
        let Ok(grant) = history_grant(Intent::Observe, allowed) else {
            return Receipt::Copied;
        };
        let (tx, rx) = async_channel::bounded(1);
        let Some(live) = self.store() else {
            return Receipt::Recording(rx);
        };
        let mut record = Observation::new(Record::now(), origin, Some(bundle), access, grant);
        record.uses = uses;
        let hold = hold.accepted();
        commit::submit(&self.clipboard(0), live, move |db| {
            let saved = (|| {
                for (item, files) in materials {
                    record.add(item.freeze()?, files)?;
                }
                hold.finish(db, record, false)
            })();
            let _ = tx.try_send(saved.is_ok());
            saved
        });
        Receipt::Recording(rx)
    }
}

#[derive(Default)]
pub(in crate::input) struct Frozen {
    pub value: crate::pages::delivery::media::Output,
    dimensions: Option<String>,
    thumbnail: Option<Vec<u8>>,
    metadata: Option<Vec<u8>>,
}
pub(in crate::input) fn usage(
    session: &Monitor,
    sent: &crate::pages::delivery::media::Output,
    target: &str,
    bundle: Option<&str>,
    group: bool,
) {
    let Some(live) = active(session).filter(|_| session.allowed(bundle)) else {
        return;
    };
    let owner = sent.id.to_string().to_ascii_uppercase();
    let event = sent.history_event;
    let version = sent.version;
    let target = target.to_owned();
    let format = if group {
        "多项"
    } else {
        format(
            !sent.composite.is_empty(),
            !sent.files.is_empty(),
            sent.rich.is_some(),
        )
    };
    let Ok(hold) = session.orders.reserve() else {
        return;
    };
    let hold = hold.accepted();
    commit::submit(session, live, move |db| {
        let _hold = hold;
        Delivery {
            owner: &owner,
            event,
            version,
            pasted: true,
            target: (!target.is_empty()).then_some(target.as_str()),
            format,
            rich: None,
        }
        .publish(db)?;
        Ok(commit::Commit::Saved {
            history: false,
            scan: Ok(None),
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    #[test]
    fn attached_formats_round_trip_verbatim_without_rewriting_the_plain_body() {
        let text = String::from("\u{feff}一\0二");
        let snapshot = Port::Text {
            text: text.clone(),
            rtf: Some(vec![0, 1]),
            html: Some(vec![2, 3]),
        }
        .freeze()
        .unwrap();
        let formats = snapshot.value.rich_formats().unwrap();
        assert_eq!(formats["public.rtf"].as_data(), Some(&[0, 1][..]));
        assert_eq!(formats["public.html"].as_data(), Some(&[2, 3][..]));
        assert_eq!(snapshot.value.text.as_deref(), Some(text.as_str()));
    }

    #[test]
    fn frozen_samples_publish_once_and_invalid_samples_do_not_block_later_events() {
        let root = std::env::temp_dir().join(new_record_id());
        let db = Live::open(&root, false, 4096).unwrap();
        let _workspace = DesktopWorkspace::isolated(db.clone());
        let app = DesktopWorkspace::application().unwrap();
        let monitor = app.clipboard(1);
        let profile = app.preferences.get_or_init(|| {
            std::rc::Rc::new(crate::preferences::Profile::open(&root.join("prefs")))
        });
        let (tx, rx) = mpsc::channel();
        Port::plain("excluded".into()).enqueue(&monitor, (None, None), None);
        profile.remember(true);
        let mut copies = vec![];
        let unreadable = Arc::new(Vec::new());
        for readable in [true, false, true] {
            let port = if readable {
                Port::plain("内容\0第二行".into())
            } else {
                Port::Image {
                    data: unreadable.clone(),
                    masks: None,
                    preview: |_| None,
                }
            };
            let record = port.enqueue(&monitor, (Some("test".into()), None), None);
            if readable {
                copies.push(canonical(record.id));
            }
        }
        monitor.journal.submit(move || tx.send(()).unwrap());
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(Arc::strong_count(&unreadable), 1);
        drop(monitor);
        drop(_workspace);
        assert_eq!(db.revision(), 2);
        let owners = db
            .read(|c, _| c.clipboard_page("", "all", false, Default::default(), 2))
            .unwrap();
        assert_eq!(owners.len(), 1);
        let id = canonical(owners[0].entry);
        let mut actual = vec![];
        db.read(|catalog, _| {
            catalog.usage_page(&id, None, 10, |key, _| {
                actual.push(std::str::from_utf8(key).unwrap().to_owned());
                Ok(())
            })
        })
        .unwrap();
        actual.sort();
        copies.sort();
        assert_eq!(actual, copies);
        let content = db.repository(|repo| repo.body(&id)).unwrap().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&content).unwrap();
        assert_eq!(body["text"], "内容\0第二行");
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
