use super::*;
use metadata::{Location, existing, sidecar};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, BufRead, BufReader, Read, Write},
};

pub(super) fn temporary(file: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".andthen-tmp-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Respect the user's umask for new files in shared folders.
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    builder.tempfile_in(file.parent().unwrap())
}

fn filename(name: &Path) -> Result<&str> {
    relative(name)?;
    ensure!(
        name.file_name() == Some(name.as_os_str()),
        "Expected a file name"
    );
    let name = text(name)?;
    ensure!(
        !name.ends_with(metadata::SUFFIX) && !name.starts_with(".andthen-tmp-"),
        "Reserved name"
    );
    Ok(name)
}

fn rename_new(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::MoveFileW;
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        // MoveFileW fails if the destination was created since the directory check.
        if unsafe { MoveFileW(wide(from).as_ptr(), wide(to).as_ptr()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

impl Libraries {
    /// Measure local clipboard images. Given live references, trash only untouched copies
    /// whose names still match their contents. Never scan a library or follow a symlink.
    pub fn local_clipboard_images(keep: Option<&HashSet<String>>) -> Result<u64> {
        let dir = local_dir()?.join("Clipboard Assets");
        if !dir.try_exists()? {
            return Ok(0);
        }
        ensure!(
            dir.canonicalize()? == dir && !dir.is_symlink(),
            "Invalid clipboard directory"
        );
        let mut bytes = 0;
        let mut unused = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix("Clipboard "))
            else {
                continue;
            };
            let key = match stem.split_once(" (") {
                Some((key, suffix))
                    if suffix
                        .strip_suffix(')')
                        .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n >= 2)) =>
                {
                    key
                }
                Some(_) => continue,
                None => stem,
            };
            if key.len() != 16
                || !key.bytes().all(|c| c.is_ascii_hexdigit())
                || !crate::Content::path_mime(&path).starts_with("image/")
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            if let Some(keep) = keep
                && !keep.contains(&text(&path)?.to_ascii_lowercase())
                && !sidecar(&path)?.try_exists()?
                && key == clipboard_key(BufReader::new(fs::File::open(&path)?))?
            {
                unused.push(path);
                continue;
            }
            bytes += entry.metadata()?.len();
        }
        if !unused.is_empty() {
            move_to_trash(unused)?;
        }
        Ok(bytes)
    }

    /// A missing or inaccessible library index still allows local file storage.
    pub fn clipboard_destination() -> Option<Library> {
        Self::local()
            .ok()?
            .destination(Destination::Clipboard)
            .ok()
            .flatten()
    }

    pub fn save_clipboard_asset(
        destination: Option<&Library>,
        extension: &str,
        bytes: &[u8],
        current: impl Fn() -> bool,
    ) -> Result<PathBuf> {
        ensure!(
            !extension.is_empty() && extension.bytes().all(|c| c.is_ascii_alphanumeric()),
            "Invalid clipboard file extension"
        );
        ensure!(!bytes.is_empty(), "Empty clipboard file");
        let key = clipboard_key(bytes)?;
        let name = PathBuf::from(format!("Clipboard {key}.{extension}"));
        if let Some(library) = destination {
            return library.save_clipboard_file(&name, bytes, &current);
        }
        ensure!(current(), "Clipboard write cancelled");
        let dir = local_dir()?.join("Clipboard Assets");
        fs::create_dir_all(&dir)?;
        loop {
            let (path, exists) = clipboard_path(&dir, &name, bytes)?;
            if exists {
                return Ok(path);
            }
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(bytes)?;
            ensure!(current(), "Clipboard write cancelled");
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn clipboard_key(mut source: impl BufRead) -> Result<String> {
    let mut hash = Sha256::new();
    loop {
        let chunk = source.fill_buf()?;
        let size = chunk.len();
        if size == 0 {
            break;
        }
        hash.update(chunk);
        source.consume(size);
    }
    let key = u64::from_be_bytes(hash.finalize()[..8].try_into()?);
    Ok(format!("{key:016x}"))
}

// A user can edit a saved file without changing its name. Try numbered
// alternatives until we find an unchanged copy or a free slot.
fn clipboard_path(dir: &Path, name: &Path, bytes: &[u8]) -> Result<(PathBuf, bool)> {
    let mut path = dir.join(name);
    let mut n = 2;
    loop {
        match fs::symlink_metadata(&path) {
            Ok(info) => {
                if info.is_file() && info.len() == bytes.len() as u64 && fs::read(&path)? == bytes {
                    return Ok((path, true));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !sidecar(&path)?.try_exists()? {
                    return Ok((path, false));
                }
            }
            Err(e) => return Err(e.into()),
        }
        path.set_file_name(numbered(name, n));
        n += 1;
    }
}

fn numbered(name: &Path, n: usize) -> String {
    let stem = name.file_stem().unwrap().to_string_lossy();
    let ext = name
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    format!("{stem} ({n}){ext}")
}

impl Options {
    pub fn filing_folder(&self, name: &Path) -> PathBuf {
        let mut base = self.inbox.clone();
        if matches!(self.filing, Filing::Type | Filing::TypeYearMonth) {
            base.push(match index::kind(name) {
                "image" => "Images",
                "video" => "Videos",
                "audio" => "Audio",
                "note" => "Notes",
                "text" => "Texts",
                _ => "Files",
            });
        }
        let pattern = match self.filing {
            Filing::Year => "%Y",
            Filing::YearMonth | Filing::TypeYearMonth => "%Y/%m",
            Filing::YearMonthDay => "%Y/%m/%d",
            _ => "",
        };
        if !pattern.is_empty() {
            base.push(jiff::Zoned::now().strftime(pattern).to_string());
        }
        base
    }
}

impl Library {
    fn writable(&self) -> Result<()> {
        ensure!(!self.options.read_only, "Library is read-only");
        ensure!(self.root.is_dir(), "Library offline");
        Ok(())
    }

    pub fn has_subdirectories(&self, path: &Path) -> Result<bool> {
        for entry in fs::read_dir(self.resolve(path)?)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() && entry.file_name().to_str().is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn directories(&self, path: &Path) -> Result<Vec<PathBuf>> {
        let mut dirs = Vec::new();
        for entry in fs::read_dir(self.resolve(path)?)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                dirs.push(path.join(entry.file_name()));
            }
        }
        dirs.sort();
        Ok(dirs)
    }

    pub fn create_directory(&self, path: &Path) -> Result<()> {
        self.writable()?;
        relative(path)?;
        let mut dir = self.root.clone();
        for part in path.components() {
            dir.push(part);
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&dir)?.is_dir() => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn destination(&self, name: &Path, dir: Option<&Path>, direct: bool) -> Result<PathBuf> {
        filename(name)?;
        let mut folder = dir
            .map(Path::to_owned)
            .unwrap_or_else(|| self.options.filing_folder(name));
        self.create_directory(&folder)?;
        folder.push(name);
        let mut dest = folder.clone();
        let mut n = 2;
        // Direct writers skip names with old personal data instead of clearing it on completion.
        while self.root.join(&dest).try_exists()?
            || sidecar(&self.root.join(&dest))?.try_exists()?
            || (direct
                && self
                    .personal()?
                    .prepare_cached("SELECT 1 FROM personal WHERE path=?")?
                    .exists([path_key(&dest)?])?)
        {
            dest.set_file_name(numbered(name, n));
            n += 1;
        }
        Ok(dest)
    }

    fn save_clipboard_file(
        &self,
        name: &Path,
        bytes: &[u8],
        current: &dyn Fn() -> bool,
    ) -> Result<PathBuf> {
        ensure!(current(), "Clipboard write cancelled");
        let folder = self.options.filing_folder(name);
        self.create_directory(&folder)?;
        let (path, exists) = clipboard_path(&self.root.join(&folder), name, bytes)?;
        if exists {
            return Ok(path);
        }
        let name = Path::new(path.file_name().unwrap());
        let (saved, _) = self.write_new(name, bytes, Some(&folder), None, current)?;
        Ok(self.root.join(saved))
    }

    pub fn save(&self, name: &Path, data: impl Read, dir: Option<&Path>) -> Result<PathBuf> {
        self.write_new(name, data, dir, None, || true)
            .map(|(path, _)| path)
    }

    fn write_new(
        &self,
        name: &Path,
        mut data: impl Read,
        dir: Option<&Path>,
        meta: Option<(Metadata, Location)>,
        current: impl FnOnce() -> bool,
    ) -> Result<(PathBuf, Option<anyhow::Error>)> {
        let dest = self.destination(name, dir, false)?;
        let key = path_key(&dest)?;
        let full = self.root.join(&dest);
        let mut tmp = temporary(&full)?;
        io::copy(&mut data, &mut tmp)?;
        // A newly created file must not inherit a previous occupant's private data.
        let file = {
            let mut db = self.personal()?;
            let tx = db.transaction()?;
            tx.execute("DELETE FROM personal WHERE path=?", [&key])?;
            ensure!(current(), "File write cancelled");
            let file = tmp.persist_noclobber(&full)?;
            tx.commit()?;
            file
        };

        if let Some((meta, location)) = meta {
            let json = serde_json::to_string(&meta)?;
            match self.store_meta(&key, &sidecar(&full)?, &json, location) {
                Ok(side) => {
                    self.cache(self.index_saved(&key, &file, side.as_ref(), Some((meta, json))))
                }
                Err(error) => {
                    self.cache(self.index_saved(&key, &file, None, None));
                    return Ok((dest, Some(error)));
                }
            }
        } else {
            self.cache(self.index_saved(&key, &file, None, None));
        }
        Ok((dest, None))
    }

    pub fn import(&self, source: &Path, dir: Option<&Path>) -> Result<PathBuf> {
        ensure!(source.is_file(), "Expected a file");
        let name = source.file_name().context("Missing file name")?;
        self.save(Path::new(name), fs::File::open(source)?, dir)
    }

    /// Select an archive path for a direct writer. The caller must create it exclusively.
    pub fn prepare_file(&self, name: &Path) -> Result<PathBuf> {
        self.destination(name, None, true)
    }

    pub fn index_new_file(&self, path: &Path) -> Result<Option<Item>> {
        let key = path_key(path)?;
        let (_, info) = self.inspect(path)?;
        ensure!(info.is_file(), "Expected a file");
        self.refresh_file(&key, &info, false)?;
        self.get(path)
    }

    pub fn update(&self, path: &Path, data: &[u8]) -> Result<()> {
        self.writable()?;
        let (full, info) = self.inspect(path)?;
        filename(Path::new(path.file_name().context("Expected a file")?))?;
        ensure!(
            info.is_file() && !info.permissions().readonly(),
            "File is not writable"
        );
        let mut tmp = temporary(&full)?;
        tmp.write_all(data)?;
        tmp.as_file().set_permissions(info.permissions())?;
        let key = path_key(path)?;
        let file = tmp.persist(&full)?;
        self.cache(
            file.metadata()
                .map_err(anyhow::Error::from)
                .and_then(|info| self.refresh_file(&key, &info, false)),
        );
        Ok(())
    }

    /// Returns the copied path and any error saving its metadata.
    pub fn copy(
        &self,
        path: &Path,
        to: &Library,
        dir: &Path,
    ) -> Result<(PathBuf, Option<anyhow::Error>)> {
        let (file, info) = self.inspect(path)?;
        ensure!(info.is_file(), "Expected a file");
        let (meta, origin) = self.read_meta(&path_key(path)?, &sidecar(&file)?)?;
        // Never publish a private annotation into a shared directory.
        let location = match origin {
            Location::Sidecar(_) => Location::SidecarCopy,
            _ => Location::Local,
        };
        to.write_new(
            Path::new(file.file_name().unwrap()),
            fs::File::open(&file)?,
            Some(dir),
            meta.map(|m| (m, location)),
            || true,
        )
    }

    pub fn rename(&self, path: &Path, name: &Path) -> Result<PathBuf> {
        filename(name)?;
        self.move_to(path, &path.with_file_name(name))
    }

    /// Move within this mount. Both arguments are complete relative paths.
    pub fn move_to(&self, path: &Path, dest: &Path) -> Result<PathBuf> {
        self.writable()?;
        let (from, info) = self.inspect(path)?;
        let old = sidecar(&from)?;
        ensure!(!path.as_os_str().is_empty(), "Cannot move a library root");
        relative(dest)?;
        ensure!(
            !info.is_dir() || !dest.starts_with(path),
            "Cannot move a directory into itself"
        );
        self.create_directory(dest.parent().context("Missing destination")?)?;
        let to = self.root.join(dest);
        let new = sidecar(&to)?;
        ensure!(
            !to.try_exists()? && !new.try_exists()?,
            "Destination already exists"
        );
        let dir = info.is_dir();
        let paired = !dir && existing(&old)?.is_some();
        let key = path_key(path)?;
        let new_key = path_key(dest)?;
        let prefix = format!("{}{}", key, std::path::MAIN_SEPARATOR);
        let mut db = self.personal()?;
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM personal WHERE path=? OR (? AND instr(path,?)=1)",
            params![
                new_key,
                dir,
                format!("{}{}", new_key, std::path::MAIN_SEPARATOR)
            ],
        )?;
        tx.execute(
            "UPDATE personal SET path=?1 || substr(path,length(?2)+1)
            WHERE path=?2 OR (?3 AND instr(path,?4)=1)",
            params![new_key, key, dir, prefix],
        )?;
        rename_new(&from, &to)?;
        if paired && let Err(e) = rename_new(&old, &new) {
            rename_new(&to, &from)?;
            return Err(e);
        }
        tx.commit()?;
        drop(db);
        self.cache(self.move_index(&key, &new_key, &info));
        Ok(dest.to_owned())
    }

    pub fn trash(&self, path: &Path) -> Result<()> {
        self.writable()?;
        ensure!(!path.as_os_str().is_empty(), "Cannot trash a library root");
        let key = path_key(path)?;
        let (full, info) = self.inspect(path)?;
        let side = sidecar(&full)?;
        let mut files = vec![full];
        if info.is_file() && existing(&side)?.is_some() {
            files.push(side);
        }
        move_to_trash(files)?;
        self.personal()?.execute(
            "DELETE FROM personal WHERE path=? OR instr(path,?)=1",
            params![key, format!("{}{}", key, std::path::MAIN_SEPARATOR)],
        )?;
        self.cache(self.remove_index(&key));
        Ok(())
    }
}

fn move_to_trash(files: Vec<PathBuf>) -> Result<()> {
    let trash = trash::TrashContext::new();
    #[cfg(target_os = "macos")]
    let trash = {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut ctx = trash;
        ctx.set_delete_method(DeleteMethod::NsFileManager);
        ctx
    };
    trash.delete_all(files)?;
    Ok(())
}
