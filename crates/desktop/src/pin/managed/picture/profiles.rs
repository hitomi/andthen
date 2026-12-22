//! The menu caches names only. Resolve the selected file again on the
//! conversion worker, including profiles chosen in the system file dialog.
use super::Port;
use objc2_foundation::{NSHomeDirectory, NSString};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

// Same upper bound as the Windows color device.
const MAX_ICC: u64 = 32 * 1024 * 1024;

fn open(path: &Path) -> Option<File> {
    let ext = path.extension()?;
    if !path.is_absolute() || !(ext.eq_ignore_ascii_case("icc") || ext.eq_ignore_ascii_case("icm"))
    {
        return None;
    }
    let before = path.symlink_metadata().ok()?;
    if !before.is_file() || !(128..=MAX_ICC).contains(&before.len()) {
        return None;
    }
    let file = File::open(path).ok()?;
    let after = file.metadata().ok()?;
    (after.dev() == before.dev() && after.ino() == before.ino()).then_some(file)
}

// ColorSync also accepts abstract profiles, which cannot simulate a device.
fn is_device(header: &[u8]) -> bool {
    header.len() >= 128
        && &header[36..40] == b"acsp"
        && matches!(&header[12..16], b"mntr" | b"prtr")
}

pub(super) fn read(path: &Path) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    open(path)?.take(MAX_ICC + 1).read_to_end(&mut data).ok()?;
    (data.len() <= MAX_ICC as usize && is_device(&data)).then_some(data)
}

#[derive(Default)]
struct Catalog {
    until: Option<Instant>,
    paths: Vec<String>,
}

impl Catalog {
    fn list(&mut self, directories: &[PathBuf], now: Instant) -> Vec<String> {
        if self.until.is_some_and(|deadline| now < deadline) {
            return self.paths.clone();
        }
        let mut found: Vec<_> = directories
            .iter()
            .filter_map(|dir| std::fs::read_dir(dir).ok())
            .flatten()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                let mut header = [0; 128];
                open(&path)?.read_exact(&mut header).ok()?;
                if !is_device(&header) {
                    return None;
                }
                let name = NSString::from_str(path.file_name()?.to_str()?);
                Some((name, path.into_os_string().into_string().ok()?))
            })
            .collect();
        found.sort_by(|a, b| a.0.localizedStandardCompare(&b.0).into());
        self.paths = found.into_iter().map(|(_, path)| path).collect();
        self.until = Some(now + Duration::from_secs(30));
        self.paths.clone()
    }
}

impl Port {
    pub(super) fn profiles(self) -> Vec<String> {
        static CATALOG: Mutex<Catalog> = Mutex::new(Catalog {
            until: None,
            paths: Vec::new(),
        });
        let directories = [
            PathBuf::from("/System/Library/ColorSync/Profiles"),
            PathBuf::from("/Library/ColorSync/Profiles"),
            PathBuf::from(NSHomeDirectory().to_string()).join("Library/ColorSync/Profiles"),
        ];
        CATALOG
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .list(&directories, Instant::now())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_only_discovery_and_recheck_proof_on_replacement_or_removal() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let path = root.join("纸张.ICM");
        let mut header = [0; 128];
        header[12..16].copy_from_slice(b"prtr");
        header[36..40].copy_from_slice(b"acsp");
        std::fs::write(&path, header).unwrap();
        std::os::unix::fs::symlink(&path, root.join("link.icc")).unwrap();
        std::fs::write(root.join("short.icc"), &header[..64]).unwrap();
        std::fs::write(root.join("text.txt"), header).unwrap();
        let mut other = header;
        other[12..16].copy_from_slice(b"spac");
        std::fs::write(root.join("Lab.icc"), other).unwrap();

        let mut catalog = Catalog::default();
        let folders = std::slice::from_ref(&root);
        let now = Instant::now();
        let first = catalog.list(folders, now);
        assert_eq!(first, [path.to_str().unwrap()]);
        assert_eq!(read(&path).unwrap(), header);
        std::fs::write(&path, other).unwrap();
        assert!(read(&path).is_none());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(catalog.list(folders, now + Duration::from_secs(1)), first);
        assert!(read(&path).is_none());
        assert!(
            catalog
                .list(folders, now + Duration::from_secs(31))
                .is_empty()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
