//! Foreground callers retain the immutable row identity. Background checks
//! never write. Only a still-current ticket can commit a new movie and cover.
use super::{Arc, Lease, MovieStamp};
use crate::{
    content::{ContentRef, Origin},
    workspace::{
        DesktopWorkspace, jobs,
        tasks::{Error, Subscription},
    },
};
use crate::{
    pins::registry::managed::Movie,
    recording::media::{Evidence, Input, Operation, Phase, Review, Step, catalog},
};
use andthen_core::{
    Point,
    content::{Availability, FileRef, FileRevision},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, PartialEq)]
struct Identity {
    device: u64,
    inode: u64,
    length: i64,
    changed: (i64, i64),
    modified: (i64, i64),
}
impl Identity {
    fn matches(&self, file: &FileRef) -> bool {
        (self.device, self.inode) == file.identity
            && file.revision
                == Some(FileRevision {
                    length: self.length,
                    modified: self.modified,
                })
    }
    fn stamp(&self) -> MovieStamp {
        MovieStamp {
            object: crate::recording::movie::Object::new(self.device, self.inode),
            length: self.length,
            modified: self.modified,
        }
    }
}
#[cfg(test)]
pub(in crate::recording) fn fixture_stamp(path: &str) -> Option<MovieStamp> {
    identity(path).map(|i| i.stamp())
}
pub(crate) fn file_ref(
    path: &str,
    movie_stamp: Option<&[u8]>,
) -> Option<andthen_core::content::FileRef> {
    if !Path::new(path).is_absolute() || path.contains('\0') {
        return None;
    }
    let expected: MovieStamp = serde_json::from_slice(movie_stamp?).ok()?;
    Some(reference(path, expected))
}

fn reference(path: &str, expected: MovieStamp) -> FileRef {
    let observed = identity(path);
    let availability = match &observed {
        Some(actual) if actual.stamp() == expected => Availability::Ready,
        Some(_) => Availability::Replaced,
        None if !directory(path) => Availability::Offline,
        None if matches!(Path::new(path).try_exists(), Ok(false)) => Availability::Missing,
        None => Availability::Unreadable,
    };
    FileRef {
        path: path.into(),
        identity: expected.object.identity(),
        revision: Some(FileRevision {
            length: expected.length,
            modified: expected.modified,
        }),
        availability,
    }
}

fn identity(path: &str) -> Option<Identity> {
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(Identity {
            device: m.dev(),
            inode: m.ino(),
            length: m.len().try_into().ok()?,
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let file = std::fs::File::open(path).ok()?;
        let (device, inode) = crate::recording::output::file_id(&file).ok()?;
        let m = file.metadata().ok()?;
        let changed = m.last_write_time();
        Some(Identity {
            device,
            inode,
            length: m.len().try_into().ok()?,
            changed: (changed as i64, 0),
            modified: (
                (changed / 10_000_000) as i64 - 11644473600,
                ((changed % 10_000_000) * 100) as i64,
            ),
        })
    }
}

pub(in crate::recording) fn directory(file: &str) -> bool {
    let Some(path) = Path::new(file).parent().filter(|p| p.is_dir()) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: the path is a live C string for this synchronous access check.
        unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::X_OK) == 0 }
    }
    #[cfg(not(target_os = "macos"))]
    std::fs::read_dir(path).is_ok()
}
pub fn timeout(en: bool) -> &'static str {
    if en {
        "Video review timed out. Check the disk and retry."
    } else {
        "视频检查超时。请检查磁盘连接后重试。"
    }
}
fn issue(p: Phase, en: bool) -> &'static str {
    let (zh, english) = match p {
        Phase::Offline => (
            "视频所在目录已断开或无法访问。请接回磁盘后重试。",
            "Video folder unavailable. Reconnect the drive and try again.",
        ),
        Phase::Changed => (
            "视频文件已被替换或修改，请重新核对。",
            "The video has changed. Check the original file.",
        ),
        Phase::Missing => (
            "找不到视频原件。请重新关联移动后的视频文件。",
            "Original missing. Relink the moved video.",
        ),
        Phase::Deleted | Phase::Conflict | Phase::Exhausted => (
            "视频记录已更新，请重新选择视频。",
            "The video record changed. Select the video again.",
        ),
        _ => (
            "视频暂时无法读取或没有可播放的画面，请检查文件后重试。",
            "Could not read a playable video. Check the file and try again.",
        ),
    };
    if en { english } else { zh }
}

#[derive(Clone, Copy, Default)]
pub struct Head {
    pub seconds: f64,
    pub looping: bool,
    pub muted: bool,
}
/// Decode a full-size frame at the requested time on a worker. The second
/// return value is the actual sample time reported by the device.
pub type FrameReader = fn(&str, f64, Duration) -> Option<(Decode, f64)>;

pub struct Decode {
    pub width: f64,
    pub height: f64,
    pub cover: Vec<u8>,
}
#[derive(Clone)]
pub struct File {
    target: Option<Arc<Lease>>,
    path: String,
    stamp: Identity,
    size: Point,
}
impl File {
    pub fn path(&self) -> &str {
        &self.path
    }
    /// Recover the precise version or clipboard event behind this decoder.
    /// External picks stay temporary and never acquire a catalog identity.
    pub async fn pin(
        self,
        head: Head,
        pause: Option<std::rc::Rc<dyn Fn()>>,
    ) -> std::result::Result<Subscription, Error> {
        let app = DesktopWorkspace::application().ok_or(Error::Retired)?;
        let reader = app.tasks.reader()?;
        let checked = self.clone();
        let selection = jobs::runtime()
            .ok_or(Error::Retired)?
            .spawn_blocking(move || {
                if let Some(lease) = &checked.target {
                    if !lease.belongs(&reader.live) {
                        return Err(Error::Stale);
                    }
                    let version = lease
                        .source
                        .version
                        .try_into()
                        .map_err(|_| Error::Invalid)?;
                    let reference = ContentRef::new(lease.id(), version)?;
                    if lease.recording() {
                        reader.select(reference, None, None)
                    } else {
                        reader.history(reference, lease.event)
                    }
                } else {
                    reader.temporary_video(
                        reference(&checked.path, checked.stamp.stamp()),
                        Origin::Import,
                    )
                }
            })
            .await
            .map_err(|_| Error::Retired)??;
        let source = self.source_id();
        app.tasks
            .pin_reviewed(selection, self, head, source, None, pause)
    }

    pub(crate) fn source_id(&self) -> Option<uuid::Uuid> {
        self.target.as_ref().map(|l| l.id())
    }

    pub(crate) fn on_page(&self) -> bool {
        self.target.as_ref().is_none_or(|t| t.on_page())
    }

    /// Recheck the same decoded file after the delivery ticket is prepared.
    pub(crate) fn matches(&self, file: &FileRef) -> bool {
        file.path == Path::new(&self.path)
            && self.stamp.matches(file)
            && identity(&self.path).as_ref() == Some(&self.stamp)
            && self
                .target
                .as_ref()
                .is_none_or(|_| self.verify(true).inspect(|_, _, _| None).is_ok())
    }

    pub(crate) fn movie(&self, head: Head) -> Movie {
        Movie {
            path: self.path.clone(),
            stamp: self.stamp.stamp(),
            seconds: head.seconds,
            muted: head.muted,
            looping: head.looping,
        }
    }
    pub(crate) fn size(&self) -> Point {
        self.size
    }
    pub fn verify(&self, en: bool) -> Job {
        Job {
            stamp: Some(self.stamp.clone()),
            size: self.size,
            ..Job::new(
                self.target.clone(),
                self.path.clone(),
                Operation::Deliver,
                en,
            )
        }
    }
}

impl Movie {
    pub(crate) fn reference(&self) -> FileRef {
        reference(&self.path, self.stamp)
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn head(&self) -> Head {
        Head {
            seconds: self.seconds,
            muted: self.muted,
            looping: self.looping,
        }
    }
    pub fn restore(&self, en: bool) -> Job {
        Job {
            pinned: Some(self.stamp),
            ..Job::external(self.path.clone(), en)
        }
    }
}

pub struct Job {
    target: Option<Arc<Lease>>,
    path: String,
    stamp: Option<Identity>,
    pinned: Option<MovieStamp>,
    size: Point,
    review: Review,
    deadline: Instant,
    en: bool,
}
impl Job {
    fn new(target: Option<Arc<Lease>>, path: String, operation: Operation, en: bool) -> Self {
        Self {
            target,
            path,
            stamp: None,
            pinned: None,
            size: Point::default(),
            review: Review::new(operation),
            deadline: Instant::now() + Duration::from_secs(8),
            en,
        }
    }
    pub fn external(path: String, en: bool) -> Self {
        Self::new(None, path, Operation::Preview, en)
    }
    /// Worker-only. The original object must still match before invoking
    /// the device. The review then compares the complete stamp around decode.
    pub fn selected(file: &FileRef, en: bool) -> std::result::Result<Self, Error> {
        if file.availability != Availability::Ready {
            return Err(Error::UnreadableFile);
        }
        let path = file.path.to_str().ok_or(Error::Invalid)?;
        let _guard = andthen_storage::content::open_reviewed(file).map_err(|_| Error::Stale)?;
        let observed = identity(path).ok_or(Error::UnreadableFile)?;
        if !observed.matches(file) {
            return Err(Error::Stale);
        }
        Ok(Self {
            pinned: Some(observed.stamp()),
            ..Self::external(path.to_owned(), en)
        })
    }
    pub fn preview(target: Arc<Lease>, en: bool) -> Self {
        let path = target.source.path.clone();
        Self::new(Some(target), path, Operation::CatalogPreview, en)
    }
    pub fn reveal(target: Arc<Lease>, en: bool) -> Self {
        let path = target.source.path.clone();
        Self::new(Some(target), path, Operation::Reveal, en)
    }
    pub fn relink(target: Arc<Lease>, path: String, en: bool) -> Self {
        Self::new(Some(target), path, Operation::Relink, en)
    }
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
    fn phase(&self) -> Phase {
        Phase::try_from(self.review.phase).unwrap_or(Phase::Invalid)
    }
    fn advance(&mut self, decode: Option<&Decode>) -> Result<Phase> {
        if self.remaining().is_zero() {
            return Err(timeout(self.en));
        }
        let store = self.target.as_ref().and_then(|t| t.owner.upgrade());
        let path = &self.path;
        let facts = catalog::Facts {
            registration_id: None,
            stamp: self.stamp.as_ref().map(Identity::stamp),
            store: store.as_ref(),
            target: self.target.as_deref(),
            path,
            artwork: decode.map_or(&[], |d| d.cover.as_slice()),
        };
        let input = Input {
            local: Path::new(path).is_absolute(),
            valid_path: !path.as_bytes().contains(&0),
            recording: false,
            decoded: decode.is_some(),
            cover: !facts.artwork.is_empty(),
        };
        let mut timed_out = false;
        let result = catalog::run(&mut self.review, input, facts, |step| {
            let present = match step {
                Step::Observe => {
                    self.stamp = identity(path);
                    self.stamp.is_some()
                }
                Step::Exists => Path::new(path).exists(),
                Step::Directory => directory(path),
                Step::Path => self.target.as_ref().is_some_and(|t| &t.source.path == path),
                Step::Verify => self.stamp.is_some() && identity(path) == self.stamp,
                Step::ConfirmFile => {
                    // Never wait indefinitely on a disconnected volume under
                    // the store lock. This isolated stat cannot commit anything.
                    let period = self
                        .deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(500));
                    let file = path.clone();
                    let (tx, rx) = std::sync::mpsc::sync_channel(1);
                    let _ = std::thread::Builder::new().spawn(move || {
                        let _ = tx.send(identity(&file));
                    });
                    match rx.recv_timeout(period) {
                        Ok(stat) if Instant::now() < self.deadline => {
                            stat.is_some() && stat == self.stamp
                        }
                        _ => {
                            timed_out = true;
                            false
                        }
                    }
                }
                _ => return Evidence::Failed,
            };
            if present {
                Evidence::Present
            } else {
                Evidence::Absent
            }
        });
        if timed_out {
            return Err(timeout(self.en));
        }
        if result == Err(catalog::BUSY) {
            return Ok(Phase::Commit);
        }
        result.map_err(|_| issue(Phase::Invalid, self.en))?;
        match self.phase() {
            p @ (Phase::Ready | Phase::Commit | Phase::Decode) => Ok(p),
            e => Err(issue(e, self.en)),
        }
    }
    /// Worker-only. A late completion can no longer change a row or open a
    /// player after its owner discards the ticket.
    pub fn inspect(
        mut self,
        decode: impl FnOnce(&str, Duration, bool) -> Option<Decode>,
    ) -> Result<Ticket> {
        let mut decoded = None;
        let phase = self.advance(None)?;
        if let Some(target) = self.target.as_ref().filter(|t| !t.recording()) {
            // Recopies can retain both the entry and path while changing the
            // underlying file. Authorize only the selected event's sole member.
            let event = target
                .event
                .ok_or_else(|| issue(Phase::Conflict, self.en))?;
            let store = target
                .owner
                .upgrade()
                .ok_or_else(|| issue(Phase::Deleted, self.en))?;
            let selected = store
                .read(|db, _| {
                    if db.clipboard_owner(&event.to_string().to_ascii_uppercase())?
                        != Some(target.id().into_bytes())
                    {
                        return Err(andthen_storage::VOLUME_STALE);
                    }
                    let members = db.history_event(event)?;
                    let [member] = members.as_slice() else {
                        return Err(andthen_storage::VOLUME_STALE);
                    };
                    db.file_refs(*member, Some(event), Some(0))
                })
                .map_err(|_| issue(Phase::Conflict, self.en))?;
            let [file] = selected.as_slice() else {
                return Err(issue(Phase::Invalid, self.en));
            };
            if file.path != Path::new(&self.path)
                || self.stamp.as_ref().is_none_or(|stamp| !stamp.matches(file))
            {
                return Err(issue(Phase::Changed, self.en));
            }
        }
        // A catalogue preview or reveal must match the file admitted at
        // registration. Only an explicit relink may authorize another file.
        if self.review.operation != Operation::Relink as u8
            && let Some(target) = &self.target
            && target.recording()
            && (target.source.stamp.is_none()
                || self.stamp.as_ref().map(Identity::stamp) != target.source.stamp)
        {
            return Err(if self.en {
                "The original video could not be confirmed. Relink it to continue."
            } else {
                "无法确认视频原件，请重新关联文件。"
            });
        }
        if phase == Phase::Decode {
            // Pin identity is durable. Reject a replaced movie before sending
            // the path to any decoder. The ordinary lease still rechecks it
            // once the asynchronous decode has completed.
            if let Some(expected) = self.pinned
                && self.stamp.as_ref().map(Identity::stamp) != Some(expected)
            {
                return Err(issue(Phase::Changed, self.en));
            }
            let cover = self.review.operation == Operation::Relink as u8;
            decoded = decode(&self.path, self.remaining(), cover);
            if let Some(movie) = decoded.as_ref() {
                self.size = Point::new(movie.width, movie.height);
            }
            self.advance(decoded.as_ref())?;
        }
        if self.remaining().is_zero() {
            return Err(timeout(self.en));
        }
        Ok(Ticket { job: self, decoded })
    }
}
/// Both pin admission and extraction reject a thumbnail in place of a
/// native frame, and never use an unverified path as a source of pixels.
pub(crate) fn frame(
    file: &FileRef,
    seconds: f64,
    read: impl FnOnce(&str, f64, Duration) -> Option<(Decode, f64)>,
) -> std::result::Result<(File, Arc<[u8]>, f64), Error> {
    if !seconds.is_finite() || seconds < 0. {
        return Err(Error::Invalid);
    }
    let mut timestamp = None;
    let mut ticket = Job::selected(file, true)?
        .inspect(|path, remaining, _| {
            let (decoded, actual) = read(path, seconds, remaining)?;
            timestamp = Some(actual);
            Some(decoded)
        })
        .map_err(|_| Error::UnreadableFile)?;
    let actual = timestamp
        .filter(|v| v.is_finite() && *v >= 0.)
        .ok_or(Error::Invalid)?;
    let decoded = ticket.decoded.take().ok_or(Error::UnreadableFile)?;
    let image = crate::local::decode(&decoded.cover).map_err(|_| Error::UnreadableFile)?;
    if f64::from(image.width()) != decoded.width || f64::from(image.height()) != decoded.height {
        return Err(Error::Invalid);
    }
    let verified = ticket.file().map_err(|_| Error::Stale)?;
    Ok((verified, decoded.cover.into(), actual))
}

pub fn extract_frame(
    file: &FileRef,
    seconds: f64,
    read: FrameReader,
) -> std::result::Result<(Arc<[u8]>, f64), Error> {
    let (_, pixels, actual) = frame(file, seconds, read)?;
    Ok((pixels, actual))
}

pub struct Ticket {
    job: Job,
    decoded: Option<Decode>,
}
impl Ticket {
    pub fn file(self) -> Result<File> {
        let job = self.job;
        if job.phase() != Phase::Ready || job.remaining().is_zero() {
            return Err(timeout(job.en));
        }
        let stamp = job.stamp.ok_or_else(|| issue(Phase::Invalid, job.en))?;
        Ok(File {
            target: job.target,
            path: job.path,
            stamp,
            size: job.size,
        })
    }
    /// Admit a single attempt on the foreground. After admission, the write
    /// belongs to the original library, even if the player is dismissed.
    /// A busy writer returns the ticket for fresh UI authorization on retry.
    pub async fn commit(mut self) -> Result<Option<Self>> {
        if self.job.phase() != Phase::Commit
            || !self.job.target.as_ref().is_some_and(|t| t.current())
        {
            return Err(issue(Phase::Conflict, self.job.en));
        }
        let unavailable = issue(Phase::Failed, self.job.en);
        let library = crate::workspace::DesktopWorkspace::library().ok_or(unavailable)?;
        let activity = library.begin_transfer();
        let guard = activity.clone();
        let result = crate::workspace::jobs::runtime()
            .ok_or(unavailable)?
            .spawn_blocking(move || {
                let _guard = guard;
                let phase = self.job.advance(self.decoded.as_ref())?;
                Ok((phase != Phase::Ready).then_some(self))
            })
            .await
            .map_err(|_| unavailable)?;
        drop(activity);
        if matches!(&result, Ok(None))
            && crate::workspace::DesktopWorkspace::library()
                .is_some_and(|active| std::rc::Rc::ptr_eq(&active, &library))
        {
            library.notify_commit();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_extraction_rejects_in_place_changes_and_returns_the_decoded_time() {
        let path = std::env::temp_dir().join(format!("frame-{}.mov", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"synthetic").unwrap();
        let file = andthen_storage::content::freeze_file(path.clone());
        let read: FrameReader = |_, time, remaining| {
            assert_eq!(time, 1.25);
            assert!(!remaining.is_zero());
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(8, 6)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            Some((
                Decode {
                    width: 8.,
                    height: 6.,
                    cover: png.into_inner(),
                },
                1.24,
            ))
        };
        let (pixels, actual) = extract_frame(&file, 1.25, read).unwrap();
        assert_eq!(actual, 1.24);
        assert_eq!(crate::local::decode(&pixels).unwrap().width(), 8);
        assert!(extract_frame(&file, f64::NAN, read).is_err());
        let checked = Job::selected(&file, true).unwrap();
        std::fs::write(&path, b"modified in place").unwrap();
        assert_eq!(
            andthen_storage::content::freeze_file(path.clone()).identity,
            file.identity
        );
        assert!(
            checked
                .inspect(|_, _, _| panic!("changed movie was decoded"))
                .is_err()
        );
        assert!(matches!(
            extract_frame(&file, 1.25, read),
            Err(Error::Stale)
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn hydration_keeps_the_frozen_movie_identity_and_refuses_links() {
        use andthen_core::content::Availability;
        let root = std::env::temp_dir().join(format!("AndThen-stamp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let original = root.join("movie.mp4");
        let path = original.to_str().unwrap();
        std::fs::write(path, b"first").unwrap();
        let stamp = serde_json::to_vec(&identity(path).unwrap().stamp()).unwrap();
        let read = || file_ref(path, Some(&stamp)).unwrap();
        let first = read();
        assert_eq!(first.availability, Availability::Ready);
        let old = root.join("first.mp4");
        std::fs::rename(path, &old).unwrap();
        std::fs::write(path, b"second").unwrap();
        assert_eq!(read().availability, Availability::Replaced);
        assert_eq!(read().identity, first.identity);
        #[cfg(unix)]
        {
            std::fs::remove_file(path).unwrap();
            std::os::unix::fs::symlink(old, path).unwrap();
            assert_ne!(read().availability, Availability::Ready);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_catalog_record_will_not_decode_a_same_name_replacement_until_relinked() {
        use super::super::Source;
        use andthen_storage::live::Live;
        let root = std::env::temp_dir().join(format!("AndThen-media-{}", uuid::Uuid::new_v4()));
        let live = Live::open(&root, false, 1 << 20).unwrap();
        let location = root.join("recording.mp4");
        let path = location.to_str().unwrap();
        std::fs::write(&location, b"original").unwrap();
        let stamp = identity(path).unwrap().stamp();
        let id = crate::library::new_record_id();
        live.write(|db| {
            crate::recording::register::register_take(db, &id, path, Some(b"poster"), Some(stamp))
        })
        .unwrap();
        let row = || {
            let mut source = None;
            live.read(|db, _| {
                db.browse(std::slice::from_ref(&id), false, |_, row| {
                    let document: serde_json::Value = serde_json::from_slice(row.body).unwrap();
                    let (path, stamp) = Source::resolve("recording", row.body).unwrap();
                    source = Some(Source {
                        id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
                        created: document["created"].as_f64().unwrap(),
                        version: document["version"].as_i64().unwrap(),
                        recording: true,
                        path,
                        stamp,
                    });
                    Ok(())
                })
            })
            .unwrap();
            Arc::new(Lease {
                event: None,
                owner: Arc::downgrade(&live),
                origin: std::sync::Weak::new(),
                source: source.unwrap(),
            })
        };
        let frame = |_: &str, _: Duration, _: bool| {
            Some(Decode {
                width: 640.,
                height: 480.,
                cover: b"new".to_vec(),
            })
        };
        assert!(Job::preview(row(), true).inspect(frame).is_ok());
        std::fs::rename(&location, root.join("old.mp4")).unwrap();
        std::fs::write(&location, b"replaced").unwrap();
        assert!(
            matches!(Job::preview(row(),true).inspect(|_,_,_| panic!("stale file sent to decoder")), Err(e) if e.contains("Relink"))
        );
        assert!(Job::reveal(row(), true).inspect(frame).is_err());
        let mut approved = Job::relink(row(), path.to_owned(), true)
            .inspect(frame)
            .unwrap();
        assert!(matches!(
            approved.job.advance(approved.decoded.as_ref()),
            Ok(Phase::Ready)
        ));
        assert!(Job::preview(row(), true).inspect(frame).is_ok());
        drop(live);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restored_pin_rejects_replacement_before_and_during_decode() {
        let file = std::env::temp_dir().join(format!("pin-{}.mp4", uuid::Uuid::new_v4()));
        std::fs::write(&file, b"fixture").unwrap();
        let path = file.to_str().unwrap().to_owned();
        let id = identity(&path).unwrap();
        let movie = Movie {
            path,
            stamp: id.stamp(),
            seconds: 2.,
            muted: true,
            looping: true,
        };
        let frame = || {
            Some(Decode {
                width: 640.,
                height: 480.,
                cover: vec![],
            })
        };
        let mut bytes = Vec::new();
        plist::to_writer_binary(&mut bytes, &movie).unwrap();
        let mut movie: Movie = plist::from_bytes(&bytes).unwrap();
        assert_eq!(movie.stamp, id.stamp());
        let ticket = movie.restore(true).inspect(|_, _, _| frame()).unwrap();
        assert_eq!(ticket.file().unwrap().path(), movie.path());
        let mut other_disk = id.clone();
        other_disk.device ^= 1;
        movie.stamp = other_disk.stamp();
        assert!(
            movie
                .restore(true)
                .inspect(|_, _, _| panic!("must not decode a file on another volume"))
                .is_err()
        );
        movie.stamp = id.stamp();
        movie.stamp.modified.1 += 1;
        assert!(
            movie
                .restore(true)
                .inspect(|_, _, _| panic!("must not decode a replacement"))
                .is_err()
        );
        movie.stamp = id.stamp();
        assert!(
            movie
                .restore(true)
                .inspect(|_, _, _| {
                    std::fs::write(&file, b"changed while decoding").unwrap();
                    frame()
                })
                .is_err()
        );
        std::fs::remove_file(file).unwrap();
    }
}
