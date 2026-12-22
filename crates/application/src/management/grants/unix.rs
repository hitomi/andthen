use std::{
    fs::{self, Metadata},
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

#[derive(PartialEq)]
struct Stamp {
    device: u64,
    inode: u64,
    file: Option<(u64, i64, i64, i64, i64)>,
}
impl Stamp {
    fn read(m: Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
            file: m.is_file().then(|| {
                (
                    m.size(),
                    m.mtime(),
                    m.mtime_nsec(),
                    m.ctime(),
                    m.ctime_nsec(),
                )
            }),
        }
    }
}
pub(super) struct Grant {
    pub(super) path: PathBuf,
    stamp: Stamp,
}
impl Grant {
    pub(super) fn open(path: PathBuf, folder: bool) -> Option<Self> {
        if !path.is_absolute() {
            return None;
        }
        let original = fs::symlink_metadata(&path).ok()?;
        if !(if folder {
            original.is_dir()
        } else {
            original.is_file()
        }) {
            return None;
        }
        let path = path.canonicalize().ok()?;
        path.to_str()?;
        let grant = Self {
            path,
            stamp: Stamp::read(original),
        };
        grant.valid().then_some(grant)
    }
    pub(super) fn valid(&self) -> bool {
        self.path.canonicalize().as_ref().ok() == Some(&self.path)
            && fs::symlink_metadata(&self.path).is_ok_and(|m| Stamp::read(m) == self.stamp)
    }
}
