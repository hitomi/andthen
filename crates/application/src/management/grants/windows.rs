use std::{
    fs::{File, OpenOptions},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
// Keep a non-delete-sharing handle through the confirmation and operation.
// Reject junctions and reparse points, including changed parent redirects.
pub(super) struct Grant {
    pub(super) path: PathBuf,
    handle: File,
    file_stamp: Option<(u64, u64)>,
}
impl Grant {
    pub(super) fn open(path: PathBuf, folder: bool) -> Option<Self> {
        if !path.is_absolute() || path.to_str().is_none() {
            return None;
        }
        let attrs = std::fs::symlink_metadata(&path).ok()?;
        if attrs.file_attributes() & 0x400 != 0
            || (if folder {
                !attrs.is_dir()
            } else {
                !attrs.is_file()
            })
        {
            return None;
        }
        let path = path.canonicalize().ok()?;
        path.to_str()?;
        let mut options = OpenOptions::new();
        options.read(true).share_mode(3); // FILE_SHARE_READ | FILE_SHARE_WRITE
        if folder {
            options.custom_flags(0x02000000);
        } // FILE_FLAG_BACKUP_SEMANTICS
        let handle = options.open(&path).ok()?;
        let meta = handle.metadata().ok()?;
        let file_stamp = (!folder).then_some((meta.file_size(), meta.last_write_time()));
        Some(Self {
            path,
            handle,
            file_stamp,
        })
    }
    pub(super) fn valid(&self) -> bool {
        if self.path.canonicalize().as_ref().ok() != Some(&self.path) {
            return false;
        }
        self.handle.metadata().is_ok_and(|m| match self.file_stamp {
            Some(stamp) => m.is_file() && (m.file_size(), m.last_write_time()) == stamp,
            None => m.is_dir(),
        })
    }
}
