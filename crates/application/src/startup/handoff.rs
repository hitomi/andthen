//! One-time relaunch instructions. The command line carries no library path,
//! and an ordinary launch can never pick up a stale trial or retry request.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};
use uuid::Uuid;

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handoff {
    pub trial: Option<PathBuf>,
    pub retry: Option<String>,
}

impl Handoff {
    fn save(&self, folder: &Path) -> io::Result<Uuid> {
        if !folder.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let token = Uuid::new_v4();
        let path = folder.join(format!(".restart-{token}"));
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 131072 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        crate::local::profile::prepare(folder)?;
        let mut file = options.open(&path)?;
        if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(e);
        }
        Ok(token)
    }

    pub(crate) fn spawn(&self, folder: &Path) -> io::Result<()> {
        let exe = std::env::current_exe()?;
        let token = self.save(folder)?;
        match Command::new(exe)
            .arg("--relaunch")
            .arg(std::process::id().to_string())
            .arg(token.to_string())
            .spawn()
        {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = fs::remove_file(folder.join(format!(".restart-{token}")));
                Err(e)
            }
        }
    }

    pub(super) fn take(folder: &Path, token: Uuid) -> io::Result<Self> {
        let path = folder.join(format!(".restart-{token}"));
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 131072 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let bytes = fs::read(&path)?;
        fs::remove_file(&path)?;
        let request: Self = serde_json::from_slice(&bytes)?;
        if request.retry.as_ref().is_some_and(|s| s.len() > 256) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_is_single_use_and_does_not_expose_a_location_in_arguments() {
        let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let handoff = Handoff {
            trial: Some(root.join("trial")),
            ..Default::default()
        };
        let key = handoff.save(&root).unwrap();
        assert!(Handoff::take(&root, Uuid::new_v4()).is_err());
        assert_eq!(Handoff::take(&root, key).unwrap(), handoff);
        assert!(Handoff::take(&root, key).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
