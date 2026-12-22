//! Persist only a verified library selection. Missing external media must
//! never create an empty replacement database at a previously chosen path.
use super::*;
use std::{fs, io::Write};

const CHOICE: &str = "SelectedLibrary";

pub(crate) fn prepare(profile: &Path) -> std::io::Result<()> {
    if !profile.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(profile)?;
    if !profile.symlink_metadata()?.is_dir() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

pub(crate) fn choice(profile: &Path) -> Result<Option<PathBuf>> {
    let path = profile.join(CHOICE);
    let file = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Ok(m) if m.is_file() && m.len() <= 131072 => {
            fs::read_to_string(path).map_err(|_| Error::Unavailable)?
        }
        _ => return Err(Error::Unavailable),
    };
    let root = Path::new(&file);
    if !root.is_absolute() {
        return Err(Error::Invalid);
    }
    Ok(Some(root.to_owned()))
}

#[cfg(test)]
fn load(profile: &Path) -> Result<Library> {
    match choice(profile)? {
        Some(path) => Library::open_at(&path, true),
        None => Library::open(&profile.join("Library")),
    }
}

struct Selection {
    next: PathBuf,
    profile: PathBuf,
    expected: Option<PathBuf>,
}
impl Drop for Selection {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.next);
    }
}
impl Selection {
    fn publish(self, live: &Live) -> Result<()> {
        live.check()?;
        if choice(&self.profile)? != self.expected {
            return Err(Error::Unavailable);
        }
        fs::rename(&self.next, self.profile.join(CHOICE)).map_err(|_| Error::Unavailable)
    }
}

pub(crate) fn select(profile: &Path, live: &Live) -> Result<()> {
    if choice(profile)?.as_deref() == Some(live.root()) {
        return live.check().map_err(Into::into);
    }
    stage(profile, live)?.publish(live)
}

fn stage(profile: &Path, live: &Live) -> Result<Selection> {
    prepare(profile).map_err(|_| Error::Unavailable)?;
    let expected = choice(profile)?;
    let path = live
        .root()
        .to_str()
        .filter(|_| live.root().is_absolute())
        .ok_or(Error::Invalid)?;
    if path.len() > 131072 {
        return Err(Error::Invalid);
    }
    let next = profile.join(format!(".library-{}", new_record_id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&next).map_err(|_| Error::Unavailable)?;
    let staged = Selection {
        next,
        profile: profile.to_owned(),
        expected,
    };
    let written = file
        .write_all(path.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    written.map_err(|_| Error::Unavailable)?;
    Ok(staged)
}

/// The workspace owns the only catalog worker, bound to the same Live
/// writer as its manager. No platform-specific database handles are needed.
#[derive(Default)]
pub struct Session {
    desktop: Option<crate::workspace::DesktopWorkspace>,
    english: bool,
    worker: Option<Client>,
    folder: PathBuf,
    application: std::rc::Rc<crate::workspace::Application>,
}

impl Session {
    pub fn attach(
        catalog: crate::startup::Catalog,
        profile: crate::preferences::Profile,
    ) -> Result<Self> {
        let crate::startup::Catalog {
            library,
            settings,
            trial,
        } = catalog;
        let application = crate::workspace::Application::new(library.store());
        application.trial.set(trial);
        application.recovery_pending.set(library.recovery_pending());
        application
            .preferences
            .get_or_init(|| std::rc::Rc::new(profile));
        Ok(Self {
            desktop: None,
            english: false,
            worker: Some(Client::spawn(move || Ok(library))?),
            folder: settings,
            application: std::rc::Rc::new(application),
        })
    }

    pub fn bind_desktop(
        &mut self,
        english: bool,
        service: fn(andthen_core::input::shortcuts::workspace::lifecycle::Service, bool) -> bool,
        exit: fn(i32) -> bool,
    ) -> bool {
        if self.desktop.is_some() {
            return false;
        }
        self.english = english;
        self.desktop = crate::workspace::DesktopWorkspace::adopt(
            self.application.clone(),
            self.folder.clone(),
            english,
            service,
            exit,
        );
        self.desktop.is_some()
    }

    pub(super) fn english(&self) -> bool {
        self.english
    }
    pub fn application(&self) -> &crate::workspace::Application {
        &self.application
    }
    pub fn management(&self) -> &crate::management::Manager {
        &self.application.management
    }

    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Library) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.worker
            .as_ref()
            .ok_or(Error::Unavailable)?
            .run(work)
            .await
    }

    /// Only a receipt from the current restoration can replace this session.
    /// Keep the old catalog active if worker recovery or path publication fails.
    pub async fn switch(&mut self, path: &str, ready: impl Fn() -> bool) -> Result<()> {
        // A trial must not change the durable active-library selection.
        if self.application.trial.get() {
            return Err(Error::Unavailable);
        }
        let live = self
            .application
            .management
            .restored_store(path)
            .ok_or(Error::Unavailable)?;
        let folder = self.folder.clone();
        let worker = Client::spawn(move || Library::from_store(live))?;
        let (live, pending, choice) = worker
            .run(move |library| {
                Ok((
                    library.store(),
                    library.recovery_pending(),
                    stage(&folder, &library.live)?,
                ))
            })
            .await?;
        let next = crate::workspace::Application::new(live.clone());
        next.recovery_pending.set(pending);
        if let Some(profile) = self.application.preferences.get() {
            next.preferences.get_or_init(|| profile.clone());
        }
        let next = std::rc::Rc::new(next);
        let valid = || {
            ready()
                && !self.application.management.busy()
                && self
                    .application
                    .management
                    .restored_store(path)
                    .is_some_and(|store| Arc::ptr_eq(&store, &live))
        };
        if !valid() {
            return Err(Error::Unavailable);
        }
        self.desktop
            .as_mut()
            .ok_or(Error::Unavailable)?
            .replace(next.clone(), self.english, || {
                valid() && choice.publish(&live).is_ok()
            })
            .ok_or(Error::Unavailable)?;
        self.application = next;
        self.worker = Some(worker);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::tests::Root;
    #[test]
    fn switched_profile_uses_the_same_live_writer_and_never_recreates_a_missing_library() {
        let profile = Root::new();
        let other = Root::new();
        let original = load(&profile.0).unwrap();
        let db = Library::open(&other.0).unwrap();
        let writer = db.store();
        writer.capacity(8 << 30).unwrap();
        assert_eq!(db.store().target(), 8 << 30);
        select(&profile.0, &writer).unwrap();
        drop(db);
        drop(writer);
        assert_eq!(load(&profile.0).unwrap().store().root(), other.0);
        fs::remove_dir_all(&other.0).unwrap();
        assert!(load(&profile.0).is_err() && !other.0.exists());
        assert!(original.store().check().is_ok());
    }

    #[test]
    fn staged_choice_cannot_overwrite_a_new_selection_or_publish_after_cancellation() {
        let root = Root::new();
        let a = Root::new();
        let b = Root::new();
        let candidate = Library::open(&a.0).unwrap().store();
        let external = Library::open(&b.0).unwrap().store();
        let cancelled = stage(&root.0, &candidate).unwrap();
        let temporary = cancelled.next.clone();
        drop(cancelled);
        assert!(!temporary.exists());
        assert_eq!(choice(&root.0).unwrap(), None);
        let stale = stage(&root.0, &candidate).unwrap();
        select(&root.0, &external).unwrap();
        assert!(stale.publish(&candidate).is_err());
        assert_eq!(choice(&root.0).unwrap(), Some(b.0.clone()));
    }
}
