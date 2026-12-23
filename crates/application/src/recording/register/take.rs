//! Admit one finalized movie per take. The native decoder lends only its
//! cover and audio facts. No database handle, row, or retry crosses the adapter.
mod destination;
mod inspection;
use crate::{
    recording::{
        Options,
        audio::Contributions,
        control::Active,
        media::{self, catalog},
        movie::{Object, Writer},
        run::{Evidence, Job, Signal},
    },
    workspace::DesktopWorkspace,
};
use andthen_storage::live::Live;
pub use destination::Destination;
pub use inspection::{
    AudioTrack, Edit, POSTER, PacketClock, Poster, Sample, Span, Track, assess, track,
};
use std::{
    fs,
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[repr(C)]
#[derive(PartialEq, Eq, Clone, Copy)]
pub struct File {
    folder: Object,
    file: Object,
    length: i64,
    modified: i64,
    modified_ns: i64,
    changed: i64,
    changed_ns: i64,
}

impl File {
    fn stamp(self) -> media::playback::MovieStamp {
        #[cfg(unix)]
        let modified = (self.modified, self.modified_ns);
        #[cfg(windows)]
        let modified = (
            self.modified / 10_000_000 - 11644473600,
            self.modified % 10_000_000 * 100,
        );
        media::playback::MovieStamp {
            object: self.file,
            length: self.length,
            modified,
        }
    }

    #[cfg(windows)]
    fn read(path: &Path) -> Option<Self> {
        use crate::recording::output::{Folder, file_id};
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let folder = Folder::inspect(path.parent()?.to_owned()).ok()?;
        let file = fs::OpenOptions::new()
            .access_mode(0x80)
            .custom_flags(0x00200000)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let (volume, index) = file_id(&file).ok()?;
        let (disk, parent) = folder.identity();
        Some(Self {
            folder: Object::new(disk, parent),
            file: Object::new(volume, index),
            length: meta.len().try_into().ok()?,
            modified: meta.last_write_time() as i64,
            modified_ns: 0,
            changed: meta.creation_time() as i64,
            changed_ns: 0,
        })
    }

    #[cfg(unix)]
    fn read(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        // /var may be a system alias. The selected folder and the movie
        // itself must still be the original objects, never symlinks.
        let parent = path.parent()?;
        let folder = fs::symlink_metadata(parent).ok()?;
        let file = fs::symlink_metadata(path).ok()?;
        if !folder.is_dir() || !file.is_file() {
            return None;
        }
        Some(Self {
            folder: Object::new(folder.dev(), folder.ino()),
            file: Object::new(file.dev(), file.ino()),
            length: file.len().try_into().ok()?,
            modified: file.mtime(),
            modified_ns: file.mtime_nsec(),
            changed: file.ctime(),
            changed_ns: file.ctime_nsec(),
        })
    }
}

#[derive(Default)]
pub struct Audio {
    tracks: usize,
    mixed: Option<Contributions>,
    unavailable: bool,
    gap: bool,
    synchronized: bool,
}
impl Audio {
    fn assessment(&self, expected: bool) -> andthen_core::recording::Sound {
        andthen_core::recording::andthen_recording_sound(
            expected,
            self.tracks > 0,
            self.unavailable,
            self.gap,
            self.synchronized,
        )
    }
    pub fn with_mix(mut self, inputs: Contributions) -> Self {
        self.mixed = Some(inputs);
        self
    }

    /// A decoder may report a single valid AAC track even if one of the
    /// requested inputs never arrived. Only a real mixer can attest both
    /// sources in a single stream. Separate tracks must each pass inspection.
    fn selected_warning(&self, options: Options, en: bool) -> &'static str {
        let issue = self.warning(options.system || options.microphone, en);
        if !issue.is_empty() {
            return issue;
        }
        let missing = match self.mixed {
            Some(inputs) => {
                (options.system && !inputs.system) || (options.microphone && !inputs.microphone)
            }
            None => options.system && options.microphone && self.tracks < 2,
        };
        if !missing {
            return "";
        }
        if en {
            "The video plays, but some selected audio sources could not be verified."
        } else {
            "视频可播放，但未能确认所有已选声音来源，请检查音轨。"
        }
    }
    pub fn warning(&self, expected: bool, en: bool) -> &'static str {
        use andthen_core::recording::Sound;
        let l = |zh, english| if en { english } else { zh };
        match self.assessment(expected) {
            Sound::Ok => "",
            Sound::Unexpected => l(
                "静音录制中检测到音轨，请检查视频。",
                "Unexpected audio track in a muted recording. Check the video.",
            ),
            Sound::Unknown => l(
                "视频可播放，但无法确认录制是否静音。",
                "The video plays, but silence could not be verified.",
            ),
            Sound::Unreadable => l(
                "视频可播放，但部分音轨未启用或不可读，请检查声音。",
                "The video plays, but some audio tracks are disabled or unreadable.",
            ),
            Sound::Absent => l(
                "视频可播放，但未检测到所选声音的音轨。",
                "The video plays, but the selected audio track is missing.",
            ),
            Sound::Gap => l(
                "视频可播放，但音轨中有缺失片段，请检查声音。",
                "The video plays, but there are gaps in its audio.",
            ),
            Sound::OutOfSync => l(
                "视频可播放，但音轨与画面起止时间不一致，请检查同步。",
                "The video plays, but audio and video do not start and end together.",
            ),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Status {
    Committed,
    Replaced,
    Timeout,
    Failed,
    Cancelled,
}

const REGISTER_BUDGET: Duration = Duration::from_secs(8);

pub struct Registration {
    id: String,
    active: Active,
    store: Option<Arc<Live>>,
    en: bool,
    deadline: Instant,
    file: File,
    path: String,
    cover: Vec<u8>,
    valid: bool,
    _witness: Witness,
}
pub struct Finished {
    task: Arc<Registration>,
    result: Status,
}
/// Opened immediately after the native sink exclusively creates its file.
/// The witness keeps the original file object alive until review and never
/// trusts a path that has been replaced while encoding or decoding.
pub struct Witness {
    path: std::path::PathBuf,
    original: File,
    _guard: fs::File,
}
pub struct Verified(Witness, File, Vec<u8>);
impl Witness {
    pub fn open(
        path: std::path::PathBuf,
        folder: &crate::recording::output::Folder,
    ) -> Option<Self> {
        #[cfg(windows)]
        let (guard, vol, index) = {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_READ_ATTRIBUTES, FILE_SHARE_READ|WRITE, OPEN_REPARSE_POINT.
            let guard = fs::OpenOptions::new()
                .access_mode(0x80)
                .share_mode(3)
                .custom_flags(0x00200000)
                .open(&path)
                .ok()?;
            let (volume, index) = crate::recording::output::file_id(&guard).ok()?;
            (guard, volume, index)
        };
        #[cfg(unix)]
        let (guard, vol, index) = {
            use std::os::unix::fs::MetadataExt;
            let mut options = fs::OpenOptions::new();
            options.read(true);
            #[cfg(target_os = "macos")]
            {
                // Do not follow a swapped symlink or block opening a FIFO.
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let guard = options.open(&path).ok()?;
            let metadata = guard.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            (guard, metadata.dev(), metadata.ino())
        };
        let original = File::read(&path)?;
        let (disk, parent) = folder.identity();
        (original.folder == Object::new(disk, parent) && original.file == Object::new(vol, index))
            .then_some(Self {
                path,
                original,
                _guard: guard,
            })
    }
    pub fn verify(self, decode: impl FnOnce() -> Option<Vec<u8>>) -> Option<Verified> {
        let sealed = File::read(&self.path)?;
        if sealed.folder != self.original.folder
            || sealed.file != self.original.file
            || sealed.length <= 0
        {
            return None;
        }
        let cover = decode()?;
        (File::read(&self.path)? == sealed).then_some(Verified(self, sealed, cover))
    }
}
impl Registration {
    pub fn verified(session: &Active, movie: Verified, audio: Audio, en: bool) -> Option<Self> {
        let options = session.target()?.options;
        let sound = audio.selected_warning(options, en);
        let Verified(witness, file, cover) = movie;
        let path = witness.path.to_str()?.to_owned();
        let work = session.run(
            Signal::Playable,
            Evidence {
                writer: true,
                sound: !sound.is_empty(),
                ..Default::default()
            },
            "",
            sound,
            0,
            en,
        );
        if work.job != Job::Register {
            return None;
        }
        let valid = Path::new(&path).is_absolute()
            && !path.contains('\0')
            && session.registering(&path).is_some();
        Some(Self {
            id: session.take_id().to_string().to_uppercase(),
            active: session.clone(),
            store: DesktopWorkspace::application()
                .filter(|app| app.recorder.owns(session))
                .and_then(|app| app.store()),
            en,
            deadline: Instant::now() + REGISTER_BUDGET,
            file,
            path,
            cover,
            valid,
            _witness: witness,
        })
    }

    fn verify(&self) -> Status {
        let left = self
            .deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(500));
        if left.is_zero() {
            return Status::Timeout;
        }
        let path = self.path.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        // Only a stat can outlive the deadline. It never owns a store,
        // a take or a commit capability.
        if std::thread::Builder::new()
            .spawn(move || {
                let _ = tx.send(File::read(Path::new(&path)));
            })
            .is_err()
        {
            return Status::Failed;
        }
        match rx.recv_timeout(left) {
            Ok(snapshot) if Instant::now() < self.deadline => {
                if snapshot == Some(self.file) {
                    Status::Committed
                } else {
                    Status::Replaced
                }
            }
            _ => Status::Timeout,
        }
    }
    fn publish(&self) -> Status {
        if !self.valid {
            return Status::Replaced;
        }
        let Some(store) = &self.store else {
            return Status::Failed;
        };
        let input = media::Input {
            local: true,
            valid_path: true,
            ..Default::default()
        };
        let mut review = media::Review::new(media::Operation::Register);
        if review.advance(input, |_, _| media::Evidence::Failed) != media::Phase::Commit {
            return Status::Failed;
        }
        loop {
            if Instant::now() >= self.deadline {
                return Status::Timeout;
            }
            if self.active.registering(&self.path).is_none() {
                return Status::Cancelled;
            }
            let mut outcome = Status::Failed;
            let mut permit = None;
            let facts = catalog::Facts {
                registration_id: Some(&self.id),
                stamp: Some(self.file.stamp()),
                store: Some(store),
                target: None,
                path: &self.path,
                artwork: &self.cover,
            };
            let accepted = catalog::run(&mut review, input, facts, |step| {
                if step != media::Step::ConfirmWriter {
                    return media::Evidence::Failed;
                }
                outcome = self.verify();
                if outcome != Status::Committed {
                    return media::Evidence::Absent;
                }
                // Acquire after the stat, and hold through the single insert.
                // Retirement can win during any wait but cannot split a commit.
                permit = self.active.registering(&self.path);
                if permit.is_none() {
                    outcome = Status::Cancelled;
                    return media::Evidence::Absent;
                }
                if Instant::now() >= self.deadline {
                    outcome = Status::Timeout;
                    return media::Evidence::Absent;
                }
                media::Evidence::Present
            });
            drop(permit);
            match accepted {
                Ok(()) => return outcome,
                Err(catalog::BUSY) => std::thread::sleep(
                    Duration::from_millis(25)
                        .min(self.deadline.saturating_duration_since(Instant::now())),
                ),
                Err(_) => return Status::Failed,
            }
        }
    }

    pub async fn execute(self) -> Finished {
        let (sender, receiver) = async_channel::bounded(1);
        // One short-lived worker per recording. No executor thread is held
        // waiting for an ejected volume or the history writer.
        let task = Arc::new(self);
        let job = task.clone();
        let _ = std::thread::Builder::new().spawn(move || {
            let result = job.publish();
            drop(job);
            let _ = sender.try_send(result);
        });
        let result = receiver.recv().await.unwrap_or(Status::Failed);
        Finished { task, result }
    }
}
impl Finished {
    pub(in crate::recording) fn retry_path(&self) -> Option<&str> {
        let task = &self.task;
        if !matches!(self.result, Status::Failed | Status::Timeout)
            || !task.valid
            || task.active.registering(&task.path).is_none()
        {
            return None;
        }
        let app = DesktopWorkspace::application()?;
        (app.recorder.owns(&task.active) && Arc::ptr_eq(&app.store()?, task.store.as_ref()?))
            .then_some(&task.path)
    }

    // Consume the failed attempt. The original open file, sealed metadata,
    // row ID and owner survive. publish() rechecks the file inside the lease.
    pub fn retry(self) -> Result<Registration, Self> {
        if self.retry_path().is_none() {
            return Err(self);
        }
        match Arc::try_unwrap(self.task) {
            Ok(mut task) => {
                task.deadline = Instant::now() + REGISTER_BUDGET;
                Ok(task)
            }
            Err(task) => Err(Self {
                task,
                result: self.result,
            }),
        }
    }

    /// Deliver only on the foreground thread and only to the originating app.
    pub fn finish(self) -> bool {
        let task = self.task;
        let (signal, detail) = match self.result {
            Status::Committed => (Signal::Registered, ""),
            Status::Replaced => (Signal::Changed, ""),
            Status::Timeout => (Signal::Rejected, media::playback::timeout(task.en)),
            Status::Failed => (
                Signal::Rejected,
                if task.en {
                    "Could not write the recording to the library."
                } else {
                    "无法写入资料库，请检查可用空间。"
                },
            ),
            Status::Cancelled => return false,
        };
        let next = task
            .active
            .run(signal, Evidence::default(), detail, "", 0, task.en);
        if self.result != Status::Committed || !matches!(next.job, Job::Deliver(_)) {
            return false;
        }
        if let Some(app) = DesktopWorkspace::application()
            && let Some(store) = task.store.as_ref()
            && app.store().is_some_and(|live| Arc::ptr_eq(&live, store))
        {
            app.library.notify_commit();
            true
        } else {
            false
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::recording::{control::Lease, output::Folder, report::Notice};
    use std::{os::unix::fs::symlink, path::PathBuf};

    fn fixture(test: impl FnOnce(&Arc<Live>, &Path)) {
        let root = std::env::temp_dir().join(format!("AndThen-take-{}", uuid::Uuid::new_v4()));
        {
            let store = Live::open(&root, false, 1 << 20).unwrap();
            let _app = DesktopWorkspace::isolated(store.clone());
            let folder = root.join("movies");
            fs::create_dir(&folder).unwrap();
            test(&store, &folder);
        }
        fs::remove_dir_all(root).unwrap();
    }
    fn start(path: &Path) -> Lease {
        start_with_audio(path, false)
    }
    fn start_with_audio(path: &Path, system: bool) -> Lease {
        let session = DesktopWorkspace::application()
            .unwrap()
            .recorder
            .acquire(false)
            .unwrap();
        let mut plan = andthen_core::recording::draft::Plan::default();
        plan.options.system = system;
        session.begin(plan);
        let evidence = Evidence {
            writer: true,
            ..Default::default()
        };
        for (signal, job) in [
            (Signal::Launch, Job::BindDirectory),
            (Signal::Directory, Job::AwaitControls),
            (Signal::Controls, Job::Construct),
            (Signal::Constructed, Job::Start),
            (Signal::Stop, Job::Saving),
            (Signal::WriterFinished, Job::Review),
        ] {
            assert_eq!(
                session
                    .run(signal, evidence, path.to_str().unwrap(), "", 0, true)
                    .job,
                job
            );
        }
        session
    }
    fn claim(take: &Lease, path: &Path, valid: bool) -> Option<Registration> {
        claim_with_audio(take, path, valid, false)
    }
    fn claim_with_audio(
        take: &Lease,
        path: &Path,
        valid: bool,
        audio: bool,
    ) -> Option<Registration> {
        let folder = Folder::inspect(path.parent().unwrap().to_owned()).unwrap();
        let output = Destination::new(folder, path.to_owned()).unwrap();
        if valid {
            output.started();
        }
        output.ended();
        if !output.seal() {
            return None;
        }
        let (video, track) = inspection::intact();
        let tracks = [track];
        let sound = assess(video, true, &tracks[..usize::from(audio)]);
        let cover = b"cover".to_vec();
        Registration::verified(take, output.decoded(cover)?, sound, true)
    }
    fn file(folder: &Path) -> PathBuf {
        let path = folder.join("完成.mp4");
        fs::write(&path, b"writer-owned").unwrap();
        path
    }

    #[test]
    fn exclusive_sink_allows_appends_only_until_the_review_begins() {
        fixture(|live, folder| {
            let path = file(folder);
            let dir = crate::recording::output::Folder::inspect(folder.to_owned()).unwrap();
            let writer = Witness::open(path.clone(), &dir).unwrap();
            fs::write(&path, b"final bytes after the sink flushed").unwrap();
            let reviewed = writer.verify(|| Some(b"cover".to_vec())).unwrap();
            let take = start(&path);
            let job = Registration::verified(&take, reviewed, Audio::default(), true).unwrap();
            let revision = live.revision();
            assert_eq!(job.publish(), Status::Committed);
            assert_ne!(live.revision(), revision);
        })
    }
    #[test]
    fn native_receipt_with_unexpected_audio_is_saved_and_flagged_against_the_confirmed_plan() {
        fixture(|live, folder| {
            let path = file(folder);
            let take = start(&path);
            let job = claim_with_audio(&take, &path, true, true).unwrap();
            let revision = live.revision();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let finished = runtime.block_on(job.execute());
            assert_eq!(finished.result, Status::Committed);
            assert!(finished.finish());
            assert_eq!(live.revision(), revision + 1);
            assert!(matches!(
                DesktopWorkspace::application().unwrap().recorder.notice(),
                Some(Notice::Warning(w)) if w.detail.contains("Unexpected audio track")
            ));
        })
    }
    #[test]
    fn playable_movie_with_missing_audio_is_committed_with_a_warning() {
        fixture(|live, folder| {
            let path = file(folder);
            let dir = crate::recording::output::Folder::inspect(folder.to_owned()).unwrap();
            let writer = Witness::open(path.clone(), &dir).unwrap();
            let reviewed = writer.verify(|| Some(b"cover".to_vec())).unwrap();
            let take = start_with_audio(&path, true);
            let job = Registration::verified(&take, reviewed, Audio::default(), true).unwrap();
            let revision = live.revision();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let finished = runtime.block_on(job.execute());
            assert_eq!(finished.result, Status::Committed);
            assert!(finished.finish());
            assert_eq!(live.revision(), revision + 1);
            assert!(matches!(
                DesktopWorkspace::application().unwrap().recorder.notice(),
                Some(Notice::Warning(w)) if w.detail.contains("audio track is missing")
            ));
        })
    }
    #[test]
    fn exclusive_sink_revalidates_before_decode_after_decode_and_before_publication() {
        fixture(|live, folder| {
            let path = file(folder);
            let dir = crate::recording::output::Folder::inspect(folder.to_owned()).unwrap();
            let revision = live.revision();
            let writer = Witness::open(path.clone(), &dir).unwrap();
            fs::rename(&path, folder.join("original.mp4")).unwrap();
            fs::write(&path, b"substitute").unwrap();
            assert!(
                writer
                    .verify(|| panic!("must not decode a substituted file"))
                    .is_none()
            );
            let writer = Witness::open(path.clone(), &dir).unwrap();
            assert!(
                writer
                    .verify(|| {
                        fs::write(&path, b"changed during decode").unwrap();
                        Some(Vec::new())
                    })
                    .is_none()
            );
            let writer = Witness::open(path.clone(), &dir).unwrap();
            let reviewed = writer.verify(|| Some(Vec::new())).unwrap();
            let take = start(&path);
            let job = Registration::verified(&take, reviewed, Audio::default(), true).unwrap();
            fs::write(&path, b"different file at commit").unwrap();
            assert_eq!(job.publish(), Status::Replaced);
            assert_eq!(live.revision(), revision);
        })
    }
    #[test]
    fn reviewed_take_records_the_exact_location_cover_and_index_only_once() {
        fixture(|live, folder| {
            let path = file(folder);
            let session = start(&path);
            let job = claim(&session, &path, true).unwrap();
            assert!(claim(&session, &path, true).is_none());
            let old = live.revision();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let finished = runtime.block_on(job.execute());
            assert_eq!(finished.result, Status::Committed);
            assert!(finished.finish());
            assert!(matches!(
                DesktopWorkspace::application().unwrap().recorder.notice(),
                Some(Notice::Saved)
            ));
            assert_eq!(live.revision(), old + 1);
            assert!(claim(&session, &path, true).is_none());
            live.read(|db, _| {
                let mut keys = vec![];
                db.matching_ids("完成", Some("recording"), false, false, |id| {
                    keys.push(id.to_string());
                    Ok(())
                })?;
                assert_eq!(keys.len(), 1);
                db.browse(&keys, false, |_, r| {
                    let doc: serde_json::Value = serde_json::from_slice(r.body).unwrap();
                    assert_eq!(doc["text"], path.to_str().unwrap());
                    let stamp: media::playback::MovieStamp =
                        serde_json::from_value(doc["movieStamp"].clone()).unwrap();
                    assert_eq!(stamp, File::read(&path).unwrap().stamp());
                    assert_eq!(r.thumbnail, Some(b"cover".as_slice()));
                    Ok(())
                })
            })
            .unwrap();
        })
    }

    #[test]
    fn acquired_snapshot_finishes_after_registration_failure_and_movie_replacement() {
        use crate::{
            content::Origin, content::Retention, recording::snapshot::Action,
            recording::snapshot::Input, recording::snapshot::Queue, recording::snapshot::Still,
            workspace::jobs,
        };
        let root = std::env::temp_dir().join(format!("AndThen-still-{}", uuid::Uuid::new_v4()));
        let (reference, id, before, after) = {
            let live = Live::open(&root, false, 1 << 20).unwrap();
            let _workspace = DesktopWorkspace::isolated(live.clone());
            let folder = &root.join("movies");
            fs::create_dir(folder).unwrap();
            let app = DesktopWorkspace::application().unwrap();
            let path = file(folder);
            let take = app.recorder.acquire(false).unwrap();
            take.begin(Default::default());
            let evidence = Evidence {
                writer: true,
                ..Default::default()
            };
            for (signal, job) in [
                (Signal::Launch, Job::BindDirectory),
                (Signal::Directory, Job::AwaitControls),
                (Signal::Controls, Job::Construct),
                (Signal::Constructed, Job::Start),
                (Signal::Started, Job::Monitor),
            ] {
                assert_eq!(
                    take.run(signal, evidence, path.to_str().unwrap(), "", 0, true)
                        .job,
                    job
                );
            }
            let mut q = Queue::default();
            let frame = take.request_snapshot().unwrap();
            let late = take.request_snapshot().unwrap();
            let ticket = q.apply(0, Input::Request).ticket;
            let now = || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64
            };
            let before = now();
            assert_eq!(q.apply(ticket, Input::Acquired).action, Action::Encode);
            let frame = frame.acquired().unwrap();
            let after = now();
            assert!(app.tasks.blocks_close());
            for (signal, job) in [
                (Signal::Stop, Job::Saving),
                (Signal::WriterFinished, Job::Review),
            ] {
                assert_eq!(
                    take.run(signal, evidence, path.to_str().unwrap(), "", 0, true)
                        .job,
                    job
                );
            }
            let job = claim(&take, &path, true).unwrap();
            let id = job.id.clone();
            assert!(take.request_snapshot().is_err());
            assert!(late.acquired().is_err());
            let driver = crate::recording::driver::Foreground::new(take, None);
            live.write(|db| {
                super::super::register_take(
                    db,
                    &id,
                    folder.join("occupied.mp4").to_str().unwrap(),
                    None,
                    None,
                )
            })
            .unwrap();
            let rt = jobs::runtime().unwrap();
            let failed = rt.block_on(job.execute());
            live.repository(|repo| repo.remove(std::slice::from_ref(&id)))
                .unwrap();
            assert_eq!(failed.result, Status::Failed);
            assert!(driver.hold_failure(failed).is_ok());
            let (version, _) = driver.recovery().unwrap();
            let retry = driver.resolve(version).unwrap().retry().ok().unwrap();
            fs::rename(&path, folder.join("original.mp4")).unwrap();
            fs::write(&path, b"substitute").unwrap();
            let rejected = rt.block_on(retry.execute());
            assert_eq!(rejected.result, Status::Replaced);
            assert!(!rejected.finish());
            drop(driver);
            assert!(app.tasks.blocks_close());
            let still = Still {
                png: crate::qr::Artwork::encode("snapshot", 256)
                    .unwrap()
                    .into_png()
                    .to_vec(),
                thumbnail: vec![],
                width: 256,
                height: 256,
            };
            assert_eq!(q.apply(ticket, Input::Encoded).action, Action::Commit);
            let saved = rt.block_on(frame.publish(still, true)).unwrap();
            assert_eq!(q.apply(ticket, Input::Saved).action, Action::Success);
            assert_eq!(q.apply(ticket, Input::Saved).action, Action::Ignore);
            let selected = saved.selection.single().unwrap();
            assert_eq!(
                (selected.origin(), selected.retention()),
                (Origin::Snapshot, Retention::Library)
            );
            let shot = selected.reference().id().to_string().to_uppercase();
            let body = live
                .repository(|repo| {
                    assert!(repo.body(&id)?.is_none());
                    repo.body(&shot)
                })
                .unwrap()
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()["recordingTake"],
                id
            );
            let reader = app.tasks.reader().unwrap();
            let again = reader.select(selected.reference(), None, None).unwrap();
            assert_eq!(
                reader.rendered(&again).unwrap().pixels.as_ref(),
                crate::qr::Artwork::encode("snapshot", 256)
                    .unwrap()
                    .into_png()
                    .as_ref()
            );
            assert!(!app.tasks.blocks_close());
            (selected.reference(), id, before, after)
        };
        {
            let live = Live::open(&root, true, 1 << 20).unwrap();
            let _workspace = DesktopWorkspace::isolated(live.clone());
            let app = DesktopWorkspace::application().unwrap();
            let reader = app.tasks.reader().unwrap();
            let restored = reader.select(reference, None, None).unwrap();
            assert_eq!(restored.single().unwrap().origin(), Origin::Snapshot);
            assert_eq!(
                reader.rendered(&restored).unwrap().pixels.as_ref(),
                crate::qr::Artwork::encode("snapshot", 256)
                    .unwrap()
                    .into_png()
                    .as_ref()
            );
            let bytes = live
                .repository(|repo| {
                    assert!(repo.body(&id)?.is_none());
                    repo.body(&reference.id().to_string().to_ascii_uppercase())
                })
                .unwrap()
                .unwrap();
            let metadata: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(metadata["recordingTake"], id);
            assert!((before..=after).contains(&metadata["recordingFrameUnixMs"].as_u64().unwrap()));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_registration_keeps_one_take_and_rechecks_the_movie_on_retry() {
        for replace in [false, true] {
            fixture(|live, folder| {
                let path = file(folder);
                let take = start(&path);
                let job = claim(&take, &path, true).unwrap();
                let driver = crate::recording::driver::Foreground::new(take, None);
                let id = job.id.clone();
                let before = live.revision();
                // Force a genuine insert rejection without invalidating the SQLite
                // file descriptor. A retry must never overwrite the conflicting row.
                let conflict = folder.join("existing.mp4");
                live.write(|db| {
                    super::super::register_take(db, &id, conflict.to_str().unwrap(), None, None)
                })
                .unwrap();
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap();
                let failed = runtime.block_on(job.execute());
                live.repository(|repo| {
                    let row = repo.body(&id)?.unwrap();
                    let body: serde_json::Value = serde_json::from_slice(&row).unwrap();
                    assert_eq!(body["text"], conflict.to_str().unwrap());
                    repo.remove(std::slice::from_ref(&id))
                })
                .unwrap();
                assert_eq!(failed.result, Status::Failed);
                assert!(driver.hold_failure(failed).is_ok());
                let (version, original) = driver.recovery().unwrap();
                assert_eq!(Path::new(&original), path);
                assert!(driver.resolve(version.wrapping_sub(1)).is_none());
                let next = driver.resolve(version).unwrap().retry().ok().unwrap();
                assert_eq!(next.id, id);
                assert!(driver.resolve(version).is_none());
                if replace {
                    fs::rename(&path, folder.join("old.mp4")).unwrap();
                    fs::write(&path, b"substitute").unwrap();
                }
                live.check().unwrap();
                let done = runtime.block_on(next.execute());
                assert_eq!(
                    done.result,
                    if replace {
                        Status::Replaced
                    } else {
                        Status::Committed
                    }
                );
                assert!(done.retry_path().is_none());
                assert_eq!(done.finish(), !replace);
                assert_eq!(live.revision(), before + u64::from(!replace));
            });
        }
    }

    #[test]
    fn changed_file_folder_or_writer_disqualifies_the_receipt() {
        fixture(|live, folder| {
            let path = file(folder);
            let other = folder.join("elsewhere.mp4");
            fs::write(&other, b"other-take").unwrap();
            let old = live.revision();
            for attempt in 0..5 {
                let session = start(&path);
                let claimed = if attempt == 0 { &other } else { &path };
                let received = claim(&session, claimed, attempt != 1);
                if attempt == 1 {
                    // No writer-start notification: no witness and no claim.
                    assert!(received.is_none());
                    assert_eq!(live.revision(), old);
                    continue;
                }
                let job = received.unwrap();
                match attempt {
                    2 => fs::write(&path, b"longer after validation").unwrap(),
                    3 => {
                        fs::rename(&path, folder.join("previous")).unwrap();
                        fs::write(&path, b"substitute").unwrap();
                    }
                    4 => {
                        let moved = folder.with_file_name("moved");
                        fs::rename(folder, &moved).unwrap();
                        symlink(&moved, folder).unwrap();
                    }
                    _ => {}
                }
                assert_eq!(job.publish(), Status::Replaced);
                assert_eq!(live.revision(), old);
            }
        })
    }

    #[test]
    fn timeout_or_retirement_never_leaves_a_pending_insert() {
        fixture(|live, folder| {
            let path = file(folder);
            let old = live.revision();
            let session = start(&path);
            let mut job = claim(&session, &path, true).unwrap();
            job.deadline = Instant::now() + Duration::from_millis(30);
            live.read(|_, _| {
                assert_eq!(job.publish(), Status::Timeout);
                Ok(())
            })
            .unwrap();
            drop(session);
            let next = start(&path);
            let late = claim(&next, &path, true).unwrap();
            drop(next);
            assert_eq!(late.publish(), Status::Cancelled);
            assert_eq!(live.revision(), old);
        })
    }
}
