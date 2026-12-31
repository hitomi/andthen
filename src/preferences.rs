use crate::{clipboard, i18n::Language, pin, recording, viewer::VideoOptions};
use andthen_next::ocr;
use anyhow::{Context, Result};
use gpui::{App, Global};
use gpui_component::notification::Notification;
use rust_i18n::t;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{fs, io::Write, path::PathBuf};

pub(crate) fn folder() -> Result<PathBuf> {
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

#[derive(Default)]
struct FailedReads(Vec<&'static str>);
impl Global for FailedReads {}

pub fn load<T: DeserializeOwned + Default>(
    name: &'static str,
    cx: &mut App,
    migrate: impl FnOnce() -> T,
) -> T {
    match read(name) {
        Ok(value) => value.unwrap_or_else(migrate),
        Err(_) => {
            cx.default_global::<FailedReads>().0.push(name);
            cx.defer(move |cx| {
                crate::ui::notify(
                    Notification::warning(t!("settings.load_failed", file = name).into_owned())
                        .on_click(move |_, _, cx| {
                            if let Ok(dir) = folder() {
                                cx.reveal_path(&dir.join(name));
                            }
                        }),
                    cx,
                );
            });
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

// Only back up an unreadable file when the user actually changes its settings.
fn backup_unreadable(name: &str, cx: &mut App) -> Result<()> {
    if let Some(index) = cx
        .try_global::<FailedReads>()
        .and_then(|files| files.0.iter().position(|file| *file == name))
    {
        let dir = folder()?;
        let path = dir.join(name);
        if path.try_exists()? {
            let backup = tempfile::Builder::new()
                .prefix(name)
                .suffix(".bak")
                .tempfile_in(dir)?;
            fs::copy(path, backup.path())?;
            backup.keep()?;
        }
        cx.global_mut::<FailedReads>().0.swap_remove(index);
    }
    Ok(())
}

pub fn save(name: &'static str, cx: &mut App, persist: fn(&str, &App) -> Result<()>) {
    if backup_unreadable(name, cx)
        .and_then(|_| persist(name, cx))
        .is_err()
    {
        // Retry the latest values, even if the user has edited another field since.
        let notice = Notification::warning(t!("settings.save_failed", file = name).into_owned())
            .on_click(move |_, _, cx| save(name, cx, persist));
        crate::ui::notify(notice, cx);
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    pub ocr: ocr::Backend,
    pub library: Library,
    pub clipboard: clipboard::Settings,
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
        let mut prefs: Self = load("preferences.yml", cx, || {
            let mut prefs = Self::default();
            prefs.language.0 = legacy("language");
            if let Some(mib) = legacy("thumbnail-cache-mib").and_then(|v| v.trim().parse().ok()) {
                prefs.library.thumbnail_cache_mib = mib;
            }
            prefs
        });
        prefs.language.apply(cx);
        cx.set_global(prefs);
        let layout = load("state.yml", cx, Layout::default);
        cx.set_global(layout);
    }

    pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
        change(cx.global_mut::<Self>());
        save("preferences.yml", cx, |name, cx| {
            write(name, cx.global::<Self>())
        });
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
        change(cx.global_mut::<Self>());
        save("state.yml", cx, |name, cx| write(name, cx.global::<Self>()));
    }
}
