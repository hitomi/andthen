//! Select and recover a catalog before exposing a writer or starting listeners.
//! Existing and resumed locations are never silently replaced with empty ones.
use super::{Failure, OpenResult, Platform};
use crate::local::{Error, Library};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Default)]
pub struct Folders {
    pub support: PathBuf,
    pub temporary: PathBuf,
    pub previous: Option<PathBuf>,
    pub resume: Option<PathBuf>,
}

pub struct Catalog {
    pub library: Library,
    pub settings: PathBuf,
    pub trial: bool,
}

pub(super) const TRIAL: &str = "AndThen-Content-5-Trial-";

fn trial_path(parent: &Path, resume: Option<&Path>) -> Option<PathBuf> {
    if !parent.is_absolute() {
        return None;
    }
    let parent = parent.canonicalize().ok()?;
    if let Some(root) = resume {
        let name = root.file_name()?.to_str()?;
        let uuid = Uuid::parse_str(name.strip_prefix(TRIAL)?).ok()?;
        if name
            != format!(
                "{TRIAL}{}",
                uuid.hyphenated().to_string().to_ascii_uppercase()
            )
            || !root.is_absolute()
            || root.parent()?.canonicalize().ok()? != parent
            || root.canonicalize().ok()? != parent.join(name)
        {
            return None;
        }
        return Some(parent.join(name));
    }
    let path = parent.join(format!(
        "{TRIAL}{}",
        Uuid::new_v4().to_string().to_ascii_uppercase()
    ));
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
        builder
    };
    builder.create(&path).ok()?;
    Some(path)
}

impl Folders {
    pub fn settings(&self) -> PathBuf {
        self.support.join("AndThen Content 5 Settings")
    }

    fn default_library(&self) -> PathBuf {
        self.support.join("AndThen Content 5")
    }

    pub(super) fn open(
        &self,
        platform: &impl Platform,
        trial: bool,
        resume: bool,
    ) -> Option<Catalog> {
        let (mut root, mut existing) = if trial {
            let prior = self.resume.as_deref().filter(|_| resume);
            let Some(root) = trial_path(&self.temporary, prior) else {
                platform.catalog_error(Failure::catalog(&self.temporary, -2, false, true, resume));
                return None;
            };
            (root, resume)
        } else if let Some(path) = self.previous.as_ref() {
            (path.clone(), true)
        } else {
            let root = self.default_library();
            let existing = match fs::read_dir(&root) {
                Ok(mut files) => files.next().is_some(),
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            };
            (root, existing)
        };
        loop {
            let code = if root.is_absolute() {
                match Library::open_at(&root, existing) {
                    Ok(library) => {
                        let settings = self.settings();
                        if !trial
                            && crate::local::profile::select(&settings, &library.store()).is_err()
                        {
                            platform.catalog_error(Failure::settings(&settings));
                            return None;
                        }
                        return Some(Catalog {
                            library,
                            trial,
                            settings,
                        });
                    }
                    Err(Error::Database(code)) => code,
                    Err(_) => -2,
                }
            } else {
                -2
            };
            let previous = self.previous.as_ref().filter(|p| **p != root && !trial);
            let action = platform.catalog_error(Failure::catalog(
                &root,
                code,
                previous.is_some(),
                trial,
                existing,
            ));
            if trial {
                return None;
            }
            match action {
                OpenResult::Cancel => return None,
                OpenResult::Retry => continue,
                OpenResult::Previous => {
                    root = previous?.clone();
                    existing = true;
                }
                OpenResult::ChooseFolder => {
                    let Some(path) = platform.pick_folder() else {
                        continue;
                    };
                    // Create only after a positive inspection. A disconnected or
                    // inaccessible directory is treated as an existing library.
                    existing = !fs::read_dir(&path).is_ok_and(|mut files| files.next().is_none());
                    root = path;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_is_scoped_to_a_direct_owned_trial_directory() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&root).unwrap();
        let path = trial_path(&root, None).unwrap();
        assert_eq!(trial_path(&root, Some(&path)).as_ref(), Some(&path));
        assert!(trial_path(&root, Some(&root)).is_none());
        let nested = trial_path(&path, None).unwrap();
        assert!(trial_path(&root, Some(&nested)).is_none());
        #[cfg(unix)]
        {
            let link = root.join(format!(
                "{TRIAL}{}",
                Uuid::new_v4().to_string().to_ascii_uppercase()
            ));
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(trial_path(&root, Some(&link)).is_none());
        }
        fs::remove_dir_all(&root).unwrap();
        assert!(trial_path(&root, Some(&path)).is_none() && !root.exists());
    }
}
