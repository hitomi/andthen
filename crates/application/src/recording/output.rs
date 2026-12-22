//! A recording freezes its destination when its setup UI opens. A change to
//! global preferences must never redirect a take that is already on screen.
use crate::workspace::Application;
use andthen_storage::live::Live;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    path: PathBuf,
    identity: (u64, u64),
}
impl Folder {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run off the UI thread. Never recreate a missing override (especially
    /// a removable volume) or write a probe into the chosen directory.
    pub fn inspect(path: PathBuf) -> io::Result<Self> {
        if !path.is_absolute() || path.to_str().is_none_or(|s| s.contains('\0')) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        #[cfg(target_os = "macos")]
        {
            let raw = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
            // SAFETY: a live NUL-terminated local filesystem path.
            if unsafe { libc::access(raw.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(windows)]
        let identity = {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            if meta.file_attributes() & 0x400 != 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // FILE_ADD_FILE and FILE_FLAG_BACKUP_SEMANTICS
            let handle = fs::OpenOptions::new()
                .access_mode(2)
                .custom_flags(0x02000000)
                .open(&path)?;
            file_id(&handle)?
        };
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        Ok(Self { path, identity })
    }
    pub fn identity(&self) -> (u64, u64) {
        self.identity
    }
}

/// Picking a trial destination must not keep a temporary store open or
/// authorize a new store that happens to reuse the same directory name.
#[derive(Clone, Debug)]
pub struct Trial {
    root: PathBuf,
    store: std::sync::Weak<Live>,
}

impl Trial {
    fn bind(store: &Arc<Live>) -> Self {
        Self {
            root: store.root().to_owned(),
            store: Arc::downgrade(store),
        }
    }
}

impl PartialEq for Trial {
    fn eq(&self, other: &Self) -> bool {
        self.store.ptr_eq(&other.store)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    User(Folder),
    Trial(Trial),
    Movies(PathBuf),
}
impl Location {
    pub fn path(&self) -> &Path {
        match self {
            Self::User(dir) => dir.path(),
            Self::Trial(trial) => &trial.root,
            Self::Movies(path) => path,
        }
    }
    pub fn check(&self) -> io::Result<Folder> {
        if let Self::Movies(path) = self {
            if !path.is_absolute() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            fs::create_dir_all(path)?;
        }
        let current = Folder::inspect(self.path().into())?;
        let confirmed = match self {
            Self::Trial(trial) => trial
                .store
                .upgrade()
                .is_some_and(|store| store.check().is_ok()),
            Self::User(expected) => *expected == current,
            Self::Movies(_) => true,
        };
        if !confirmed {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(current)
    }
}

#[derive(Default)]
pub struct Outputs(RefCell<Weak<Take>>);

pub struct Take {
    location: RefCell<Option<Location>>,
    error: RefCell<Option<&'static str>>,
    picking: std::cell::Cell<bool>,
}
impl Take {
    pub fn location(&self) -> Option<Location> {
        self.location.borrow().clone()
    }
    pub fn start_picker(&self) -> bool {
        !self.picking.replace(true)
    }
    pub fn picking(&self) -> bool {
        self.picking.get()
    }
    pub fn finish_picker(&self, choice: Option<Result<Folder, &'static str>>) {
        self.picking.set(false);
        match choice {
            Some(Ok(folder)) => self.choose(folder),
            Some(Err(message)) => {
                // The user selected a different destination. Never start a
                // private recording in the previous folder on validation failure.
                self.location.take();
                self.failed(message);
            }
            None => (),
        }
    }
    pub fn error(&self) -> Option<&'static str> {
        *self.error.borrow()
    }
    pub fn failed(&self, message: &'static str) {
        self.error.replace(Some(message));
    }
    pub fn choose(&self, folder: Folder) {
        self.error.replace(None);
        self.location.replace(Some(Location::User(folder)));
    }
}

impl Outputs {
    pub fn begin(&self, location: Option<Location>) -> Rc<Take> {
        let take = Rc::new(Take {
            location: RefCell::new(location),
            error: Default::default(),
            picking: Default::default(),
        });
        self.0.replace(Rc::downgrade(&take));
        take
    }
    pub fn current(&self) -> Option<Rc<Take>> {
        self.0.borrow().upgrade()
    }
}

impl Application {
    pub fn recording_location(&self, movies: Option<PathBuf>) -> Option<Location> {
        match self.preferences.get()?.recording_folder().ok()? {
            Some(folder) => Some(Location::User(folder)),
            None if self.trial.get() => Some(Location::Trial(Trial::bind(&self.store()?))),
            None => Some(Location::Movies(movies?.join("AndThen Content 5"))),
        }
    }
}

#[cfg(windows)]
pub(crate) fn file_id(handle: &fs::File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: handle stays open until this synchronous call fills info.
    if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & 0x400 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::Profile;
    use uuid::Uuid;
    #[test]
    fn take_does_not_follow_preferences_or_recover_into_another_folder() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let path = root.join("录制");
        fs::create_dir_all(&path).unwrap();
        let profile = Rc::new(Profile::open(&root));
        let app = Application::default();
        app.preferences.set(profile.clone()).ok().unwrap();
        let folder = Folder::inspect(path.clone()).unwrap();
        profile.save_recording_folder(Some(folder.clone())).unwrap();
        assert_eq!(
            Profile::open(&root).recording_folder().unwrap(),
            Some(folder.clone())
        );
        let take = app.outputs.begin(app.recording_location(None));
        profile.save_recording_folder(None).unwrap();
        let location = take.location().unwrap();
        assert_eq!(location.check().unwrap(), folder);
        fs::rename(&path, root.join("old")).unwrap();
        assert!(location.check().is_err());
        assert!(!path.exists());
        #[cfg(unix)]
        {
            fs::create_dir(&path).unwrap();
            assert!(location.check().is_err());
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(root.join("old"), &path).unwrap();
            assert!(location.check().is_err());
        }
        let default = app.recording_location(Some(root.clone())).unwrap();
        assert!(
            default
                .check()
                .unwrap()
                .path()
                .ends_with("AndThen Content 5")
        );
        let new = app.outputs.begin(Some(default));
        drop(take);
        assert!(Rc::ptr_eq(&new, &app.outputs.current().unwrap()));
        assert!(new.start_picker());
        new.finish_picker(None);
        assert!(new.location().is_some());
        assert!(new.start_picker());
        new.finish_picker(Some(Err("offline")));
        assert!(new.location().is_none());
        assert_eq!(new.error(), Some("offline"));
        new.choose(folder);
        assert!(new.location().is_some());
        assert!(new.error().is_none());
        drop(new);
        assert!(app.outputs.current().is_none());
        fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn trial_refuses_to_recreate_a_missing_folder_or_adopt_another_library() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let original = root.join("trial");
        let moved = root.join("offline");
        fs::create_dir(&root).unwrap();
        let store = Live::open(&original, false, 1 << 20).unwrap();
        let trial = Location::Trial(Trial::bind(&store));
        assert_eq!(trial.check().unwrap().path(), original);
        fs::rename(&original, &moved).unwrap();
        assert!(trial.check().is_err());
        assert!(!original.exists());
        // Simulate reuse of the old path with an unrelated catalog.
        fs::create_dir(&original).unwrap();
        fs::write(original.join("AndThen.sqlite"), b"other").unwrap();
        assert!(trial.check().is_err());
        fs::remove_dir_all(&original).unwrap();
        fs::rename(moved, &original).unwrap();
        assert!(trial.check().is_ok());
        drop(store);
        assert!(trial.check().is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn corrupt_profile_does_not_redirect_private_video() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        fs::write(root.join("settings.json"), b"broken").unwrap();
        let app = Application::default();
        app.preferences
            .set(Rc::new(Profile::open(&root)))
            .ok()
            .unwrap();
        assert!(app.recording_location(Some(root.clone())).is_none());
        assert!(!root.join("AndThen Content 5").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
