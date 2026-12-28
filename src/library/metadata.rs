use super::*;
use std::io::{ErrorKind, Write};

pub(super) const SUFFIX: &str = ".andthen.json";

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Metadata {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

pub(super) fn sidecar(file: &Path) -> Result<PathBuf> {
    let name = text(Path::new(file.file_name().context("Expected a file")?))?;
    ensure!(!name.ends_with(SUFFIX), "Reserved metadata suffix");
    Ok(file.with_file_name(format!(".{name}{SUFFIX}")))
}

pub(super) fn existing(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(info) => {
            ensure!(info.is_file(), "Expected a regular metadata file");
            Ok(Some(info))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn write_sidecar(
    path: &Path,
    json: &str,
    permissions: Option<fs::Permissions>,
) -> std::io::Result<fs::File> {
    let mut tmp = files::temporary(path)?;
    tmp.write_all(json.as_bytes())?;
    let file = if let Some(permissions) = permissions {
        tmp.as_file().set_permissions(permissions)?;
        tmp.persist(path)?
    } else {
        tmp.persist_noclobber(path)?
    };
    #[cfg(windows)]
    {
        // Windows hides files by attribute rather than by leading dot.
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        if unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(file)
}

pub(super) enum Location {
    Sidecar(fs::Permissions),
    SidecarCopy,
    Local,
    New,
}

impl Metadata {
    pub(super) fn searchable(&self) -> String {
        format!(
            "{}\n{}\n{}",
            self.title,
            self.description,
            self.tags.join("\n")
        )
        .to_lowercase()
    }
}

impl Library {
    pub(super) fn read_meta(&self, key: &str, side: &Path) -> Result<(Option<Metadata>, Location)> {
        if let Some(info) = existing(side)? {
            return Ok((
                Some(serde_json::from_slice(&fs::read(side)?)?),
                Location::Sidecar(info.permissions()),
            ));
        }
        let local: Option<String> = self
            .personal()?
            .query_row(
                "SELECT meta FROM personal WHERE path=? AND meta IS NOT NULL",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        match local {
            Some(json) => Ok((Some(serde_json::from_str(&json)?), Location::Local)),
            None => Ok((None, Location::New)),
        }
    }

    pub fn metadata(&self, path: &Path) -> Result<Option<Metadata>> {
        let (file, info) = self.inspect(path)?;
        ensure!(info.is_file(), "Expected a file");
        Ok(self.read_meta(&path_key(path)?, &sidecar(&file)?)?.0)
    }

    pub fn edit_metadata(&self, path: &Path, edit: impl FnOnce(&mut Metadata)) -> Result<()> {
        let (file, info) = self.inspect(path)?;
        ensure!(info.is_file(), "Expected a file");
        let key = path_key(path)?;
        let side = sidecar(&file)?;
        let (meta, location) = self.read_meta(&key, &side)?;
        let mut meta = meta.unwrap_or_default();
        edit(&mut meta);
        let json = serde_json::to_string(&meta)?;
        let saved = self.store_meta(&key, &side, &json, location)?;
        self.cache(self.index_meta(&key, &info, saved.as_ref(), meta, json));
        Ok(())
    }

    pub(super) fn store_meta(
        &self,
        key: &str,
        side: &Path,
        json: &str,
        location: Location,
    ) -> Result<Option<fs::File>> {
        if let Location::Sidecar(permissions) = &location {
            ensure!(
                !self.options.read_only && !permissions.readonly(),
                "Metadata is read-only"
            );
            if json != "{}" {
                return Ok(Some(write_sidecar(side, json, Some(permissions.clone()))?));
            }
            fs::remove_file(side)?;
        }
        if matches!(location, Location::SidecarCopy) {
            return Ok(Some(write_sidecar(side, json, None)?));
        }
        if json == "{}" {
            // Explicit clear also discards any local value shadowed by a synced sidecar.
            self.personal()?
                .execute("UPDATE personal SET meta=NULL WHERE path=?", [key])?;
            return Ok(None);
        }
        if matches!(location, Location::New)
            && !self.options.new_metadata_local
            && !self.options.read_only
        {
            match write_sidecar(side, json, None) {
                Ok(file) => return Ok(Some(file)),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
                    ) && existing(side)?.is_none() => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.personal()?.execute(
            "INSERT INTO personal(path,meta) VALUES(?,?)
            ON CONFLICT(path) DO UPDATE SET meta=excluded.meta",
            params![key, json],
        )?;
        Ok(None)
    }

    pub fn set_flags(&self, path: &Path, favorite: bool, pinned: bool) -> Result<()> {
        let key = path_key(path)?;
        self.personal()?.execute(
            "INSERT INTO personal(path,favorite,pinned) VALUES(?,?,?)
            ON CONFLICT(path) DO UPDATE SET favorite=excluded.favorite,pinned=excluded.pinned",
            params![key, favorite, pinned],
        )?;
        self.cache(self.db().and_then(|db| {
            Ok(db.execute(
                "UPDATE idx.items SET favorite=?,pinned=? WHERE library=? AND path=?",
                params![favorite, pinned, self.id, key],
            )?)
        }));
        Ok(())
    }
}
