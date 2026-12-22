//! A confirmed picker result is a one-time local read. Neither the original
//! path nor its file identity is a property of the resulting text.
use super::*;
use andthen_storage::content::{freeze_file, open_reviewed};
use std::{io::Read, path::PathBuf};

// Bound the in-memory import before decoding or creating a display projection.
const MAX_IMPORT_BYTES: u64 = 4 * 1024 * 1024;

impl Reader {
    /// Run off the foreground thread, only after an explicit picker confirmation.
    pub fn import_confirmed_text_file(&self, path: PathBuf) -> Result<Selection, Error> {
        let policy = || Policy {
            same_library: self.active.load(Ordering::Acquire),
            current: !self.closing.load(Ordering::SeqCst),
            authorized: true,
            ..Policy::default()
        };
        self.import_utf8(
            Intent::Confirm,
            policy(),
            || {
                let source = freeze_file(path);
                let handle = open_reviewed(&source).map_err(|_| Error::UnreadableFile)?;
                let before = handle.metadata().map_err(|_| Error::UnreadableFile)?;
                if before.len() > MAX_IMPORT_BYTES {
                    return Err(Error::LargeFile);
                }
                let mut bytes = Vec::with_capacity(before.len() as usize);
                (&handle)
                    .take(MAX_IMPORT_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| Error::UnreadableFile)?;
                if bytes.len() as u64 > MAX_IMPORT_BYTES {
                    return Err(Error::LargeFile);
                }
                let after = handle.metadata().map_err(|_| Error::UnreadableFile)?;
                if before.len() != after.len()
                    || after.len() != bytes.len() as u64
                    || before.modified().ok() != after.modified().ok()
                    || open_reviewed(&source).is_err()
                {
                    return Err(Error::Stale);
                }
                Ok(bytes)
            },
            policy,
        )
    }
}
