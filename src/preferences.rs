use crate::{i18n::Language, pin, recording, viewer::VideoOptions};
use andthen_next::ocr;
use anyhow::{Context, Result};
use gpui::{App, Global};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fs, io::Write, path::PathBuf};

fn folder() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("No configuration directory")?
        .join("AndThen Next"))
}

pub fn legacy(name: &str) -> Option<String> {
    fs::read_to_string(folder().ok()?.join(name)).ok()
}

pub fn read<T: DeserializeOwned>(name: &str) -> Result<Option<T>> {
    match fs::read_to_string(folder()?.join(name)) {
        Ok(yaml) => Ok(Some(serde_saphyr::from_str(&yaml)?)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

pub fn load<T: DeserializeOwned + Default>(name: &str, migrate: impl FnOnce() -> T) -> T {
    match read(name) {
        Ok(value) => value.unwrap_or_else(migrate),
        Err(err) => {
            eprintln!("Could not load {name}: {err}");
            T::default()
        }
    }
}

pub fn write(name: &str, value: &impl Serialize) -> Result<()> {
    let dir = folder()?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(serde_saphyr::to_string(value)?.as_bytes())?;
    file.persist(dir.join(name))?;
    Ok(())
}

pub fn save(name: &str, value: &impl Serialize) {
    if let Err(err) = write(name, value) {
        eprintln!("Could not save {name}: {err}");
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    pub ocr: ocr::Backend,
    pub library: Library,
    pub screenshots: Screenshots,
    pub recording: recording::Options,
    pub pin: pin::Options,
    pub video: VideoOptions,
    pub zoom_step: pin::Steps,
    pub opacity_step: pin::Steps,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Screenshots {
    pub scroll_interval_ms: u64,
    pub pin_on_double_click: bool,
    pub copy_on_save_as: bool,
    pub archive_on_save_as: bool,
    pub copy_on_pin: bool,
    pub archive_on_pin: bool,
}

impl Default for Screenshots {
    fn default() -> Self {
        Self {
            scroll_interval_ms: 80,
            pin_on_double_click: false,
            copy_on_save_as: true,
            archive_on_save_as: true,
            copy_on_pin: true,
            archive_on_pin: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub thumbnail_cache_mib: usize,
    pub scan_on_startup: bool,
    pub wheel_browse: bool,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            thumbnail_cache_mib: 64,
            scan_on_startup: true,
            wheel_browse: false,
        }
    }
}

impl Global for Preferences {}

impl Preferences {
    pub fn init(cx: &mut App) {
        let mut prefs: Self = load("preferences.yml", || {
            let mut prefs = Self::default();
            prefs.language.0 = legacy("language");
            if let Some(mib) = legacy("thumbnail-cache-mib").and_then(|v| v.trim().parse().ok()) {
                prefs.library.thumbnail_cache_mib = mib;
            }
            prefs
        });
        prefs.language.apply(cx);
        cx.set_global(prefs);
        cx.set_global(load("state.yml", Layout::default));
    }

    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let prefs = cx.global_mut::<Self>();
        change(prefs);
        save("preferences.yml", prefs);
        cx.refresh_windows();
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub sidebar_collapsed: bool,
    pub details: bool,
    pub details_width: f32,
    pub thumbnail_size: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar_collapsed: false,
            details: false,
            details_width: 280.,
            thumbnail_size: 180.,
        }
    }
}

impl Global for Layout {}

impl Layout {
    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        let layout = cx.global_mut::<Self>();
        change(layout);
        save("state.yml", layout);
    }
}
