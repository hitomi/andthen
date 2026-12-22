//! SQLite can replay an untrusted journal before the first PRAGMA. Read the
//! format guards without mounting the candidate as a writable SQLite database.
use super::{Connection, File, Mode};
use crate::{INCOMPATIBLE, VOLUME_STALE, database, media::files, sqlite::Result};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) fn validate(path: &Path, file: File, mode: Mode) -> Result<()> {
    let private = mode != Mode::Read;
    let before = files::stamp(path, private)?.ok_or(14)?;
    let mut header = [0; 72];
    fs::File::open(path)
        .map_err(files::io_code)?
        .read_exact(&mut header)
        .map_err(|_| INCOMPATIBLE)?;
    if &header[..16] != b"SQLite format 3\0"
        || header[60..64] != 2i32.to_be_bytes()
        || header[68..72] != (file as i32).to_be_bytes()
    {
        return Err(INCOMPATIBLE);
    }
    if file == File::Volume {
        return Ok(());
    }

    let wal = files::sidecar(path, "-wal");
    let log = files::stamp(&wal, private)?;
    if files::stamp(&files::sidecar(path, "-shm"), private)?.is_some() && log.is_none() {
        return Err(crate::JOURNAL);
    }
    // Catalog transactions use WAL exclusively. Rollback journals belong to
    // private snapshot preparation, never an activation candidate.
    if mode == Mode::Write && files::stamp(&files::sidecar(path, "-journal"), true)?.is_some() {
        return Err(crate::JOURNAL);
    }
    let stage;
    let probe = if log.is_some() && wal.metadata().map_err(files::io_code)?.len() > 0 {
        // Only recovery needs a WAL view. Never reuse or mutate the real SHM.
        let mut magic = [0; 4];
        fs::File::open(&wal)
            .map_err(files::io_code)?
            .read_exact(&mut magic)
            .map_err(|_| crate::JOURNAL)?;
        if !matches!(u32::from_be_bytes(magic), 0x377f0682 | 0x377f0683) {
            return Err(crate::JOURNAL);
        }
        stage = Probe::create()?;
        let candidate = stage.0.join("catalog");
        fs::copy(path, &candidate).map_err(files::io_code)?;
        fs::copy(&wal, files::sidecar(&candidate, "-wal")).map_err(files::io_code)?;
        Connection::open_file(&candidate, Mode::Read)
    } else {
        Connection::connect(path, Mode::Read, true)
    }
    .map_err(|e| e.code)?;
    probe.0.run(c"PRAGMA trusted_schema=OFF", &[])?;
    database::validate(&probe.0, file, mode)?;
    probe.check_integrity()?;
    if files::stamp(path, private)? != Some(before) || files::stamp(&wal, private)? != log {
        return Err(VOLUME_STALE);
    }
    Ok(())
}

struct Probe(PathBuf);

impl Probe {
    fn create() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("AndThen-{}", uuid::Uuid::new_v4()));
        let dir = fs::DirBuilder::new();
        #[cfg(unix)]
        let dir = {
            let mut dir = dir;
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
            dir
        };
        dir.create(&path).map_err(files::io_code)?;
        Ok(Self(path))
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
