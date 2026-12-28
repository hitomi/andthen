use andthen_next::library::{Item, Libraries, local_dir};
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
    let mut files = fs::read_dir(&dir).ok()?;
    files
        .any(|entry| entry.is_ok_and(|e| e.path().extension().is_some_and(|ext| ext == "png")))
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
    let libraries = Libraries::open_local()?;
    let library = libraries
        .screenshot_library()?
        .context("No screenshot library")?;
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
