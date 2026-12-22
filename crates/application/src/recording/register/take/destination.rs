//! A lease for an asynchronous encoder that creates its own output file.
//! Only a writer-start event may discover and pin the original object. A
//! late callback can only access the one destination given to that encoder.
use super::{File, Object, Verified, Witness, Writer};
use crate::recording::{
    movie::{Event, Instruction},
    output::Folder,
};
use std::{
    fs, io,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Watch {
    writer: Writer,
    witness: Option<Witness>,
    sealed: Option<File>,
}

struct Sink {
    folder: Folder,
    path: PathBuf,
    watch: Mutex<Watch>,
}
#[derive(Clone)]
pub struct Destination(Arc<Sink>);

impl Destination {
    pub fn new(folder: Folder, path: PathBuf) -> Option<Self> {
        if path.parent()? != folder.path() || path.to_str()?.contains('\0') {
            return None;
        }
        Some(Self(Arc::new(Sink {
            folder,
            path,
            watch: Default::default(),
        })))
    }

    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Before attaching the native output, ensure the path is still vacant
    /// on the selected writable volume. Do not create or remove a probe.
    pub fn vacant(&self) -> bool {
        let sink = &self.0;
        matches!(fs::symlink_metadata(&sink.path), Err(e) if e.kind() == io::ErrorKind::NotFound)
            && Folder::inspect(sink.folder.path().to_owned()).as_ref().ok() == Some(&sink.folder)
    }

    pub fn status(&self) -> (bool, bool) {
        let watch = self.0.watch.lock().unwrap();
        (watch.writer.started, watch.writer.changed)
    }

    pub fn started(&self) {
        let Some(mut delay) = self.0.probe(Event::Started) else {
            return;
        };
        let weak = Arc::downgrade(&self.0);
        // Most files already exist at writer start. A delayed creation has
        // bounded retries, cancelled by either end of capture or retirement.
        let _ = std::thread::Builder::new().spawn(move || {
            loop {
                std::thread::sleep(delay);
                let Some(next) = weak.upgrade().and_then(|sink| sink.probe(Event::Retry)) else {
                    break;
                };
                delay = next;
            }
        });
    }

    pub fn ended(&self) {
        self.0
            .watch
            .lock()
            .unwrap()
            .writer
            .apply(Event::Ended, Object::default());
    }

    /// Run on a worker before each AV decode. In particular, a missing
    /// header does not authorize adoption of a new object at the same path.
    pub fn seal(&self) -> bool {
        let current = File::read(&self.0.path);
        let mut watch = self.0.watch.lock().unwrap();
        watch.sealed = None;
        if !self.0.confirm(&mut watch, current) {
            return false;
        }
        watch.sealed = current.filter(|f| f.length > 0);
        watch.sealed.is_some()
    }

    /// Reopen the path after decoding. A final append requires a fresh
    /// decoder. Replacing the writer, directory or link is terminal.
    pub fn decoded(&self, cover: Vec<u8>) -> Option<Verified> {
        let current = File::read(&self.0.path);
        let mut watch = self.0.watch.lock().unwrap();
        let sealed = watch.sealed.take()?;
        if !self.0.confirm(&mut watch, current)
            || current != Some(sealed)
            || !watch.writer.accepts(sealed.file)
        {
            return None;
        }
        Some(Verified(watch.witness.take()?, sealed, cover))
    }
}

impl Sink {
    fn confirm(&self, watch: &mut Watch, current: Option<File>) -> bool {
        let Some(file) = current.filter(|f| {
            watch
                .witness
                .as_ref()
                .is_some_and(|w| w.original.folder == f.folder)
        }) else {
            watch.writer.apply(Event::Reject, Object::default());
            return false;
        };
        matches!(
            watch.writer.apply(Event::Validate, file.file).instruction,
            Instruction::Accept
        )
    }

    fn probe(&self, event: Event) -> Option<Duration> {
        let step = self
            .watch
            .lock()
            .unwrap()
            .writer
            .apply(event, Object::default());
        if !matches!(step.instruction, Instruction::Probe) {
            return None;
        }
        // Do not hold the mutex during filesystem I/O. A concurrent end
        // must defeat an observation that had not yet acquired a witness.
        let (event, witness) = match fs::symlink_metadata(&self.path) {
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && Folder::inspect(self.folder.path().to_owned()).as_ref().ok()
                        == Some(&self.folder) =>
            {
                (Event::Missing, None)
            }
            Ok(meta) if meta.is_file() => match Witness::open(self.path.clone(), &self.folder) {
                Some(w) => (Event::Discovered, Some(w)),
                None => (Event::Invalid, None),
            },
            _ => (Event::Invalid, None),
        };
        let object = witness
            .as_ref()
            .map(|w| w.original.file)
            .unwrap_or_default();
        let mut watch = self.watch.lock().unwrap();
        let step = watch.writer.apply(event, object);
        if watch.writer.bound && watch.witness.is_none() {
            watch.witness = witness;
        }
        matches!(step.instruction, Instruction::Wait)
            .then(|| Duration::from_millis(step.delay_ms.into()))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    fn movie(test: impl FnOnce(Destination, PathBuf)) {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let dir = root.join("临时保存");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.mp4");
        let folder = Folder::inspect(dir).unwrap();
        assert!(Destination::new(folder.clone(), root.join("wrong.mp4")).is_none());
        let output = Destination::new(folder, path.clone()).unwrap();
        assert!(output.vacant());
        test(output, path);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_while_starting_can_bind_but_ended_cannot_adopt_late_files() {
        movie(|output, path| {
            assert!(output.0.probe(Event::Started).is_some());
            fs::write(&path, b"recording").unwrap();
            output.ended();
            assert!(output.0.probe(Event::Retry).is_none());
            assert!(!output.seal());
            assert_eq!(fs::read(&path).unwrap(), b"recording");
        });
        movie(|output, path| {
            assert!(output.0.probe(Event::Started).is_some());
            fs::write(&path, b"recording").unwrap();
            assert!(output.0.probe(Event::Retry).is_none());
            output.ended();
            assert!(output.seal());
            assert!(output.decoded(vec![]).is_some());
        });
    }

    #[test]
    fn review_retries_a_final_append_but_cannot_claim_twice() {
        movie(|output, path| {
            let handle = Box::new(output.clone());
            fs::write(&path, b"first").unwrap();
            assert!(!output.vacant());
            handle.started();
            handle.ended();
            drop(handle);
            assert_eq!(output.status(), (true, false));
            assert!(output.seal());
            fs::write(&path, b"header and trailer").unwrap();
            assert!(output.decoded(vec![1]).is_none());
            assert!(output.seal());
            let Verified(_, _, cover) = output.decoded(vec![2]).unwrap();
            assert_eq!(cover, vec![2]);
            assert!(output.decoded(vec![3]).is_none());
        });
    }

    #[test]
    fn rebinding_a_directory_or_restoring_a_replaced_movie_never_reauthorizes_it() {
        movie(|output, path| {
            fs::write(&path, b"real").unwrap();
            output.started();
            output.ended();
            assert!(output.seal());
            let moved = path.with_extension("moved");
            fs::rename(&path, &moved).unwrap();
            symlink(&moved, &path).unwrap();
            assert!(output.decoded(vec![]).is_none());
            fs::remove_file(&path).unwrap();
            fs::rename(&moved, &path).unwrap();
            assert!(!output.seal());
            assert_eq!(output.status(), (true, true));
            assert_eq!(fs::read(path).unwrap(), b"real");
        });
        movie(|output, path| {
            let old = path.parent().unwrap();
            let moved = old.with_extension("offline");
            fs::rename(old, &moved).unwrap();
            assert!(!output.vacant());
            assert!(!old.exists());
            fs::create_dir(old).unwrap();
            assert!(!output.vacant());
            fs::write(&path, b"unrelated").unwrap();
            output.started();
            output.ended();
            assert!(!output.seal());
            assert_eq!(fs::read(path).unwrap(), b"unrelated");
        });
    }
}
