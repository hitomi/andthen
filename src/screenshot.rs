use andthen_next::library::{Item, Libraries, local_dir};
use anyhow::{Context, Result};
use image::{ImageEncoder, RgbaImage, codecs::png::PngEncoder};
use std::{
    fs,
    io::{Read, Write},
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

pub fn save(image: RgbaImage) -> Result<Saved> {
    let name = jiff::Zoned::now()
        .strftime("Screenshot %Y-%m-%d %H-%M-%S-%3f")
        .to_string();
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        &image,
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    drop(image);

    // No database or mounted directory is needed to secure the local copy.
    let path = match stage(&name, &png) {
        Ok(path) => path,
        Err(err) => return archive(&name, png.as_slice()).context(err),
    };
    drop(png);
    let Ok(file) = fs::File::open(&path) else {
        return Ok(Saved::Local(path));
    };
    match archive(&name, file) {
        Ok(saved) => {
            let _ = fs::remove_file(path);
            Ok(saved)
        }
        Err(_) => Ok(Saved::Local(path)),
    }
}

fn archive(name: &str, png: impl Read) -> Result<Saved> {
    let db = Libraries::open_local()?;
    let library = db.screenshot_library()?.context("No screenshot library")?;
    let path = library.save(Path::new(&format!("{name}.png")), png, None)?;
    // An index failure doesn't undo a successful file write.
    Ok(match library.get(&path) {
        Ok(Some(item)) => Saved::Indexed(Box::new(item)),
        _ => Saved::Unindexed(library.root().join(path)),
    })
}
