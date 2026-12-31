use andthen_next::library::{Destination, Item, Libraries, Library, local_dir};
use anyhow::{Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub enum Saved {
    Indexed(Box<Item>),
    Unindexed(PathBuf),
    Local(PathBuf),
}

fn pending_dir() -> Result<PathBuf> {
    Ok(local_dir()?.join("Pending Screenshots"))
}

pub fn pending_folder() -> Option<PathBuf> {
    let dir = pending_dir().ok()?;
    fs::read_dir(&dir)
        .ok()?
        .flatten()
        .any(|entry| {
            matches!(
                entry.path().extension().and_then(|ext| ext.to_str()),
                Some("png" | "mp4")
            ) && entry.file_type().is_ok_and(|kind| kind.is_file())
        })
        .then_some(dir)
}

fn stage(name: &str, png: &[u8]) -> Result<PathBuf> {
    let dir = pending_dir()?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(&format!("{name}-"))
        .tempfile_in(dir)?;
    file.write_all(png)?;
    let path = file.path().with_extension("png");
    file.persist_noclobber(&path)?;
    Ok(path)
}

pub struct RecordingPath {
    pub path: PathBuf,
    archive: Option<(Library, PathBuf)>,
}

impl RecordingPath {
    pub fn is_local_fallback(&self) -> bool {
        self.archive.is_none()
    }
}

fn screenshot_library() -> Result<Library> {
    Libraries::local()?
        .destination(Destination::Screenshots)?
        .context("No screenshot library")
}

fn recording_name() -> PathBuf {
    let time = jiff::Zoned::now().strftime("%Y-%m-%d %H-%M-%S-%3f");
    format!("Recording {time}.mp4").into()
}

pub fn recording_path() -> Result<RecordingPath> {
    let library = screenshot_library()?;
    let relative = library.prepare_file(&recording_name())?;
    Ok(RecordingPath {
        path: library.root().join(&relative),
        archive: Some((library, relative)),
    })
}

pub fn local_recording_path() -> Result<RecordingPath> {
    let dir = pending_dir()?;
    fs::create_dir_all(&dir)?;
    Ok(RecordingPath {
        path: dir.join(recording_name()),
        archive: None,
    })
}

pub fn save_recording(target: RecordingPath) -> Saved {
    let Some((library, relative)) = target.archive else {
        return Saved::Local(target.path);
    };
    match library.index_new_file(&relative) {
        Ok(Some(item)) => Saved::Indexed(Box::new(item)),
        _ => Saved::Unindexed(target.path),
    }
}

pub fn save(name: &str, png: &[u8]) -> Result<Saved> {
    // No database or mounted directory is needed to secure the local copy.
    let path = match stage(name, png) {
        Ok(path) => path,
        Err(err) => return archive(name, png).context(err),
    };
    match archive(name, png) {
        Ok(saved) => {
            let _ = fs::remove_file(path);
            Ok(saved)
        }
        Err(_) => Ok(Saved::Local(path)),
    }
}

fn archive(name: &str, png: &[u8]) -> Result<Saved> {
    let library = screenshot_library()?;
    let path = library.save(Path::new(&format!("{name}.png")), png, None)?;
    // An index failure doesn't undo a successful file write.
    Ok(match library.get(&path) {
        Ok(Some(item)) => Saved::Indexed(Box::new(item)),
        _ => Saved::Unindexed(library.root().join(path)),
    })
}

pub fn save_as(mut path: PathBuf, png: &[u8]) -> Result<()> {
    let explicit_png = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
    if !explicit_png {
        path.add_extension("png");
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("No parent folder")?)?;
    file.write_all(png)?;
    if explicit_png {
        file.persist(path)?;
    } else {
        // The dialog did not confirm replacing the name with the added extension.
        file.persist_noclobber(path)?;
    }
    Ok(())
}
